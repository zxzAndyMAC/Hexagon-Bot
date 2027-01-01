#import <AppKit/AppKit.h>
#import <UserNotifications/UserNotifications.h>
#import <CommonCrypto/CommonDigest.h>
#import "permission_wait.h"
#include <os/lock.h>
#include <sys/stat.h>
#include <sys/mount.h>
#include <sys/wait.h>
#include <signal.h>
#include <fcntl.h>
#include <unistd.h>
#include <time.h>

typedef unsigned char Buffer[4096];
static NSString *string(const Buffer *bytes) {
    size_t n = strnlen((const char *)bytes, sizeof(Buffer));
    if (!n || n == sizeof(Buffer)) return nil;
    return [[NSString alloc] initWithBytes:bytes length:n encoding:NSUTF8StringEncoding];
}

enum { Unavailable, Available, Installed, Blocked, CurrentLink = 4, ReadOnlyVolume = 8 };

static BOOL owned(int fd, BOOL directory) {
    struct stat s;
    return fstat(fd, &s) == 0 && s.st_uid == geteuid() && !(s.st_mode & 06022)
        && (directory ? S_ISDIR(s.st_mode) : (S_ISREG(s.st_mode) && s.st_nlink == 1 && (s.st_mode & 0100)));
}

static BOOL pinned(int source, NSString *pin, int destination) {
    struct stat s;
    if (fstat(source, &s) || !S_ISREG(s.st_mode) || s.st_nlink != 1 ||
        (s.st_uid && s.st_uid != geteuid()) || s.st_mode & 06022 || !(s.st_mode & 0111)
        || s.st_size < 1 || s.st_size > 512 * 1024 * 1024) return NO;
    CC_SHA256_CTX ctx;
    CC_SHA256_Init(&ctx);
    unsigned char data[16384];
    off_t total = 0;
    for (;;) {
        ssize_t n = pread(source, data, sizeof(data), total);
        if (n < 0 || total + n > s.st_size) return NO;
        if (!n) break;
        CC_SHA256_Update(&ctx, data, (CC_LONG)n);
        if (destination >= 0 && write(destination, data, n) != n) return NO;
        total += n;
    }
    unsigned char hash[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256_Final(hash, &ctx);
    NSMutableString *actual = [NSMutableString string];
    for (size_t i=0; i<sizeof(hash); ++i) [actual appendFormat:@"%02x", hash[i]];
    return total == s.st_size && [actual isEqualToString:pin];
}

// Keep the destination relative to checked directory descriptors. A racing
// name, including a broken symlink, must win over our attempted install.
static int inspect_installed_target(int dir, int source, NSString *path) {
    struct stat link, current, pinned;
    char target[PATH_MAX];
    if (fstatat(dir, "hex", &link, AT_SYMLINK_NOFOLLOW) || !S_ISLNK(link.st_mode)
        || link.st_uid != geteuid() || link.st_nlink != 1) return Blocked;
    ssize_t n = readlinkat(dir, "hex", target, sizeof(target));
    const char *verified = path.fileSystemRepresentation;
    if (n <= 0 || (size_t)n != strlen(verified) || memcmp(target, verified, n)
        || fstat(source, &pinned) || fstatat(dir, "hex", &current, 0)
        || pinned.st_dev != current.st_dev || pinned.st_ino != current.st_ino) return Blocked;
    return Blocked | CurrentLink;
}

static int place(int source, NSString *pin, NSString *home, NSString *path, BOOL install) {
    int flags = O_CLOEXEC | O_RDONLY | O_DIRECTORY | O_NOFOLLOW_ANY;
    int dir = open(home.fileSystemRepresentation, flags);
    if (dir < 0) return Blocked;
    int result = Blocked;
    for (NSString *name in @[@".local", @"bin"]) {
        if (!owned(dir, YES)) goto finish;
        int next = openat(dir, name.UTF8String, flags);
        if (next < 0 && errno == ENOENT) {
            if (!install) { result = Available; goto finish; }
            if (mkdirat(dir, name.UTF8String, 0700)) goto finish;
            next = openat(dir, name.UTF8String, flags);
        }
        if (next < 0) goto finish;
        close(dir);
        dir = next;
    }
    if (!owned(dir, YES)) goto finish;
    int existing = openat(dir, "hex", O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
    if (existing >= 0) {
        if (owned(existing, NO) && pinned(existing, pin, -1)) result = Installed;
        close(existing);
    } else if (errno == ELOOP) {
        result = inspect_installed_target(dir, source, path);
    } else if (errno == ENOENT) {
        if (!install) { result = Available; goto finish; }
        char tmp[64];
        snprintf(tmp, sizeof(tmp), ".hex-%s", NSUUID.UUID.UUIDString.UTF8String);
        int fd = openat(dir, tmp, O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC | O_WRONLY, 0600);
        if (fd < 0) goto finish;
        struct stat openFile, named;
        if (pinned(source, pin, fd) && !fsync(fd) && !fchmod(fd, 0700)
            && !fstat(fd, &openFile) && !fstatat(dir, tmp, &named, AT_SYMLINK_NOFOLLOW)
            && openFile.st_ino == named.st_ino && openFile.st_dev == named.st_dev
            && openFile.st_nlink == 1 && !renameatx_np(dir,tmp,dir,"hex",RENAME_EXCL)) {
            result = Installed;
        } else {
            unlinkat(dir, tmp, 0);
        }
        close(fd);
    }
finish:
    close(dir);
    return result;
}

@interface HexagonNative : NSObject <UNUserNotificationCenterDelegate>
@end

static HexagonNative *delegate;
static __weak NSWindow *mainWindow;
static _Atomic(uint64_t) focusEpoch;
static _Atomic(uint64_t) systemWakeEpoch;
static _Atomic(int) systemSleeping;
static _Atomic(uint64_t) secretZeroizeEpoch;
static _Atomic(int) secretZeroizeReason;
static __weak NSWindow *reviewWindow;
static BOOL pendingClick;
static NSData *pendingTarget;
static BOOL validTarget(NSDictionary *target) {
    if (![target isKindOfClass:NSDictionary.class] || target.count != 2 ||
        ![@[@"session",@"needs_you"] containsObject:target[@"target_kind"]]) return NO;
    NSString *key = target[@"target_id"];
    return [key isKindOfClass:NSString.class] &&
        [[[[NSUUID alloc] initWithUUIDString:key] UUIDString].lowercaseString isEqual:key];
}
static NSString *const notificationPrefix = @"dev.hexagon.";

static void focusIfReady(void) {
    NSWindow *target = mainWindow;
    if (!pendingClick || !target || reviewWindow) return;
    pendingClick = NO;
    if (@available(macOS 14.0, *)) [NSApp activate];
    else [NSApp activateIgnoringOtherApps:YES];
    [target deminiaturize:nil];
    [target makeKeyAndOrderFront:nil];
}

// The delegate may run concurrently. Only fixed bytes cross to the main queue.
typedef struct {
    char uid[37]; // Empty for older focus-only notifications.
    BOOL needs;
} Click;
static os_unfair_lock clickLock = OS_UNFAIR_LOCK_INIT;
static Click queuedClick;
static BOOL wakePending;

static void drainClick(void) {
    os_unfair_lock_lock(&clickLock);
    Click click = queuedClick;
    queuedClick = (Click){0};
    wakePending = NO;
    os_unfair_lock_unlock(&clickLock);

    if (click.uid[0]) {
        NSDictionary *target = @{@"target_kind":click.needs ? @"needs_you" : @"session",
                                 @"target_id":[NSString stringWithUTF8String:click.uid]};
        pendingTarget = [NSJSONSerialization dataWithJSONObject:target options:0 error:NULL];
    }
    pendingClick = YES;
    focusIfReady();
}

static void notificationClick(NSString *action, NSString *key, NSDictionary *target) {
    if (![action isKindOfClass:NSString.class] || ![action isEqualToString:UNNotificationDefaultActionIdentifier] ||
        ![key isKindOfClass:NSString.class] || key.length != notificationPrefix.length + 36 ||
        ![key hasPrefix:notificationPrefix]) return;
    NSString *suffix = [key substringFromIndex:notificationPrefix.length];
    if (![[[NSUUID alloc] initWithUUIDString:suffix].UUIDString isEqualToString:suffix]) return;
    if (target && ![target isKindOfClass:NSDictionary.class]) return;
    Click click = {0};
    if (target.count) {
        NSString *uid = target[@"target_id"];
        NSString *kind = target[@"target_kind"];
        if (![uid isKindOfClass:NSString.class] || uid.length != 36 ||
            ![kind isKindOfClass:NSString.class] || kind.length > 9 || !validTarget(target) ||
            ![uid getCString:click.uid maxLength:sizeof(click.uid) encoding:NSASCIIStringEncoding] ||
            click.uid[14] != '7' || !strchr("89ab",click.uid[19])) return;
        click.needs = [kind isEqualToString:@"needs_you"];
    }
    os_unfair_lock_lock(&clickLock);
    if (click.uid[0] || !wakePending) queuedClick = click;
    BOOL schedule = !wakePending;
    wakePending = YES;
    os_unfair_lock_unlock(&clickLock);
    if (schedule) dispatch_async(dispatch_get_main_queue(), ^{ drainClick(); });
}

@interface HexagonConfirmPanel : NSPanel
@end
@implementation HexagonConfirmPanel
- (void)cancelOperation:(id)sender { [self hexConfirmCancel:sender]; }
- (void)hexConfirmCancel:(id)sender { [NSApp stopModalWithCode:NSModalResponseCancel]; }
- (void)hexConfirmApprove:(id)sender { [NSApp stopModalWithCode:NSModalResponseOK]; }
@end

@implementation HexagonNative
// Owned child only. WNOWAIT keeps its PID reserved until Rust has retired the group.
+ (int)shellExited:(int)pid {
    siginfo_t status = {0};
    return pid > 1 && !waitid(P_PID, pid, &status, WEXITED | WNOHANG | WNOWAIT) && status.si_pid == pid;
}
+ (void)retireShellGroup:(int)pid {
    siginfo_t status = {0};
    if (pid <= 1) return;
    int rc;
    do { rc = waitid(P_PID,pid,&status,WEXITED | WNOHANG | WNOWAIT); } while (rc && errno == EINTR);
    if (!rc) killpg(pid,SIGKILL);
}
+ (void)bindMain:(uintptr_t)identity {
    if (!NSThread.isMainThread) return;
    mainWindow = nil;
    // Compare only against live AppKit objects, never dereference an incoming address.
    for (NSWindow *window in NSApp.windows) {
        if ((uintptr_t)(__bridge void *)window == identity && ![window isKindOfClass:NSPanel.class]) {
            mainWindow = window;
            break;
        }
    }
    focusIfReady();
}

+ (int)cli:(const Buffer *)source home:(const Buffer *)home pin:(const Buffer *)pin install:(int)install {
    @autoreleasepool {
        NSString *path = string(source), *root = string(home), *hash = string(pin);
        if (!path.isAbsolutePath || !root.isAbsolutePath || hash.length != 64) return Unavailable;
        int fd = open(path.fileSystemRepresentation, O_RDONLY | O_NOFOLLOW_ANY | O_NONBLOCK | O_CLOEXEC);
        if (fd < 0) return Unavailable;
        struct statfs volume;
        int result = Unavailable;
        if (pinned(fd,hash,-1) && !fstatfs(fd, &volume)) {
            result = place(fd,hash,root,path,install);
            if (volume.f_flags & MNT_RDONLY) result |= ReadOnlyVolume;
        }
        close(fd);
        return result;
    }
}

+ (NSInteger)choose:(NSOpenPanel *)panel {
    reviewWindow = panel;
    NSInteger result = [panel runModal];
    reviewWindow = nil;
    // D78-P0-5: Synchronously restore mainWindow key focus after XPC NSOpenPanel
    // dismissal while the app remains active so keyWindow return does not race.
    NSWindow *target = mainWindow;
    if (result == NSModalResponseOK && NSApp.active && target) {
        [target makeKeyAndOrderFront:nil];
    }
    focusIfReady();
    return result;
}
+ (uint64_t)epoch { return focusEpoch; }
+ (uint64_t)wakeEpoch { return atomic_load_explicit(&systemWakeEpoch, memory_order_acquire); }
+ (int)isSleeping { return atomic_load_explicit(&systemSleeping, memory_order_acquire); }
+ (uint64_t)secretZeroizeEpoch { return atomic_load_explicit(&secretZeroizeEpoch, memory_order_acquire); }
+ (int)secretZeroizeReason { return atomic_load_explicit(&secretZeroizeReason, memory_order_acquire); }
+ (uint64_t)focus {
    if (!NSThread.isMainThread || !NSApp.active || !NSApp.keyWindow ||
        NSApp.keyWindow != NSApp.mainWindow || NSApp.keyWindow != mainWindow) return 0;
    return focusEpoch;
}

+ (void)language:(Buffer *)tag {
    @autoreleasepool {
        NSString *preferred = NSLocale.preferredLanguages.firstObject;
        if (![preferred getCString:(char *)tag maxLength:sizeof(Buffer) encoding:NSUTF8StringEncoding]) {
            (*tag)[0] = 0;
        }
    }
}

static int promptOnMain(const Buffer *details, uint64_t epoch, Buffer *output,
        const Buffer *cancel, const Buffer *confirm, const Buffer *placeholder) {
    @autoreleasepool {
    // D74-3: Return -2 specifically for focus loss / focus-epoch change so Rust
    // distinguishes focus-loss cancellation from untrusted-proof failures (-1)
    // without weakening anti-clickjacking focus enforcement.
    if (!epoch || epoch != [HexagonNative focus]) return -2;
    NSString *body = string(details);
    NSString *no = string(cancel), *yes = string(confirm), *hint = string(placeholder);
    if (!body || !no || !yes || !hint) return -1;
    NSScreen *screen = mainWindow.screen;
    if (!screen || reviewWindow || epoch != [HexagonNative focus]) return -2;

    // Keep the controls outside the scrollable document, regardless of locale or line count.
    NSTextField *message = [NSTextField wrappingLabelWithString:body];
    message.preferredMaxLayoutWidth = 418;
    message.lineBreakMode = NSLineBreakByCharWrapping;
    message.maximumNumberOfLines = 0;
    CGFloat documentHeight = ceil(message.fittingSize.height) + 4;
    message.frame = NSMakeRect(0, 0, 418, documentHeight);
    CGFloat bottom = output ? 108 : 64;
    CGFloat height = MIN(documentHeight, floor(screen.visibleFrame.size.height * 0.55));
    CGFloat top = bottom + height;
    HexagonConfirmPanel *window = [[HexagonConfirmPanel alloc]
        initWithContentRect:NSMakeRect(0, 0, 480, top + 84)
        styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO screen:screen];
    window.title = @"Hexagon";
    window.releasedWhenClosed = NO;
    window.contentView.userInterfaceLayoutDirection = NSUserInterfaceLayoutDirectionLeftToRight;
    window.accessibilitySubrole = NSAccessibilityDialogSubrole;
    window.accessibilityRoleDescription = @"alert";
    NSImageView *icon = [NSImageView imageViewWithImage:NSApp.applicationIconImage];
    icon.frame = NSMakeRect(20, top + 16, 48, 48);
    [window.contentView addSubview:icon];
    NSTextField *title = [NSTextField labelWithString:@"Hexagon"];
    title.font = [NSFont boldSystemFontOfSize:16];
    title.frame = NSMakeRect(80, top + 28, 380, 24);
    [window.contentView addSubview:title];
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(20, bottom, 440, height)];
    scroll.borderType = NSNoBorder;
    scroll.drawsBackground = NO;
    scroll.hasVerticalScroller = YES;
    scroll.autohidesScrollers = YES;
    scroll.documentView = message;
    [scroll.contentView scrollToPoint:NSMakePoint(0, message.flipped ? 0 : documentHeight - height)];
    [window.contentView addSubview:scroll];

    NSSecureTextField *field = nil;
    if (output) {
        field = [[NSSecureTextField alloc] initWithFrame:NSMakeRect(20, 64, 440, 26)];
        field.placeholderString = hint;
        field.accessibilityLabel = field.placeholderString;
        [window.contentView addSubview:field];
    }
    NSButton *cancelBtn = [NSButton buttonWithTitle:no target:window action:@selector(hexConfirmCancel:)];
    NSButton *confirmBtn = [NSButton buttonWithTitle:yes target:window action:@selector(hexConfirmApprove:)];
    cancelBtn.frame = NSMakeRect(20, 16, 214, 32);
    confirmBtn.frame = NSMakeRect(246, 16, 214, 32);
    [window.contentView addSubview:cancelBtn];
    [window.contentView addSubview:confirmBtn];
    cancelBtn.keyEquivalent = @"\x1b";
    confirmBtn.keyEquivalent = @"";
    confirmBtn.refusesFirstResponder = YES;
    confirmBtn.enabled = NO;
    cancelBtn.accessibilityIdentifier = @"hexagon.confirm.cancel";
    confirmBtn.accessibilityIdentifier = @"hexagon.confirm.approve";
    window.defaultButtonCell = nil;
    window.initialFirstResponder = field ? (NSView *)field : cancelBtn;
    window.accessibilityIdentifier = @"hexagon.native_confirm.panel";
    if (epoch != [HexagonNative focus]) return -2;
    reviewWindow = window;
    __block uint64_t since = 0;
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    // Start a new dwell on every key acquisition, including an activating click.
    id key = [center addObserverForName:NSWindowDidBecomeKeyNotification object:window queue:nil
        usingBlock:^(NSNotification *n) {
            confirmBtn.enabled = NO;
            NSRect frame = screen.visibleFrame;
            [window setFrameOrigin:NSMakePoint(NSMidX(frame) - NSWidth(window.frame) / 2,
                                               NSMidY(frame) - NSHeight(window.frame) / 2)];
            window.defaultButtonCell = nil;
            [window makeFirstResponder:window.initialFirstResponder];
            since = 0;
        }];
    NSTimer *timer = [NSTimer timerWithTimeInterval:0.03 repeats:YES block:^(NSTimer *tick) {
        if (!(reviewWindow == window && epoch == focusEpoch && NSApp.active &&
              window.keyWindow && window.visible && NSApp.modalWindow == window)) {
            confirmBtn.enabled = NO;
            since = 0;
            return;
        }
        uint64_t now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        if (!since) since = now;
        NSRect left = [cancelBtn convertRect:cancelBtn.bounds toView:nil];
        NSRect right = [confirmBtn convertRect:confirmBtn.bounds toView:nil];
        confirmBtn.enabled = NSMinX(left) < NSMinX(right) && now - since >= 300000000 &&
            !window.defaultButtonCell && !confirmBtn.keyEquivalent.length;
    }];
    [NSRunLoop.mainRunLoop addTimer:timer forMode:NSModalPanelRunLoopMode];
    // AXPress does not replace currentEvent. Track only the key still being dispatched.
    __block NSEvent *inFlightKey = nil;
    id keyMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:(NSEventMaskKeyDown | NSEventMaskKeyUp)
        handler:^NSEvent *(NSEvent *e) {
            if (e.type == NSEventTypeKeyDown || e.type == NSEventTypeKeyUp) {
                inFlightKey = e;
                CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopCommonModes, ^{
                    if (inFlightKey == e) inFlightKey = nil;
                });
                CFRunLoopWakeUp(CFRunLoopGetMain());
                if (e.type == NSEventTypeKeyDown && [e.charactersIgnoringModifiers isEqualToString:@"\x1b"]) {
                    [window cancelOperation:nil];
                    return nil;
                }
            }
            return e;
        }];
    NSModalResponse answer = NSModalResponseStop;
    BOOL keyTriggered = NO;
    @try {
        if (keyMonitor) answer = [NSApp runModalForWindow:window];
        keyTriggered = inFlightKey != nil && inFlightKey == NSApp.currentEvent;
    } @finally {
        if (keyMonitor) [NSEvent removeMonitor:keyMonitor];
        inFlightKey = nil;
        [window orderOut:nil];
    }
    uint64_t postFocus = [HexagonNative focus];
    uint64_t elapsed = since ? (clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - since) : 0;
    [timer invalidate];
    [center removeObserver:key];
    reviewWindow = nil;
    focusIfReady();
    int result = answer == NSModalResponseCancel ? 0 : -1;
    if (answer == NSModalResponseAbort || epoch != postFocus) result = -2;
    else if (answer == NSModalResponseOK && confirmBtn.enabled && since &&
             elapsed >= 250000000 && !keyTriggered) {
        result = 1;
        if (field) {
            NSString *value = field.stringValue;
            NSUInteger n = 0;
            NSRange rest = NSMakeRange(0, value.length);
            BOOL ok = [value getBytes:output maxLength:sizeof(Buffer) usedLength:&n encoding:NSUTF8StringEncoding
                             options:0 range:rest remainingRange:&rest];
            result = ok && !rest.length && n ? (int)n : -1;
        }
    }
    [field abortEditing];
    field.stringValue = @"";
    return result;
    }
}

