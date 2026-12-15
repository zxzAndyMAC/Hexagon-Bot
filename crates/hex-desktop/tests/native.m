// Linked only into the disposable embedded smoke binary by embedded.py.
// Drive Wry's actual NSDraggingDestination with a unique pasteboard, never
// Finder, the system clipboard, synthetic keyboard input or an external app.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>

// Keep the synthetic interaction valid until the asynchronous reader lets go.
@interface FixtureBoard : NSObject
@property(strong) NSPasteboard *board;
@end
@implementation FixtureBoard
- (id)forwardingTargetForSelector:(SEL)selector { return self.board; }
- (void)dealloc { [_board releaseGlobally]; }
@end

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

static NSDictionary *gesture(NSData *data) {
    if (!data.length) return nil;
    NSDictionary *message = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
    if (![message isKindOfClass:NSDictionary.class] || message.count != 2) return nil;
    NSString *token = message[@"token"];
    if (![token isKindOfClass:NSString.class] || ![[NSUUID alloc] initWithUUIDString:token])
        return nil;
    if (![@[@"panel", @"leave", @"empty", @"multiple", @"mixed", @"url",
        @"file", @"single", @"again"] containsObject:message[@"step"]]) return nil;
    return message;
}

static NSArray *itemKinds(NSPasteboard *board) {
    NSMutableArray *kinds = [NSMutableArray array];
    for (NSPasteboardItem *item in board.pasteboardItems) {
        NSString *file = [item stringForType:NSPasteboardTypeFileURL];
        NSString *web = [item stringForType:NSPasteboardTypeURL];
        if (file) {
            NSNumber *directory = nil;
            if (![[NSURL URLWithString:file] getResourceValue:&directory
                forKey:NSURLIsDirectoryKey error:NULL]) abort();
            [kinds addObject:directory.boolValue ? @"directory" : @"file"];
        } else if ([web isEqual:@"https://example.invalid/"]) {
            [kinds addObject:@"url"];
        } else abort();
    }
    return kinds;
}

static void exercise(void) {
    NSString *root = NSProcessInfo.processInfo.environment[@"HOME"];
    NSString *path = [root stringByAppendingPathComponent:@"step"];
    NSData *data = [NSData dataWithContentsOfFile:path];
    if (data) {
        NSDictionary *message = gesture(data);
        if (!message) abort();
        NSString *step = message[@"step"];
        NSString *token = message[@"token"];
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
            base = [base URLByAppendingPathComponent:token];
            NSURL *dir = [base URLByAppendingPathComponent:@"Selected"];
            NSURL *file = [base URLByAppendingPathComponent:@"plain"];
            NSURL *webURL = [NSURL URLWithString:@"https://example.invalid/"];
            NSArray *urls;
            if ([step isEqual:@"multiple"]) urls = @[dir,file];
            else if ([step isEqual:@"mixed"]) urls = @[dir,webURL];
            else if ([step isEqual:@"url"]) urls = @[webURL];
            else if ([step isEqual:@"file"]) urls = @[file];
            else if ([step isEqual:@"empty"]) urls = @[];
            else if ([@[@"leave", @"single", @"again"] containsObject:step]) urls = @[dir];
            else abort();
            TestDrag *drag = [TestDrag new];
            FixtureBoard *owner = [FixtureBoard new];
            owner.board = NSPasteboard.pasteboardWithUniqueName;
            drag.draggingPasteboard = (id)owner;
            if (urls.count && ![drag.draggingPasteboard writeObjects:urls]) abort();
            NSArray *kinds = itemKinds(drag.draggingPasteboard);
            if (kinds.count != urls.count) abort();
            id<NSDraggingDestination> destination = (id)web;
            if ([destination draggingEntered:(id)drag] != NSDragOperationCopy) abort();
            [destination draggingUpdated:(id)drag];
            if ([step isEqual:@"leave"]) [destination draggingExited:(id)drag];
            else if (![destination performDragOperation:(id)drag]) abort();
            NSDictionary *report = @{@"step":step, @"token":token,
                @"count":@(kinds.count), @"types":kinds,
                @"action":[step isEqual:@"leave"] ? @"leave" : @"drop"};
            NSData *receipt = [NSJSONSerialization dataWithJSONObject:report options:0 error:NULL];
            if (![receipt writeToFile:[root stringByAppendingPathComponent:@"served"]
                     atomically:YES]) abort();
            break;
        }
    }
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 50000000), dispatch_get_main_queue(), ^{exercise();});
}

__attribute__((constructor)) static void nativeFixture(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        for (NSString *bad in @[@"", @"{", @"{}", @"{\"step\":\"single\"}",
            @"{\"step\":\"unknown\",\"token\":\"187248b2-5f2c-4051-81d1-7aa29af5cc93\"}"]) {
            if (gesture([bad dataUsingEncoding:NSUTF8StringEncoding])) abort();
        }
        exercise();
    });
}
