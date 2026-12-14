// Linked only into the disposable embedded smoke binary by embedded.py.
// Drive Wry's actual NSDraggingDestination with a unique pasteboard, never
// Finder, the system clipboard, synthetic keyboard input or an external app.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

@interface TestDrag : NSObject
@property(nonatomic, strong) NSPasteboard *draggingPasteboard;
@end
@implementation TestDrag
- (NSPoint)draggingLocation { return NSMakePoint(100, 100); }
@end

static WKWebView *webView(NSView *parent) {
    if ([parent isKindOfClass:WKWebView.class]) return (WKWebView *)parent;
    for (NSView *child in parent.subviews) {
        WKWebView *web = webView(child);
        if (web) return web;
    }
    return nil;
}

static void exercise(void) {
    NSString *root = NSProcessInfo.processInfo.environment[@"HOME"];
    NSString *path = [root stringByAppendingPathComponent:@"step"];
    NSString *step = [NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:NULL];
    if (step) {
        for (NSWindow *window in NSApp.windows) {
            if ([step isEqual:@"panel"]) {
                if (![window isKindOfClass:NSOpenPanel.class] || !window.visible) continue;
                [NSFileManager.defaultManager removeItemAtPath:path error:NULL];
                [(NSOpenPanel *)window cancel:nil];
                break;
            }
            WKWebView *web = webView(window.contentView);
            if (!web) continue;
            [NSFileManager.defaultManager removeItemAtPath:path error:NULL];
            NSURL *base = [NSURL fileURLWithPath:NSProcessInfo.processInfo.environment[@"FIXTURE_ROOT"]];
            NSURL *dir = [base URLByAppendingPathComponent:@"Selected"];
            NSURL *file = [base URLByAppendingPathComponent:@"plain"];
            NSArray *urls = [step isEqual:@"multiple"] ? @[dir,file] :
                ([step isEqual:@"file"] ? @[file] : @[dir]);
            TestDrag *drag = [TestDrag new];
            drag.draggingPasteboard = NSPasteboard.pasteboardWithUniqueName;
            if (![drag.draggingPasteboard writeObjects:urls]) abort();
            id<NSDraggingDestination> destination = (id)web;
            if ([destination draggingEntered:(id)drag] != NSDragOperationCopy) abort();
            [destination draggingUpdated:(id)drag];
            if ([step isEqual:@"leave"]) [destination draggingExited:(id)drag];
            else if (![destination performDragOperation:(id)drag]) abort();
            [drag.draggingPasteboard releaseGlobally];
            [@"ok" writeToFile:[root stringByAppendingPathComponent:@"served"]
                     atomically:YES encoding:NSUTF8StringEncoding error:NULL];
            break;
        }
    }
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 50000000), dispatch_get_main_queue(), ^{exercise();});
}

__attribute__((constructor)) static void nativeFixture(void) {
    dispatch_async(dispatch_get_main_queue(), ^{exercise();});
}