+ (int)prompt:(const Buffer *)details epoch:(uint64_t)epoch output:(Buffer *)output
        cancel:(const Buffer *)cancel confirm:(const Buffer *)confirm placeholder:(const Buffer *)placeholder {
    if (NSThread.isMainThread) {
        return promptOnMain(details, epoch, output, cancel, confirm, placeholder);
    }
    __block int result = -1;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    if (!done) return -1;
    dispatch_async(dispatch_get_main_queue(), ^{
        @autoreleasepool {
            result = promptOnMain(details, epoch, output, cancel, confirm, placeholder);
        }
        dispatch_semaphore_signal(done);
    });
    dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
    return result;
}

static int requestNotifications(UNUserNotificationCenter *center, int64_t nanos) {
    static atomic_bool requesting;
    return waitForPermission(&requesting, nanos, ^BOOL(PermissionReply done) {
        if (!center) return NO;
        [center requestAuthorizationWithOptions:UNAuthorizationOptionAlert|UNAuthorizationOptionSound|UNAuthorizationOptionBadge
            completionHandler:^(BOOL granted, NSError *error) {
                done(error ? -1 : (int)granted);
            }];
        return YES;
    });
}

+ (int)enable {
    if (!delegate || NSThread.isMainThread) return -1;
    @autoreleasepool {
        return requestNotifications(UNUserNotificationCenter.currentNotificationCenter, 60*NSEC_PER_SEC);
    }
}

