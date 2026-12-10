// C02 / ADR 0101. The private debug host exposes only nonprompting ABI
// inspection. Never deserialize a desktop action or a grant on this channel.
#import <AppKit/AppKit.h>
#import <CoreFoundation/CoreFoundation.h>
#import <dlfcn.h>
#import <signal.h>
#import <unistd.h>

extern uint32_t hexagon_computer_permissions_v1(void);
extern uint32_t hexagon_computer_capture_preparation_v1(uint32_t start);
extern uint64_t hexagon_computer_start_v1(const char *json);
extern char *hexagon_computer_poll_v1(uint64_t id);
extern void hexagon_computer_free_v1(char *result);
extern void hexagon_computer_cancel_v1(uint64_t id);

// Ping must traverse the same main run loop as the ABI (C02 review).
// An I/O thread can remain responsive while AppKit is stalled.
static BOOL mainLoopReady(void) {
    return NSThread.isMainThread && NSRunLoop.currentRunLoop == NSRunLoop.mainRunLoop
        && NSRunLoop.currentRunLoop.currentMode != nil && NSApp != nil;
}

static NSDictionary *probe(void) {
    Dl_info image;
    if (!dladdr((void *)&hexagon_computer_permissions_v1, &image) || !image.dli_fname) return nil;
    // PROTOCOL.md: zero is never an operation. No valid action, permission
    // request, capture preparation or input can be initiated by this probe.
    if (hexagon_computer_start_v1(NULL) != 0) return nil;
    char *unexpected = hexagon_computer_poll_v1(0);
    hexagon_computer_free_v1(unexpected);
    if (unexpected != NULL) return nil;
    hexagon_computer_cancel_v1(0);
    uint32_t permissions = hexagon_computer_permissions_v1();
    uint32_t preparation = hexagon_computer_capture_preparation_v1(0);
    if ((permissions & ~7u) != 0x1000 || (preparation & ~3u) != 0x1000) return nil;
    return @{@"abi": @1, @"main_loop": @(mainLoopReady()), @"actions": @NO,
             @"permissions": @(permissions & 7), @"preparation": @(preparation & 3),
             @"image": [NSString stringWithUTF8String:image.dli_fname]};
}

static BOOL numberEquals(id value, uint32_t n) {
    return [value isKindOfClass:NSNumber.class] && CFGetTypeID((__bridge CFTypeRef)value) != CFBooleanGetTypeID()
        && [value isEqualToNumber:@(n)];
}

static int session(void) {
    NSString *challenge = nil;
    for (uint32_t seq = 1; seq != 0; ++seq) {
        @autoreleasepool {
            char frame[513];
            if (!fgets(frame, sizeof(frame), stdin)) return ferror(stdin) ? 1 : 0;
            size_t len = strlen(frame);
            if (len == 0 || frame[len-1] != '\n') return 2;
            id request = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:frame length:len]
                                                         options:0 error:NULL];
            if (![request isKindOfClass:NSDictionary.class] || [request count] != 4
                || !numberEquals(request[@"protocol"], 1) || !numberEquals(request[@"seq"], seq)) return 2;
            id token = request[@"challenge"];
            if (![token isKindOfClass:NSString.class] || [token length] != 64 ||
                [token rangeOfCharacterFromSet:[NSCharacterSet characterSetWithCharactersInString:@"0123456789abcdef"].invertedSet].location != NSNotFound) return 2;
            id method = request[@"method"];
            NSDictionary *facts = nil;
            if (seq == 1 && [method isEqual:@"hello"]) {
                challenge = [token copy];
                __block NSDictionary *result;
                dispatch_sync(dispatch_get_main_queue(), ^{ result = probe(); });
                if (!result) return 3;
                facts = result;
            } else if (![token isEqual:challenge] ||
                       (![method isEqual:@"ping"] && ![method isEqual:@"close"])) {
                return 2;
            } else if ([method isEqual:@"ping"]) {
                __block BOOL healthy = NO;
                dispatch_sync(dispatch_get_main_queue(), ^{ healthy = mainLoopReady(); });
                if (!healthy) return 3;
            }
            NSDictionary *reply = @{@"protocol":@1, @"seq":@(seq), @"pid":@(getpid()),
                                    @"challenge":challenge, @"method":method, @"facts":facts ?: @{}};
            NSData *data = [NSJSONSerialization dataWithJSONObject:reply options:0 error:NULL];
            if (!data || data.length >= 8192 || fwrite(data.bytes, 1, data.length, stdout) != data.length ||
                fputc('\n', stdout) == EOF || fflush(stdout) != 0) return 1;
            if ([method isEqual:@"close"]) return 0;
        }
    }
    return 2;
}

int main(void) {
    @autoreleasepool {
        signal(SIGPIPE, SIG_IGN);
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        __block int result = 1;
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
            int status = session();
            dispatch_async(dispatch_get_main_queue(), ^{ result = status; CFRunLoopStop(CFRunLoopGetMain()); });
        });
        CFRunLoopRun();
        return result;
    }
}
