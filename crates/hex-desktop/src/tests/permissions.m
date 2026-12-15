// Synthetic providers and package metadata. No real TCC or NSApplication action.
#import <AVFoundation/AVFoundation.h>
#import <UserNotifications/UserNotifications.h>
static unsigned submits[2];
static void (^replies[2])(BOOL);
@interface TestDevice : NSObject
@end
@implementation TestDevice
+ (AVAuthorizationStatus)authorizationStatusForMediaType:(AVMediaType)type {
    return AVAuthorizationStatusNotDetermined;
}
+ (void)requestAccessForMediaType:(AVMediaType)type completionHandler:(void (^)(BOOL))done {
    unsigned i = type == AVMediaTypeAudio;
    submits[i]++;
    replies[i] = [done copy];
}
@end
#define AVCaptureDevice TestDevice
#import "../permissions.m"
#undef AVCaptureDevice
#import "../files.m"
#include <assert.h>
@interface MockBundle : NSObject
@property(strong) NSDictionary *info;
@end
@implementation MockBundle
- (NSString *)bundleIdentifier { return @"dev.hexagon.app"; }
- (NSURL *)bundleURL { return [NSURL fileURLWithPath:@"/fixture.app"]; }
- (id)objectForInfoDictionaryKey:(NSString *)key { return self.info[key]; }
@end
@interface StatusCenter : NSObject
@property NSUInteger requests;
@property(copy) void (^complete)(UNNotificationSettings *);
@end
@implementation StatusCenter
- (void)getNotificationSettingsWithCompletionHandler:(void (^)(UNNotificationSettings *))done {
    self.requests++;
    self.complete = done;
}
@end

static void delayedPermissions(NSDictionary *info) {
    MockBundle *app = [MockBundle new];
    app.info = info;
    StatusCenter *center = [StatusCenter new];
    assert(notificationStatus(nil,0)<0);
    assert(capture((id)app,AVMediaTypeAudio,NO,0)==Undecided && !submits[1]);
    for (int i=0;i<1000;i++) {
        assert(notificationStatus((id)center,0)<0);
        assert(capture((id)app,AVMediaTypeAudio,YES,0)==Unknown);
        assert(capture((id)app,AVMediaTypeVideo,YES,0)==Unknown);
    }
    assert(submits[0]==1 && submits[1]==1 && center.requests==1);
    void (^old)(BOOL) = replies[0];
    old(YES);
    assert(capture((id)app,AVMediaTypeVideo,YES,0)==Unknown);
    old(NO);
    assert(capture((id)app,AVMediaTypeVideo,YES,0)==Unknown);
    assert(submits[0]==2 && submits[1]==1);
    replies[0](NO);
    replies[1](NO);
    assert(capture((id)app,AVMediaTypeAudio,YES,0)==Unknown && submits[1]==2);
    replies[1](YES);
    center.complete(nil);
    assert(notificationStatus((id)center,0)<0 && center.requests==2);
    center.complete(nil);
}
@interface TestWorkspace : NSObject
@property NSUInteger opens;
@property(copy) void (^done)(NSRunningApplication *, NSError *);
@end
@implementation TestWorkspace
- (void)openURLs:(NSArray *)urls withApplicationAtURL:(NSURL *)app
    configuration:(NSWorkspaceOpenConfiguration *)config
    completionHandler:(void (^)(NSRunningApplication *, NSError *))done {
    self.opens++;
    self.done=done;
}
@end

static void delayedEditor(void) API_AVAILABLE(macos(10.15)) {
    TestWorkspace *workspace = [TestWorkspace new];
    NSURL *url = [NSURL fileURLWithPath:@"/fixture"];
    assert(!openEditor(nil,url,url));
    assert(openEditor((id)workspace,url,url));
    for (int i=0;i<1000;i++) assert(!openEditor((id)workspace,url,url));
    assert(workspace.opens==1);
    workspace.done(nil,[NSError errorWithDomain:@"fixture" code:1 userInfo:nil]);
    assert(openEditor((id)workspace,url,url) && workspace.opens==2);
    workspace.done(nil,nil);
}

int main(void) {
    @autoreleasepool {
        NSDictionary *info = [NSDictionary dictionaryWithContentsOfFile:@"../Info.plist"];
        for (NSNumber *kind in @[@(Camera),@(Microphone),@(Automation),@(Screen)]) {
            NSString *key = usageKey(kind.intValue);
            assert(key);
            assert(hasUsage(info[key]));
            assert(!hasUsage(nil) && !hasUsage(@"") && !hasUsage(@" \n\t") && !hasUsage(@1));
            assert(!packaged(key));
            MockBundle *app = [MockBundle new];
            app.info = info;
            assert(canDispatch((id)app,key));
            NSMutableDictionary *bad = info.mutableCopy;
            [bad removeObjectForKey:key];
            app.info = bad;
            int requests = 0;
            if (canDispatch((id)app,key)) requests++;
            bad[key] = @"  \n";
            if (canDispatch((id)app,key)) requests++;
            assert(requests == 0);
        }
        assert(info.count == 4);
        if (@available(macOS 10.15,*)) delayedEditor();
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
            @autoreleasepool { delayedPermissions(info); }
            dispatch_semaphore_signal(done);
        });
        assert(!dispatch_semaphore_wait(done,dispatch_time(DISPATCH_TIME_NOW,5*NSEC_PER_SEC)));
    }
}