+ (void)retireTargets {
    if (!NSThread.isMainThread) return;
    pendingTarget = nil;
    os_unfair_lock_lock(&clickLock);
    queuedClick = (Click){0}; // Preserve any scheduled wake as focus only.
    os_unfair_lock_unlock(&clickLock);
}
+ (int)hasClick {
    if (!NSThread.isMainThread || !mainWindow || reviewWindow || !pendingTarget || pendingClick) return 0;
    os_unfair_lock_lock(&clickLock);
    BOOL superseded = queuedClick.uid[0] != 0;
    os_unfair_lock_unlock(&clickLock);
    return !superseded;
}
+ (void)takeClick:(Buffer *)out {
    if (![self hasClick] || pendingTarget.length >= sizeof(Buffer)) return;
    [pendingTarget getBytes:out length:pendingTarget.length];
    pendingTarget = nil;
}
+ (void)badge:(NSUInteger)count {
    if (NSThread.isMainThread) NSApp.dockTile.badgeLabel = count ? @(count).stringValue : nil;
}
// Keep one system request per class until its completion, including error paths.
static void submitNotification(UNUserNotificationCenter *center, NSString *body,
                               NSDictionary *target, BOOL same, BOOL sound) {
    static atomic_bool busy[2];
    if (!NSThread.isMainThread || !center || !body || !validTarget(target) || (same && [HexagonNative focus])) return;
    unsigned lane = [target[@"target_kind"] isEqual:@"needs_you"];
    if (atomic_exchange(&busy[lane], true)) return;
    @try {
        UNMutableNotificationContent *content = [UNMutableNotificationContent new];
        content.title = @"Hexagon";
        content.body = body;
        content.userInfo = target;
        if (sound) content.sound = UNNotificationSound.defaultSound;
        NSString *key = [notificationPrefix stringByAppendingString:NSUUID.UUID.UUIDString];
        [center addNotificationRequest:[UNNotificationRequest requestWithIdentifier:key content:content trigger:nil]
            withCompletionHandler:^(NSError *error) { atomic_store(&busy[lane], false); }];
    } @catch (NSException *exception) {
        atomic_store(&busy[lane], false);
    }
}

