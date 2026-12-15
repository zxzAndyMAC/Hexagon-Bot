// Standalone synthetic drag, no real pasteboard, WebView, or system prompts.
#import "../drag.m"
#include <assert.h>

@implementation HexagonNative
static _Atomic(uint64_t) testEpoch = 1;
+ (uint64_t)focus {return testEpoch;}
+ (uint64_t)epoch {return testEpoch;}
+ (NSInteger)choose:(NSOpenPanel *)panel {abort();}
@end
@interface Item : NSObject
@property(copy) NSString *url;
@property(copy) NSString *other;
@property NSUInteger reads;
@property BOOL delay, stall;
@property(copy) void (^interrupt)(void);
@end
@implementation Item
- (NSArray *)types { return self.other ? @[NSPasteboardTypeURL] : @[]; }
- (NSString *)stringForType:(NSString *)type {
    assert(!NSThread.isMainThread);
    self.reads++;
    if (self.delay) [NSThread sleepForTimeInterval:0.001];
    if (self.stall) [NSThread sleepForTimeInterval:3.05];
    if (self.interrupt) {
        dispatch_sync(dispatch_get_main_queue(), self.interrupt);
        self.interrupt = nil;
    }
    return [type isEqual:NSPasteboardTypeFileURL] ? self.url : self.other;
}
@end
@interface Board : NSObject
@property NSInteger changeCount;
@property(copy) NSString *name;
@property(copy) NSArray *pasteboardItems;
@property NSUInteger size, copies;
@property BOOL delay, changed, blur, callback;
@property(copy) NSString *type;
@end
@implementation Board
- (NSString *)availableTypeFromArray:(NSArray *)types {
    return [types containsObject:self.type] ? self.type : nil;
}
- (NSData *)dataForType:(NSString *)type {
    assert(!NSThread.isMainThread);
    if (self.delay) {
        dispatch_semaphore_t resume = dispatch_semaphore_create(0);
        dispatch_async(dispatch_get_main_queue(), ^{
            assert(NSThread.isMainThread);
            self.callback = YES;
            dispatch_semaphore_signal(resume);
        });
        assert(!dispatch_semaphore_wait(resume,dispatch_time(DISPATCH_TIME_NOW,2*NSEC_PER_SEC)));
    }
    if (self.changed) self.changeCount++;
    if (self.blur) ++testEpoch;
    return (id)self;
}
- (NSUInteger)length {return self.size;}
- (void)getBytes:(void *)data length:(NSUInteger)n {
    assert(!NSThread.isMainThread && n <= sizeof(PasteImage));
    self.copies++;
    memset(data, 0x42, n);
}
@end

static void pasteFixture(void) {
    Board *board = [Board new];
    PasteImage *out = calloc(1, sizeof(PasteImage));
    assert(out && readImage((id)board,1,out) < 0);
    __block _Atomic(bool) finished = false;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
        @autoreleasepool {
            board.type = NSPasteboardTypePNG;
            board.delay = YES;
            board.size = sizeof(PasteImage);
            assert(readImage((id)board,1,out) == sizeof(PasteImage));
            assert(board.callback && board.copies == 1 && (*out)[sizeof(PasteImage)-1] == 0x42);
            board.delay = NO;
            board.size++;
            assert(readImage((id)board,1,out) < 0 && board.copies == 1);
            board.size = 0;
            assert(readImage((id)board,1,out) < 0);
            board.size = 8;
            board.type = @"public.tiff";
            assert(readImage((id)board,1,out) < 0);
            for (NSString *type in @[@"public.jpeg",@"org.webmproject.webp",@"com.compuserve.gif"]) {
                board.type = type;
                assert(readImage((id)board,1,out) == 8);
            }
            board.changed = YES;
            assert(readImage((id)board,1,out) < 0);
            board.changed = NO;
            board.blur = YES;
            assert(readImage((id)board,1,out) < 0 && board.copies == 4);
        }
        finished = true;
    });
    while (!finished) CFRunLoopRunInMode(kCFRunLoopDefaultMode,0.01,true);
    free(out);
}

