// AppKit supplies the complete NSPasteboard here. Wry reduces it to file
// paths, so counting paths at the Rust WindowEvent boundary alone is lossy.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <objc/runtime.h>
#import <sys/resource.h>

// Rust requires conformance before accepting any WindowEvent. Only add it
// after checking the installed implementation on the sole Wry destination.
@protocol HexagonDirectoryDestination
@end

@interface HexagonNative : NSObject
+ (uint64_t)focus;
+ (uint64_t)epoch;
+ (NSInteger)choose:(NSOpenPanel *)panel;
@end
typedef unsigned char Buffer[4096];
static NSArray<NSURL *> *pending;
typedef Buffer DropPaths[128];
typedef int32_t PointPair[2];
typedef int32_t HoverSlot[3];
enum { HoverNone = 0, HoverEnter = 1, HoverOver = 2, HoverLeave = 3 };
static const uint64_t kHoverThrottleNs = 32ULL * NSEC_PER_MSEC;
// Main owns this slot until claim. Only the final lease may release a claimed slot.
static NSPasteboard *source;
static NSInteger revision;
static NSPoint point;
static uint64_t dropFocus;
static _Atomic(bool) claimed, invalidated;
static HoverSlot hoverQueue[8];
static int hoverHead = 0, hoverCount = 0;
static BOOL hoverActive = NO;
static uint64_t hoverLastEmitNs = 0;
typedef unsigned char PasteImage[20 * 1024 * 1024];
static uint64_t epoch;
@interface HexagonPicker : NSObject
+ (int)hasHover;
@end

static void pushHover(int32_t phase, int32_t x, int32_t y) {
    if (!NSThread.isMainThread) return;
    if (phase == HoverOver && hoverCount > 0) {
        int last = (hoverHead + hoverCount - 1) % 8;
        if (hoverQueue[last][0] == HoverOver) {
            hoverQueue[last][1] = x;
            hoverQueue[last][2] = y;
            return;
        }
    }
    if (hoverCount == 8) {
        // Never overwrite an unconsumed HoverLeave: prefer evicting an older HoverOver,
        // else the oldest non-HoverLeave slot.
        int victim = -1;
        for (int i = 0; i < hoverCount; ++i) {
            int idx = (hoverHead + i) % 8;
            if (hoverQueue[idx][0] == HoverOver) {
                victim = i;
                break;
            }
            if (victim < 0 && hoverQueue[idx][0] != HoverLeave) {
                victim = i;
            }
        }
        if (victim < 0) {
            if (phase == HoverLeave) {
                int last = (hoverHead + hoverCount - 1) % 8;
                hoverQueue[last][1] = x;
                hoverQueue[last][2] = y;
            }
            return;
        }
        for (int i = victim; i + 1 < hoverCount; ++i) {
            int dst = (hoverHead + i) % 8;
            int src = (hoverHead + i + 1) % 8;
            hoverQueue[dst][0] = hoverQueue[src][0];
            hoverQueue[dst][1] = hoverQueue[src][1];
            hoverQueue[dst][2] = hoverQueue[src][2];
        }
        hoverCount--;
    }
    int tail = (hoverHead + hoverCount) % 8;
    hoverQueue[tail][0] = phase;
    hoverQueue[tail][1] = x;
    hoverQueue[tail][2] = y;
    hoverCount++;
}

static void recordHoverLeave(int32_t x, int32_t y) {
    if (!NSThread.isMainThread) return;
    if (hoverActive) {
        hoverActive = NO;
        hoverLastEmitNs = 0;
        pushHover(HoverLeave, x, y);
    }
}

// INV-V38-DROP-01: Extract coordinates ONLY via convertPoint + pageZoom.
// ZERO NSPasteboard / draggingPasteboard reads during hover.
static BOOL extractHoverPoint(WKWebView *web, id<NSDraggingInfo> sender, int32_t *outX, int32_t *outY) {
    if (!NSThread.isMainThread || !web || !sender) return NO;
    @try {
        NSPoint p = [web convertPoint:sender.draggingLocation fromView:nil];
        if (!NSPointInRect(p, web.bounds)) return NO;
        if (!web.flipped) p.y = NSHeight(web.bounds) - p.y;
        CGFloat zoom = web.pageZoom;
        if (!isfinite(zoom) || zoom <= 0.0) return NO;
        double x = p.x / zoom;
        double y = p.y / zoom;
        if (!isfinite(x) || !isfinite(y) || x < 0 || y < 0 || x > INT32_MAX || y > INT32_MAX) return NO;
        *outX = (int32_t)x;
        *outY = (int32_t)y;
        return YES;
    } @catch (NSException *exception) {
        return NO;
    }
}

