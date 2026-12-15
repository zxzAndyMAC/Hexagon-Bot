#import <AppKit/AppKit.h>
#import <UserNotifications/UserNotifications.h>
#import <CommonCrypto/CommonDigest.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <unistd.h>

typedef unsigned char Buffer[4096];
static NSString *string(const Buffer *bytes) {
    size_t n = strnlen((const char *)bytes, sizeof(Buffer));
    if (!n || n == sizeof(Buffer)) return nil;
    return [[NSString alloc] initWithBytes:bytes length:n encoding:NSUTF8StringEncoding];
}

enum { Unavailable, Available, Installed, Blocked };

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
static int place(int source, NSString *pin, NSString *home, BOOL install) {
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
static __weak NSWindow *reviewWindow;
static BOOL pendingClick;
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

static void notificationClick(NSString *action, NSString *key) {
    if (!NSThread.isMainThread || ![action isEqualToString:UNNotificationDefaultActionIdentifier]
        || ![key hasPrefix:notificationPrefix]) return;
    NSString *suffix = [key substringFromIndex:notificationPrefix.length];
    if (![[[NSUUID alloc] initWithUUIDString:suffix].UUIDString isEqualToString:suffix]) return;
    pendingClick = YES;
    focusIfReady();
}

@implementation HexagonNative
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
        int result = pinned(fd,hash,-1) ? place(fd,hash,root,install) : Unavailable;
        close(fd);
        return result;
    }
}

+ (uint64_t)epoch { return focusEpoch; }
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

+ (int)prompt:(const Buffer *)details epoch:(uint64_t)epoch output:(Buffer *)output
        cancel:(const Buffer *)cancel confirm:(const Buffer *)confirm placeholder:(const Buffer *)placeholder {
    @autoreleasepool {
    if (!epoch || epoch != [self focus]) return -1;
    NSString *body = string(details);
    NSString *no = string(cancel), *yes = string(confirm), *hint = string(placeholder);
    if (!body || !no || !yes || !hint) return -1;
    NSAlert *alert = [NSAlert new];
    alert.alertStyle = NSAlertStyleWarning;
    alert.messageText = @"Hexagon";
    alert.informativeText = body;
    NSSecureTextField *field = nil;
    if (output) {
        field = [[NSSecureTextField alloc] initWithFrame:NSMakeRect(0, 0, 400, 26)];
        field.placeholderString = hint;
        field.accessibilityLabel = field.placeholderString;
        alert.accessoryView = field;
        alert.window.initialFirstResponder = field;
    }
    [alert addButtonWithTitle:no];
    [alert addButtonWithTitle:yes];
    reviewWindow = alert.window;
    NSModalResponse answer = [alert runModal];
    reviewWindow = nil;
    focusIfReady();
    int result = 0;
    if (epoch != focusEpoch || !NSApp.active) result = -1;
    else if (answer == NSAlertSecondButtonReturn) {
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

+ (int)enable {
    if (!delegate || NSThread.isMainThread) return 0;
    dispatch_semaphore_t wait = dispatch_semaphore_create(0);
    __block BOOL enabled = NO;
    [UNUserNotificationCenter.currentNotificationCenter requestAuthorizationWithOptions:UNAuthorizationOptionAlert
        completionHandler:^(BOOL granted, NSError *error) {
            enabled = granted && !error;
            dispatch_semaphore_signal(wait);
        }];
    return !dispatch_semaphore_wait(wait,dispatch_time(DISPATCH_TIME_NOW,60*NSEC_PER_SEC)) && enabled;
}

+ (void)notify:(const Buffer *)message {
    @autoreleasepool {
        NSString *body = string(message);
        if (!delegate || !body) return;
        UNMutableNotificationContent *content = [UNMutableNotificationContent new];
        content.title = @"Hexagon";
        content.body = body;
        NSString *key = [notificationPrefix stringByAppendingString:NSUUID.UUID.UUIDString];
        [UNUserNotificationCenter.currentNotificationCenter addNotificationRequest:
            [UNNotificationRequest requestWithIdentifier:key content:content trigger:nil] withCompletionHandler:nil];
    }
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center didReceiveNotificationResponse:(UNNotificationResponse *)response withCompletionHandler:(void (^)(void))completion {
    NSString *action = response.actionIdentifier;
    NSString *key = response.notification.request.identifier;
    dispatch_async(dispatch_get_main_queue(), ^{
        notificationClick(action, key);
    });
    completion();
}
@end

__attribute__((constructor)) static void monitorApplication(void) {
    @autoreleasepool {
        focusEpoch = 1;
        NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
        [center addObserverForName:NSApplicationDidResignActiveNotification object:nil queue:nil usingBlock:^(NSNotification *n) {
            ++focusEpoch;
            if (reviewWindow && NSApp.modalWindow == reviewWindow) [NSApp abortModal];
        }];
        [center addObserverForName:NSApplicationWillFinishLaunchingNotification object:nil queue:nil usingBlock:^(NSNotification *n) {
            if ([NSBundle.mainBundle.bundleIdentifier isEqualToString:@"dev.hexagon.app"]) {
                delegate = [HexagonNative new];
                UNUserNotificationCenter.currentNotificationCenter.delegate = delegate;
            }
        }];
    }
}
