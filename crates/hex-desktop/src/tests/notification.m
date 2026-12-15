// Compile standalone. No NSApplication instance, notification permission or real windows.
#import <AppKit/AppKit.h>
#import <UserNotifications/UserNotifications.h>
#include <assert.h>

@interface TestWindow : NSObject
@property NSUInteger shown;
@property NSUInteger restored;
@end
@implementation TestWindow
- (void)deminiaturize:(id)sender { self.restored++; }
- (void)makeKeyAndOrderFront:(id)sender { self.shown++; }
@end

@interface TestApp : NSObject
@property(copy) NSArray *windows;
@property NSUInteger activations;
@end
@implementation TestApp
- (void)activate { self.activations++; }
- (void)activateIgnoringOtherApps:(BOOL)value { self.activations++; }
@end
static TestApp *fixture;
#undef NSApp
#define NSApp ((NSApplication *)(id)fixture)
#import "../native.m"

int main(void) {
    @autoreleasepool {
        fixture = [TestApp new];
        TestWindow *other = [TestWindow new], *target = [TestWindow new];
        fixture.windows = @[other, target];
        uintptr_t identity = (uintptr_t)(__bridge void *)target;
        NSString *key = [notificationPrefix stringByAppendingString:NSUUID.UUID.UUIDString];
        notificationClick(UNNotificationDismissActionIdentifier, key);
        notificationClick(UNNotificationDefaultActionIdentifier, @"dev.hexagon.other");
        notificationClick(UNNotificationDefaultActionIdentifier, NSUUID.UUID.UUIDString);
        assert(!pendingClick);
        notificationClick(UNNotificationDefaultActionIdentifier, key);
        [HexagonNative bindMain:1];
        assert(pendingClick && !fixture.activations);
        [HexagonNative bindMain:identity];
        assert(!pendingClick && target.shown == 1 && target.restored == 1);
        [HexagonNative bindMain:identity];
        assert(target.shown == 1);
        notificationClick(UNNotificationDefaultActionIdentifier, key);
        assert(target.shown == 2);
        [HexagonNative bindMain:0];
        notificationClick(UNNotificationDefaultActionIdentifier, key);
        assert(pendingClick && target.shown == 2);
        [HexagonNative bindMain:identity];
        assert(target.shown == 3 && target.restored == 3 && fixture.activations == 3);
        assert(!other.shown && !other.restored);
    }
    return 0;
}