static NSDragOperation handleHoverMove(WKWebView *web, id<NSDraggingInfo> sender, BOOL isEnter) {
    int32_t x = 0, y = 0;
    if (extractHoverPoint(web, sender, &x, &y)) {
        uint64_t now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        if (isEnter || !hoverActive) {
            hoverActive = YES;
            hoverLastEmitNs = now;
            pushHover(HoverEnter, x, y);
        } else if (now - hoverLastEmitNs >= kHoverThrottleNs) {
            hoverLastEmitNs = now;
            pushHover(HoverOver, x, y);
        }
    }
    return NSDragOperationCopy;
}

static void handleHoverExit(WKWebView *web, id<NSDraggingInfo> sender) {
    int32_t x = 0, y = 0;
    (void)extractHoverPoint(web, sender, &x, &y);
    recordHoverLeave(x, y);
}

static BOOL localFile(NSURL *url) {
    return url.isFileURL && url.path.isAbsolutePath &&
        ![url.absoluteString containsString:@"%00"] &&
        (!url.host.length || [url.host isEqual:@"localhost"]) &&
        !url.query && !url.fragment && !url.user && !url.password && !url.port &&
        ![url.path hasPrefix:@"//"] &&
        [url.path rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location == NSNotFound;
}
static BOOL captureDrop(NSPasteboard *board, NSPoint p, uint64_t focus) {
    if (!NSThread.isMainThread || claimed || source || pending || !focus ||
        !isfinite(p.x) || !isfinite(p.y) || p.x < 0 || p.y < 0 ||
        p.x > INT32_MAX || p.y > INT32_MAX) return NO;
    // Keep this exact interaction. Never reopen a pasteboard by name.
    NSString *name = board.name;
    if (!name.length || [@[NSPasteboardNameGeneral, NSPasteboardNameFind,
            NSPasteboardNameRuler, NSPasteboardNameFont] containsObject:name]) return NO;
    revision = board.changeCount;
    point = p;
    dropFocus = focus;
    invalidated = false;
    source = board;
    return YES;
}

static BOOL currentDrop(uint64_t deadline) {
    return claimed && !invalidated && [HexagonNative epoch] == dropFocus &&
        clock_gettime_nsec_np(CLOCK_UPTIME_RAW) < deadline && source.changeCount == revision;
}

static int classifyDrop(DropPaths *output) {
    uint64_t deadline = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) + 3 * NSEC_PER_SEC;
    if (NSThread.isMainThread || !currentDrop(deadline)) return 0;
    NSArray *items = source.pasteboardItems;
    if (!items.count || items.count > 128 || !currentDrop(deadline)) return 0;
    NSUInteger n = 0;
    for (NSPasteboardItem *item in items) {
        if (!currentDrop(deadline)) return 0;
        NSString *text = [item stringForType:NSPasteboardTypeFileURL];
        if (!text.length || text.length > 16384 || !currentDrop(deadline)) return 0;
        NSString *other = [item stringForType:NSPasteboardTypeURL];
        if (!currentDrop(deadline) || (other ? ![other isEqual:text] :
                [item.types containsObject:NSPasteboardTypeURL])) return 0;
        NSURL *url = [NSURL URLWithString:text];
        if (!localFile(url) || ![url.path getCString:(char *)(*output)[n++]
                maxLength:sizeof(Buffer) encoding:NSUTF8StringEncoding]) return 0;
    }
    return currentDrop(deadline) ? (int)n : 0;
}

// The pasteboard and its lazy representation stay on one worker. The API
// exposes no size until dataForType returns, so check before the first copy.
static int readImage(NSPasteboard *board, uint64_t expected, PasteImage *output) {
    if (NSThread.isMainThread || !expected || expected != [HexagonNative epoch]) return -1;
    NSInteger revision = board.changeCount;
    NSString *type = [board availableTypeFromArray:@[NSPasteboardTypePNG,@"public.jpeg",@"org.webmproject.webp",@"com.compuserve.gif"]];
    if (!type || revision != board.changeCount || expected != [HexagonNative epoch]) return -1;
    NSData *image = [board dataForType:type];
    NSUInteger size = image.length;
    if (!size || size > sizeof(PasteImage) || revision != board.changeCount ||
        expected != [HexagonNative epoch]) return -1;
    [image getBytes:output length:size];
    return (int)size;
}

