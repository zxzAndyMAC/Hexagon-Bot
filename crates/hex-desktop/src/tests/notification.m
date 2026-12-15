// Compile standalone. No NSApplication instance, notification permission or real windows.
#import <AppKit/AppKit.h>
#import <UserNotifications/UserNotifications.h>
#include <assert.h>

@interface TestWindow : NSObject
@property(copy) dispatch_block_t onFocus;
@property NSUInteger shown;
@property NSUInteger restored;
@end
@implementation TestWindow
- (void)deminiaturize:(id)sender { self.restored++; }
- (void)makeKeyAndOrderFront:(id)sender { self.shown++; if (self.onFocus) self.onFocus(); }
@end

@interface TestApp : NSObject
@property(copy) NSArray *windows;
@property NSUInteger activations;
@property(getter=isActive) BOOL active;
@property(strong) NSWindow *keyWindow;
@property(strong) NSWindow *mainWindow;
@end
@implementation TestApp
- (void)activate { self.activations++; }
- (void)activateIgnoringOtherApps:(BOOL)value { self.activations++; }
@end
static TestApp *fixture;
#undef NSApp
#define NSApp ((NSApplication *)(id)fixture)
#include <stdatomic.h>
static atomic_uint retainedResponses;
static NSMutableArray *wakes;
static void holdWake(dispatch_queue_t queue, dispatch_block_t job) {
    assert(queue == dispatch_get_main_queue());
    @synchronized (wakes) { [wakes addObject:[job copy]]; }
}
#define dispatch_async(queue, ...) holdWake(queue, __VA_ARGS__)
#import "../native.m"
#undef dispatch_async

@interface AuthCenter : NSObject
@property(copy) void (^reply)(BOOL,NSError *);
@property NSUInteger requests;
@property BOOL synchronous;
@end
@implementation AuthCenter
- (void)requestAuthorizationWithOptions:(UNAuthorizationOptions)options completionHandler:(void (^)(BOOL,NSError *))done {
    self.requests++;
    self.reply = done;
    if (self.synchronous) done(YES,nil);
}
@end

static void delayedAuthorization(void) {
    AuthCenter *center = [AuthCenter new];
    assert(requestNotifications(nil,0)<0);
    for (int i=0;i<1000;i++) assert(requestNotifications((id)center,0)<0);
    assert(center.requests==1);
    void (^late)(BOOL,NSError *) = center.reply;
    late(YES,nil);
    assert(requestNotifications((id)center,0)<0 && center.requests==2);
    late(YES,nil);
    assert(requestNotifications((id)center,0)<0 && center.requests==2);
    center.reply(NO,[NSError errorWithDomain:@"fixture" code:1 userInfo:nil]);
    center.synchronous = YES;
    assert(requestNotifications((id)center,0)==1 && center.requests==3);
}

@interface FakeCenter : NSObject
@property NSUInteger submissions;
@property(copy) void (^done)(NSError *);
@property(strong) UNNotificationRequest *request;
@end
@implementation FakeCenter
- (void)addNotificationRequest:(UNNotificationRequest *)request withCompletionHandler:(void (^)(NSError *))handler {
    assert(NSThread.isMainThread);
    self.submissions++;
    self.request = request;
    self.done = handler;
}
@end

static void delivery(void) {
    FakeCenter *center = [FakeCenter new];
    NSDictionary *turn = @{@"target_kind":@"session",@"target_id":NSUUID.UUID.UUIDString.lowercaseString};
    NSDictionary *item = @{@"target_kind":@"needs_you",@"target_id":NSUUID.UUID.UUIDString.lowercaseString};
    submitNotification((id)center,@"done",turn,YES,NO);
    assert(!center.submissions);
    fixture.active = NO;
    submitNotification((id)center,@"done",turn,YES,NO);
    assert(center.submissions == 1 && !center.request.content.sound);
    void (^resume)(NSError *) = center.done;
    assert([center.request.content.userInfo isEqual:turn]);
    for (int i=0;i<2000;i++) submitNotification((id)center,@"done",turn,NO,NO);
    assert(center.submissions == 1);
    submitNotification((id)center,@"needs",item,NO,YES);
    assert(center.submissions == 2 && center.request.content.sound);
    assert([center.request.content.userInfo isEqual:item]);
    center.done(nil);
    resume([NSError errorWithDomain:@"fixture" code:1 userInfo:nil]);
    fixture.active = YES;
    submitNotification((id)center,@"done",turn,NO,NO);
    assert(center.submissions == 3);
    center.done(nil);
}

// The synthetic object implements just the response -> notification -> request
// -> content accessors. No system notification center or actual notification.
@interface Response : NSObject
@property(copy) NSString *actionIdentifier;
@property(copy) NSString *identifier;
@property(strong) NSDictionary *userInfo;
@end
@implementation Response
- (id)notification {return self;}
- (id)request {return self;}
- (id)content {return self;}
@end

static void click(NSString *action, NSString *key, NSDictionary *info) {
    __weak Response *released;
    __weak NSDictionary *payload;
    __block NSUInteger completions = 0;
    @autoreleasepool {
        Response *response = [Response new];
        released = response;
        response.actionIdentifier = action;
        response.identifier = key;
        response.userInfo = [info mutableCopy];
        payload = response.userInfo;
        [delegate userNotificationCenter:(id)fixture didReceiveNotificationResponse:(id)response
                  withCompletionHandler:^{ assert(++completions == 1); }];
        assert(completions == 1);
    }
    if (released || payload) atomic_fetch_add(&retainedResponses, 1);
}

