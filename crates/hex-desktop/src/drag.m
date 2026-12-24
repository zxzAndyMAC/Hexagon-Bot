// AppKit supplies the complete NSPasteboard here. Wry reduces it to file
// paths, so counting paths at the Rust WindowEvent boundary alone is lossy.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <objc/runtime.h>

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
// Main owns this slot until claim. Only the final lease may release a claimed slot.
static NSPasteboard *source;
static NSInteger revision;
static NSPoint point;
static uint64_t dropFocus;
static _Atomic(bool) claimed, invalidated;
typedef unsigned char PasteImage[20 * 1024 * 1024];
static uint64_t epoch;
@interface HexagonPicker : NSObject
@end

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
+ (int)waiting { return NSThread.isMainThread && !claimed && source; }
+ (void)discard { if ([self waiting]) source = nil; }
+ (void)clear {
    if (!NSThread.isMainThread) return;
    pending = nil;
    invalidated = true;
    [self discard];
}
+ (int)pick:(int)avatar {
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
static void guardDestination(NSView *view) {
    if (![view isKindOfClass:WKWebView.class]) {
        for (NSView *child in view.subviews) guardDestination(child);
        return;
    }
    Class cls = object_getClass(view);
    static Class installed;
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
    IMP hover = imp_implementationWithBlock(^NSDragOperation(id destination, id<NSDraggingInfo> sender) {
        return NSDragOperationCopy;
    });
    for (NSString *name in @[@"draggingEntered:", @"draggingUpdated:"]) {
        SEL sel = NSSelectorFromString(name);
        Method m = class_getInstanceMethod(cls, sel);
        if (!m) { [view unregisterDraggedTypes]; return; }
        class_replaceMethod(cls, sel, hover, method_getTypeEncoding(m));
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
}

__attribute__((constructor)) static void installDropGuard(void) {
    @autoreleasepool {
        NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
        // The main window starts hidden. Install synchronously on window
        // updates, including its first transition to visible.
        for (NSNotificationName name in @[NSWindowDidUpdateNotification,
                NSWindowDidBecomeMainNotification, NSWindowDidChangeOcclusionStateNotification]) {
            [center addObserverForName:name object:nil queue:nil usingBlock:^(NSNotification *note) {
                NSWindow *window = note.object;
                if (NSThread.isMainThread && ![window isKindOfClass:NSPanel.class])
                    guardDestination(window.contentView);
            }];
        }
    }
}