@implementation HexagonPicker
// The isolated regression probe reads process CPU before and after its idle window.
+ (uint64_t)cpuMicros {
    struct rusage usage;
    if (getrusage(RUSAGE_SELF, &usage) != 0) return 0;
    return (uint64_t)(usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) * 1000000
        + usage.ru_utime.tv_usec + usage.ru_stime.tv_usec;
}
+ (int)hasHover { return NSThread.isMainThread && hoverCount > 0; }
+ (int)waiting { return NSThread.isMainThread && !claimed && source; }
+ (void)discard { if ([self waiting]) source = nil; }
+ (void)clear {
    if (!NSThread.isMainThread) return;
    pending = nil;
    invalidated = true;
    recordHoverLeave(0, 0);
    [self discard];
}
+ (int)takeHover:(HoverSlot *)out {
    if (!NSThread.isMainThread || !out || hoverCount <= 0) return 0;
    (*out)[0] = hoverQueue[hoverHead][0];
    (*out)[1] = hoverQueue[hoverHead][1];
    (*out)[2] = hoverQueue[hoverHead][2];
    hoverHead = (hoverHead + 1) % 8;
    hoverCount--;
    return 1;
}
static int pickOnMain(int avatar) {
    @autoreleasepool {
        if (!NSThread.isMainThread || pending) return -1;
        if (!(epoch = [HexagonNative focus])) return -2;
        NSOpenPanel *panel = NSOpenPanel.openPanel;
        panel.canChooseFiles = YES;
        panel.canChooseDirectories = !avatar;
        panel.allowsMultipleSelection = !avatar;
        panel.resolvesAliases = NO;
        panel.canCreateDirectories = NO;
        if (avatar) {
            if (@available(macOS 11.0,*)) panel.allowedContentTypes = @[UTTypePNG,UTTypeJPEG,UTTypeWebP,UTTypeGIF];
            else return -1;
        }
        // D78-P0-5 (INV-D78-06): Check app activation + focusEpoch (not keyWindow)
        // after NSOpenPanel dismissal so XPC NSRemoteSavePanel focus return never
        // false-positives while app switch / clickjacking still fails closed (-2).
        NSInteger response = [HexagonNative choose:panel];
        if (response == NSModalResponseAbort) return -2;
        if (response != NSModalResponseOK) return 0;
        if (!NSApp.active || epoch != [HexagonNative epoch]) return -2;
        if (!panel.URLs.count || panel.URLs.count > 128 || (avatar && panel.URLs.count != 1)) return -1;
        pending = panel.URLs;
        return (int)pending.count;
    }
}

+ (int)pick:(int)avatar {
    if (NSThread.isMainThread) {
        return pickOnMain(avatar);
    }
    __block int result = -1;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    if (!done) return -1;
    dispatch_async(dispatch_get_main_queue(), ^{
        @autoreleasepool {
            result = pickOnMain(avatar);
        }
        dispatch_semaphore_signal(done);
    });
    dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
    return result;
}
+ (int)claim:(PointPair *)out {
    if (![self waiting] || dropFocus != [HexagonNative focus]) {
        [self discard];
        return 0;
    }
    (*out)[0] = (int32_t)point.x;
    (*out)[1] = (int32_t)point.y;
    claimed = true;
    return 1;
}
+ (int)readDrop:(DropPaths *)out {
    @autoreleasepool {
        @try { return classifyDrop(out); }
        @catch (NSException *exception) { return 0; }
    }
}
+ (void)finishDrop {
    if (claimed) {
        source = nil;
        claimed = false;
    }
}
+ (int)item:(int)index output:(Buffer *)output {
    if (!NSThread.isMainThread || index < 0 || index >= pending.count) return 0;
    NSURL *url = pending[index];
    return localFile(url) && [url.path getCString:(char *)output maxLength:sizeof(Buffer) encoding:NSUTF8StringEncoding];
}
+ (int)paste:(uint64_t)expected output:(PasteImage *)output {
    if (NSThread.isMainThread) return -1;
    @autoreleasepool {
        @try {
            return readImage(NSPasteboard.generalPasteboard, expected, output);
        } @catch (NSException *exception) {
            return -1;
        }
    }
}
@end

static BOOL performDrop(WKWebView *web, id<NSDraggingInfo> sender, NSWindow *key) {
    int32_t leaveX = 0, leaveY = 0;
    (void)extractHoverPoint(web, sender, &leaveX, &leaveY);
    recordHoverLeave(leaveX, leaveY);
    if (!NSThread.isMainThread || claimed || source || pending ||
        !key || web.window != key) return YES;
    uint64_t focus = [HexagonNative focus];
    if (!focus) return YES;
    @try {
        NSPoint p = [web convertPoint:sender.draggingLocation fromView:nil];
        if (!NSPointInRect(p,web.bounds)) return YES;
        if (!web.flipped) p.y = NSHeight(web.bounds) - p.y;
        captureDrop(sender.draggingPasteboard, NSMakePoint(p.x/web.pageZoom,p.y/web.pageZoom), focus);
    } @catch (NSException *exception) { return YES; }
    return YES;
}