@interface Drag : NSObject
@property(strong) Board *board;
@end
@implementation Drag
- (NSWindow *)window { return (id)self; }
- (NSPoint)convertPoint:(NSPoint)p fromView:(id)view { return p; }
- (NSRect)bounds { return NSMakeRect(0,0,500,500); }
- (BOOL)isFlipped { return YES; }
- (CGFloat)pageZoom { return 2; }
- (NSPoint)draggingLocation { assert(NSThread.isMainThread); return NSMakePoint(40,80); }
- (NSPasteboard *)draggingPasteboard { assert(NSThread.isMainThread); return (id)self.board; }
@end

static int supply(Board *board, BOOL stale) {
    Drag *drag = [Drag new];
    drag.board = board;
    assert(performDrop((id)drag,(id)drag,drag.window));
    PointPair p;
    assert([HexagonPicker waiting] && [HexagonPicker claim:&p] && p[0]==20 && p[1]==40);
    assert(![HexagonPicker waiting]);
    for (int i=0;i<1000;i++) assert(performDrop((id)drag,(id)drag,drag.window));
    if (stale) board.changeCount++;
    __block int count = 0;
    __block _Atomic(bool) finished = false;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
        DropPaths *out = calloc(1,sizeof(DropPaths));
        assert(out);
        count = [HexagonPicker readDrop:out];
        if (count) assert(!strcmp((char *)(*out)[0], "/mock/folder"));
        free(out);
        finished = true;
    });
    while (!finished) CFRunLoopRunInMode(kCFRunLoopDefaultMode,0.01,true);
    assert(claimed && ![HexagonPicker waiting]);
    [HexagonPicker finishDrop];
    assert(!claimed && !source);
    return count;
}

int main(void) {
    @autoreleasepool {
        pasteFixture();
        Board *board = [Board new];
        Item *a = [Item new], *b = [Item new];
        a.url = @"file:///mock/folder";
        b.url = @"file:///mock/item";
        board.pasteboardItems = @[a,b];
        board.name = NSPasteboardNameGeneral;
        assert(!captureDrop((id)board,NSZeroPoint,testEpoch));
        board.name = NSPasteboardNameDrag;
        assert(supply(board,NO)==2);
        for (NSString *url in @[@"file://example.org/s", @"https://example.org", @"http://test",
             @"file:relative", @"file:///s?x", @"file:///a%00b", @"file://user@localhost/a"]) {
            b.url = url;
            assert(!supply(board,NO));
        }
        b.url = @"file:///mock/item";
        b.other = @"https://example.org";
        assert(!supply(board,NO));
        board.pasteboardItems = @[];
        assert(!supply(board,NO));
        NSMutableArray *list = [NSMutableArray array];
        for (int i=0;i<128;i++) [list addObject:a];
        board.pasteboardItems = list;
        a.reads = 0;
        assert(!supply(board,YES) && !a.reads);
        __block BOOL responsive = NO;
        a.interrupt = ^{assert(NSThread.isMainThread && claimed); responsive = YES;};
        a.delay = YES;
        assert(supply(board,NO)==128 && responsive && a.reads==256);
        a.delay = NO;
        [list addObject:a];
        board.pasteboardItems = list;
        a.reads = 0;
        assert(!supply(board,NO) && !a.reads);
        board.pasteboardItems = @[a];
        __weak Board *weak = board;
        a.interrupt = ^{weak.changeCount++;};
        assert(!supply(board,NO) && a.reads==1);
        a.interrupt = ^{testEpoch++;};
        assert(!supply(board,NO) && a.reads==2);
        a.interrupt = ^{[HexagonPicker clear];};
        assert(!supply(board,NO) && a.reads==3);
        a.stall = YES;
        assert(!supply(board,NO) && a.reads==4);
        a.stall = NO;
        assert(supply(board,NO)==1 && a.reads==6);
    }
}