static NSDictionary *destination(unsigned value) {
    NSString *uid = [NSString stringWithFormat:@"01960c1a-7b2e-7a11-8f30-%012x",value];
    return @{@"target_kind":value % 2 ? @"session" : @"needs_you",@"target_id":uid};
}
static void drain(void) {
    assert(wakes.count == 1 && NSThread.isMainThread);
    dispatch_block_t job = wakes.firstObject;
    [wakes removeAllObjects];
    job();
}
static void consume(NSDictionary *expected) {
    assert([HexagonNative hasClick]);
    Buffer buf={0};
    [HexagonNative takeClick:&buf];
    NSData *data = [string(&buf) dataUsingEncoding:NSUTF8StringEncoding];
    assert([[NSJSONSerialization JSONObjectWithData:data options:0 error:NULL] isEqual:expected]);
    assert(![HexagonNative hasClick]);
}

int main(void) {
    @autoreleasepool {
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
            @autoreleasepool { delayedAuthorization(); }
            dispatch_semaphore_signal(done);
        });
        assert(!dispatch_semaphore_wait(done,dispatch_time(DISPATCH_TIME_NOW,5*NSEC_PER_SEC)));
        fixture = [TestApp new];
        delegate = [HexagonNative new];
        wakes = [NSMutableArray array];
        TestWindow *other = [TestWindow new], *target = [TestWindow new];
        fixture.windows = @[other, target];
        uintptr_t identity = (uintptr_t)(__bridge void *)target;
        NSString *key = [notificationPrefix stringByAppendingString:NSUUID.UUID.UUIDString];
        NSString *action = UNNotificationDefaultActionIdentifier;
        NSDictionary *invalid = @{@"target_kind":@"url",@"target_id":@"https://example.invalid"};
        dispatch_apply(4, dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^(size_t lane) {
            for (unsigned i=0; i<500; ++i) {
                @autoreleasepool {
                    click(action,key,destination(500*(unsigned)lane+i));
                    click(action,key,invalid);
                }
            }
        });
        click(action,key,destination(2000));
        // Both results are observable before the main queue resumes.
        if (wakes.count != 1 || atomic_load(&retainedResponses)) {
            return wakes.count == 4001 && atomic_load(&retainedResponses) == 4001 ? 42 : 43;
        }
        click(UNNotificationDismissActionIdentifier,key,destination(1));
        click(action,@"dev.hexagon.other",destination(2));
        click(action,NSUUID.UUID.UUIDString,destination(3));
        click(action,key,@{@"target_kind":@"session",@"target_id":NSUUID.UUID.UUIDString.lowercaseString});
        click(action,key,@{@"target_kind":@"needs_you",@"target_id":@"bad"});
        click(action,key,@{@"target_kind":@"session",@"target_id":destination(4)[@"target_id"],@"extra":@"x"});
        click(action,key,@{@"target_kind":@"session",@"target_id":[@"x" stringByPaddingToLength:32768 withString:@"x" startingAtIndex:0]});
        click(action,key,@{@"target_kind":@"session",@"target_id":@1});
        click(action,key,@{@"target_kind":@"session",@"target_id":@"01960c1a-7b2e-7a11-0f30-000000000001"});
        assert(wakes.count == 1 && !fixture.activations);
        drain();
        [HexagonNative bindMain:1];
        assert(pendingClick && !fixture.activations && ![HexagonNative hasClick]);
        [HexagonNative bindMain:identity];
        assert(!pendingClick && target.shown == 1 && target.restored == 1);
        consume(destination(2000));
        [HexagonNative bindMain:identity];
        assert(target.shown == 1);
        fixture.keyWindow = fixture.mainWindow = (NSWindow *)(id)target;
        assert(![HexagonNative focus]);
        fixture.active = YES;
        assert([HexagonNative focus]);
        delivery();
        fixture.keyWindow = (NSWindow *)(id)other;
        assert(![HexagonNative focus]);
        fixture.active = NO;
        click(action,key,invalid);
        click(UNNotificationDismissActionIdentifier,key,nil);
        assert(!wakes.count);
        // The pre-deep-link notification has no userInfo and can only focus.
        click(action,key,@{});
        drain();
        assert(target.shown == 2 && ![HexagonNative hasClick]);
        [HexagonNative bindMain:0];
        click(action,key,nil);
        drain();
        assert(pendingClick && target.shown == 2);
        [HexagonNative bindMain:identity];
        assert(target.shown == 3 && target.restored == 3 && fixture.activations == 3);
        reviewWindow = (id)other;
        click(action,key,destination(5));
        drain();
        assert(![HexagonNative hasClick] && target.shown == 3);
        reviewWindow = nil;
        focusIfReady();
        assert(target.shown == 4);
        consume(destination(5));
        // Re-enter from AppKit after the wake has been taken.
        target.onFocus = ^{ click(action,key,destination(7)); };
        click(action,key,destination(6));
        drain();
        target.onFocus = nil;
        reviewWindow = (id)other;
        assert(![HexagonNative hasClick]);
        reviewWindow = nil;
        assert(![HexagonNative hasClick]); // Newer accepted target already awaits its wake.
        drain();
        consume(destination(7));
        assert(!wakes.count && !atomic_load(&retainedResponses) && target.shown == 6);
        assert(!other.shown && !other.restored);
        click(action,key,destination(8));
        drain();
        click(action,key,destination(9));
        [HexagonNative retireTargets];
        assert(![HexagonNative hasClick]);
        drain();
        assert(![HexagonNative hasClick]);
        click(action,key,destination(10));
        [HexagonNative retireTargets];
        click(action,key,destination(11));
        assert(wakes.count == 1);
        drain();
        consume(destination(11));
    }
    return 0;
}