// Scope the adapter to Wry's concrete WKWebView class. Never change the
// implementations on NSView or WKWebView. An invalid drag is consumed here,
// without invoking either Wry or WebKit's default navigation.
static Class installed;
static NSMutableArray *dropObservers;

static void guardDestination(NSView *view) {
    if (installed) return;
    if (![view isKindOfClass:WKWebView.class]) {
        for (NSView *child in view.subviews) guardDestination(child);
        return;
    }
    Class cls = object_getClass(view);
    if (cls == installed || ![NSStringFromClass(cls) containsString:@"::WryWebView"]) return;
    SEL drop = @selector(performDragOperation:);
    Method method = class_getInstanceMethod(cls, drop);
    IMP original = method ? method_getImplementation(method) : NULL;
    if (installed || !original ||
        original == class_getMethodImplementation(WKWebView.class, drop)) {
        [view unregisterDraggedTypes];
        return;
    }
    // Wry also calls collect_paths on entry. Never invoke it or WebKit's fallback.
    // INV-V38-DROP-01: Hook draggingEntered:, draggingUpdated:, draggingExited: ONLY on cls.
    SEL enterSel = @selector(draggingEntered:);
    SEL updateSel = @selector(draggingUpdated:);
    SEL exitSel = @selector(draggingExited:);
    Method enterMethod = class_getInstanceMethod(cls, enterSel);
    Method updateMethod = class_getInstanceMethod(cls, updateSel);
    if (!enterMethod || !updateMethod) { [view unregisterDraggedTypes]; return; }
    IMP onEnter = imp_implementationWithBlock(^NSDragOperation(id destination, id<NSDraggingInfo> sender) {
        return handleHoverMove(destination, sender, YES);
    });
    IMP onUpdate = imp_implementationWithBlock(^NSDragOperation(id destination, id<NSDraggingInfo> sender) {
        return handleHoverMove(destination, sender, NO);
    });
    IMP onExit = imp_implementationWithBlock(^void(id destination, id<NSDraggingInfo> sender) {
        handleHoverExit(destination, sender);
    });
    class_replaceMethod(cls, enterSel, onEnter, method_getTypeEncoding(enterMethod));
    class_replaceMethod(cls, updateSel, onUpdate, method_getTypeEncoding(updateMethod));
    Method exitMethod = class_getInstanceMethod(cls, exitSel);
    const char *exitTypes = exitMethod ? method_getTypeEncoding(exitMethod) : "v@:@";
    if (!class_addMethod(cls, exitSel, onExit, exitTypes)) {
        class_replaceMethod(cls, exitSel, onExit, exitTypes);
    }
    // WK never received draggingEntered:. Do not let its inherited prepare veto a local drop.
    IMP prepare = imp_implementationWithBlock(^BOOL(id destination, id<NSDraggingInfo> sender) {
        return YES;
    });
    class_replaceMethod(cls, @selector(prepareForDragOperation:), prepare, method_getTypeEncoding(method));
    IMP guarded = imp_implementationWithBlock(^BOOL(id destination, id<NSDraggingInfo> sender) {
        return !NSThread.isMainThread || performDrop(destination, sender, NSApp.keyWindow);
    });
    class_replaceMethod(cls, drop, guarded, method_getTypeEncoding(method));
    if (class_getMethodImplementation(cls, drop) != guarded ||
        !class_addProtocol(cls, @protocol(HexagonDirectoryDestination))) {
        [view unregisterDraggedTypes];
        return;
    }
    installed = cls;
    for (id token in dropObservers)
        [NSNotificationCenter.defaultCenter removeObserver:token];
    dropObservers = nil;
}

__attribute__((constructor)) static void installDropGuard(void) {
    @autoreleasepool {
        NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
        dropObservers = [NSMutableArray arrayWithCapacity:3];
        // The main window starts hidden. Install synchronously on window
        // updates, including its first transition to visible.
        for (NSNotificationName name in @[NSWindowDidUpdateNotification,
                NSWindowDidBecomeMainNotification, NSWindowDidChangeOcclusionStateNotification]) {
            id token = [center addObserverForName:name object:nil queue:nil usingBlock:^(NSNotification *note) {
                if (!NSThread.isMainThread || installed) return;
                NSWindow *window = note.object;
                if (![window isKindOfClass:NSPanel.class])
                    guardDestination(window.contentView);
            }];
            [dropObservers addObject:token];
        }
    }
}
