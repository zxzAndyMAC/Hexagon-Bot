// AppKit supplies the complete NSPasteboard here. Wry reduces it to file
// paths, so counting paths at the Rust WindowEvent boundary alone is lossy.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

// Rust requires conformance before accepting any WindowEvent. Only add it
// after checking the installed implementation on the sole Wry destination.
@protocol HexagonDirectoryDestination
@end

typedef BOOL (*PerformDrop)(id, SEL, id<NSDraggingInfo>);

static BOOL singleDirectory(id<NSDraggingInfo> sender) {
    NSPasteboard *board = sender.draggingPasteboard;
    NSInteger revision = board.changeCount;
    NSArray<NSPasteboardItem *> *items = board.pasteboardItems;
    if (items.count != 1) return NO;
    NSPasteboardItem *item = items.firstObject;
    NSString *text = [item stringForType:NSPasteboardTypeFileURL];
    if (!text.length) return NO;
    NSURL *url = [NSURL URLWithString:text];
    if (!url.isFileURL || !url.path.isAbsolutePath ||
        (url.host.length && ![url.host isEqualToString:@"localhost"])) return NO;
    // A second, different URL representation is ambiguous as well.
    NSString *other = [item stringForType:NSPasteboardTypeURL];
    if (other && ![other isEqualToString:text]) return NO;
    NSNumber *directory = nil;
    return [url getResourceValue:&directory forKey:NSURLIsDirectoryKey error:NULL] &&
        directory.boolValue && board.changeCount == revision;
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
    IMP guarded = imp_implementationWithBlock(^BOOL(id destination, id<NSDraggingInfo> sender) {
        if (!singleDirectory(sender)) return YES;
        return ((PerformDrop)original)(destination, drop, sender);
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
