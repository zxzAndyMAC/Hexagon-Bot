#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import "permission_wait.h"
#import <ApplicationServices/ApplicationServices.h>
#import <UserNotifications/UserNotifications.h>
#import <ServiceManagement/ServiceManagement.h>

enum { Unknown, Granted, Denied, Undecided, Restart };
enum { Accessibility, Screen, Microphone, Notifications, Automation, Camera };
@interface HexagonPermissions : NSObject
@end

static BOOL hasUsage(id value) {
    return [value isKindOfClass:NSString.class] &&
        [value stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].length > 0;
}
static NSString *usageKey(int kind) {
    switch (kind) {
        case Screen: return @"NSScreenCaptureUsageDescription";
        case Automation: return @"NSAppleEventsUsageDescription";
        case Microphone: return @"NSMicrophoneUsageDescription";
        case Camera: return @"NSCameraUsageDescription";
        default: return nil;
    }
}
static BOOL canDispatch(NSBundle *bundle, NSString *key) {
    return [bundle.bundleIdentifier isEqual:@"dev.hexagon.app"] &&
        [bundle.bundleURL.pathExtension isEqual:@"app"] &&
        (!key || hasUsage([bundle objectForInfoDictionaryKey:key]));
}

static BOOL packaged(NSString *key) {
    return canDispatch(NSBundle.mainBundle, key);
}

static int capture(NSBundle *bundle, AVMediaType type, BOOL ask, int64_t nanos) {
    static atomic_bool capturing[2];
    if (!canDispatch(bundle, type == AVMediaTypeAudio ? @"NSMicrophoneUsageDescription" : @"NSCameraUsageDescription")) return Unknown;
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:type];
    if (ask && status == AVAuthorizationStatusNotDetermined) {
        int result = waitForPermission(&capturing[type == AVMediaTypeAudio], nanos, ^BOOL(PermissionReply done) {
            [AVCaptureDevice requestAccessForMediaType:type completionHandler:^(BOOL granted){
                done((int)granted);
            }];
            return YES;
        });
        if (result < 0) return Unknown;
        status = [AVCaptureDevice authorizationStatusForMediaType:type];
    }
    switch (status) {
        case AVAuthorizationStatusAuthorized: return Granted;
        case AVAuthorizationStatusDenied:
        case AVAuthorizationStatusRestricted: return Denied;
        case AVAuthorizationStatusNotDetermined: return Undecided;
        default: return Unknown;
    }
}

static int notificationStatus(UNUserNotificationCenter *center, int64_t nanos) {
    static atomic_bool reading;
    return waitForPermission(&reading, nanos, ^BOOL(PermissionReply done) {
        if (!center) return NO;
        [center getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
            if (!settings) { done(Unknown); return; }
            switch (settings.authorizationStatus) {
                case UNAuthorizationStatusAuthorized:
                case UNAuthorizationStatusProvisional: done(Granted); break;
                case UNAuthorizationStatusDenied: done(Denied); break;
                case UNAuthorizationStatusNotDetermined: done(Undecided); break;
                default: done(Unknown); break;
            }
        }];
        return YES;
    });
}

@implementation HexagonPermissions
+ (int)login:(int)enable {
    @autoreleasepool {
        if (!packaged(nil)) return 0;
        if (@available(macOS 13.0,*)) {
            SMAppService *app = SMAppService.mainAppService;
            SMAppServiceStatus wanted = enable ? SMAppServiceStatusEnabled : SMAppServiceStatusNotRegistered;
            if (app.status == wanted) return 1;
            NSError *error = nil;
            BOOL changed = enable ? [app registerAndReturnError:&error] : [app unregisterAndReturnError:&error];
            return changed && !error && app.status == wanted;
        }
        return 0;
    }
}
+ (int)status:(int)kind ask:(int)ask {
    @autoreleasepool {
        if (NSThread.isMainThread) return Unknown;
        NSString *usage = usageKey(kind);
        if (ask && usage && !packaged(usage)) return Unknown;
        switch (kind) {
            case Accessibility:
                return AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)@{
                    (__bridge NSString *)kAXTrustedCheckOptionPrompt:@(ask != 0)
                }) ? Granted : Unknown;
            case Screen:
                if (@available(macOS 10.15,*)) {
                    if (CGPreflightScreenCaptureAccess()) return Granted;
                    if (ask && packaged(@"NSScreenCaptureUsageDescription") && CGRequestScreenCaptureAccess())
                        return CGPreflightScreenCaptureAccess() ? Granted : Restart;
                }
                return Unknown;
            case Microphone: return capture(NSBundle.mainBundle, AVMediaTypeAudio,ask,60*NSEC_PER_SEC);
            case Camera: return capture(NSBundle.mainBundle, AVMediaTypeVideo,ask,60*NSEC_PER_SEC);
            case Notifications:
                if (!packaged(nil)) return Unknown;
                return notificationStatus(UNUserNotificationCenter.currentNotificationCenter, NSEC_PER_SEC);
            case Automation: {
                if (!packaged(@"NSAppleEventsUsageDescription")) return Unknown;
                NSAppleEventDescriptor *finder = [NSAppleEventDescriptor descriptorWithBundleIdentifier:@"com.apple.finder"];
                if (!finder) return Unknown;
                OSStatus status = AEDeterminePermissionToAutomateTarget(finder.aeDesc,typeWildCard,typeWildCard,ask != 0);
                if (status == noErr) return Granted;
                if (status == errAEEventWouldRequireUserConsent) return Undecided;
                if (status == errAEEventNotPermitted) return Denied;
                return Unknown;
            }
            default: return Unknown;
        }
    }
}

+ (int)settings:(int)kind {
    if (!NSThread.isMainThread || kind < 0 || kind > Camera) return 0;
    NSArray *pages = @[@"Privacy_Accessibility",@"Privacy_ScreenCapture",@"Privacy_Microphone",
        @"",@"Privacy_Automation",@"Privacy_Camera"];
    NSString *page = kind == Notifications ? @"com.apple.preference.notifications" :
        [@"com.apple.preference.security?" stringByAppendingString:pages[kind]];
    NSURL *url = [NSURL URLWithString:[@"x-apple.systempreferences:" stringByAppendingString:page]];
    return [NSWorkspace.sharedWorkspace openURL:url];
}
@end