+ (void)notify:(const Buffer *)message target:(const Buffer *)json same:(int)same sound:(int)sound {
    @autoreleasepool {
        if (!NSThread.isMainThread || !delegate) return;
        NSData *data = [string(json) dataUsingEncoding:NSUTF8StringEncoding];
        if (!data) return;
        NSDictionary *target = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
        submitNotification(UNUserNotificationCenter.currentNotificationCenter, string(message), target, same, sound);
    }
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)center willPresentNotification:(UNNotification *)notification
        withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completion {
    if (@available(macOS 11.0,*)) completion(UNNotificationPresentationOptionBanner|UNNotificationPresentationOptionSound);
    else completion(UNNotificationPresentationOptionSound);
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center didReceiveNotificationResponse:(UNNotificationResponse *)response withCompletionHandler:(void (^)(void))completion {
    @try {
        UNNotificationRequest *request = response.notification.request;
        if (request.content) notificationClick(response.actionIdentifier, request.identifier, request.content.userInfo);
    } @finally {
        completion();
    }
}
@end

static void abortReviewModal(void) {
    ++focusEpoch;
    // D75-3: abortModal throws NSAbortModalException, which is swallowed
    // at the NSNotificationCenter boundary and leaves orderOut + wake as
    // unreachable dead code on macOS 26. stopModalWithCode: is non-throwing,
    // so orderOut and the ApplicationDefined wake event dismiss the modal
    // immediately (< 100 ms) on focus loss.
    NSWindow *modal = reviewWindow;
    if (modal != nil) {
        [NSApp stopModalWithCode:NSModalResponseAbort];
        [modal orderOut:nil];
        NSWindow *activeModal = NSApp.modalWindow;
        if (activeModal != nil && activeModal != modal) {
            [activeModal orderOut:nil];
        }
        NSEvent *wake = [NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                           location:NSZeroPoint
                                      modifierFlags:0
                                          timestamp:0
                                       windowNumber:0
                                            context:nil
                                            subtype:0
                                              data1:0
                                              data2:0];
        if (wake != nil) {
            [NSApp postEvent:wake atStart:YES];
        }
    }
}

__attribute__((constructor)) static void monitorApplication(void) {
    @autoreleasepool {
        focusEpoch = 1;
        NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
        [center addObserverForName:NSWindowDidResignKeyNotification object:nil queue:nil usingBlock:^(NSNotification *n) {
            if (n.object == mainWindow && !reviewWindow) ++focusEpoch;
        }];
        [center addObserverForName:NSApplicationDidResignActiveNotification object:nil queue:nil usingBlock:^(NSNotification *n) {
            abortReviewModal();
        }];
        [center addObserverForName:NSApplicationDidHideNotification object:nil queue:nil usingBlock:^(NSNotification *n) {
            abortReviewModal();
        }];
        [center addObserverForName:NSWindowWillCloseNotification object:nil queue:nil usingBlock:^(NSNotification *n) {
            if (n.object == mainWindow) abortReviewModal();
        }];
        [center addObserverForName:NSWindowDidBecomeKeyNotification object:nil queue:nil usingBlock:^(NSNotification *n) {
            if (reviewWindow && n.object != mainWindow && n.object != reviewWindow) abortReviewModal();
        }];
        [center addObserverForName:NSApplicationWillFinishLaunchingNotification object:nil queue:nil usingBlock:^(NSNotification *n) {
            (void)n;
            if ([NSBundle.mainBundle.bundleIdentifier isEqualToString:@"dev.hexagon.app"]) {
                delegate = [HexagonNative new];
                UNUserNotificationCenter.currentNotificationCenter.delegate = delegate;
            }
            static dispatch_once_t workspaceOnce;
            dispatch_once(&workspaceOnce, ^{
                NSNotificationCenter *workspaceCenter = NSWorkspace.sharedWorkspace.notificationCenter;
                [workspaceCenter addObserverForName:NSWorkspaceWillSleepNotification object:nil queue:nil usingBlock:^(NSNotification *sn) {
                    (void)sn;
                    atomic_store_explicit(&systemSleeping, 1, memory_order_release);
                    atomic_store_explicit(&secretZeroizeReason, 1, memory_order_release);
                    atomic_fetch_add_explicit(&secretZeroizeEpoch, 1, memory_order_acq_rel);
                }];
                [workspaceCenter addObserverForName:NSWorkspaceDidWakeNotification object:nil queue:nil usingBlock:^(NSNotification *wn) {
                    (void)wn;
                    atomic_store_explicit(&systemSleeping, 0, memory_order_release);
                    atomic_fetch_add_explicit(&systemWakeEpoch, 1, memory_order_acq_rel);
                }];
                [workspaceCenter addObserverForName:NSWorkspaceScreensDidSleepNotification object:nil queue:nil usingBlock:^(NSNotification *ln) {
                    (void)ln;
                    atomic_store_explicit(&secretZeroizeReason, 2, memory_order_release);
                    atomic_fetch_add_explicit(&secretZeroizeEpoch, 1, memory_order_acq_rel);
                }];
                NSDistributedNotificationCenter *distCenter = [NSDistributedNotificationCenter defaultCenter];
                [distCenter addObserverForName:@"com.apple.screenIsLocked" object:nil queue:nil usingBlock:^(NSNotification *dn) {
                    (void)dn;
                    atomic_store_explicit(&secretZeroizeReason, 2, memory_order_release);
                    atomic_fetch_add_explicit(&secretZeroizeEpoch, 1, memory_order_acq_rel);
                }];
            });
        }];
    }
}
