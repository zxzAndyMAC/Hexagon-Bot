#import <Foundation/Foundation.h>
#include <stdatomic.h>

typedef void (^PermissionReply)(int);

// A timed-out waiter has no authority to release a system request.
static int waitForPermission(atomic_bool *busy, int64_t nanos, BOOL (^submit)(PermissionReply)) {
    if (NSThread.isMainThread || atomic_exchange(busy, true)) return -1;
    dispatch_semaphore_t signal = dispatch_semaphore_create(0);
    __block int result = -1;
    __block atomic_bool completed = false;
    @try {
        BOOL submitted = submit(^(int value) {
            if (atomic_exchange(&completed, true)) return;
            result = value;
            atomic_store(busy, false);
            dispatch_semaphore_signal(signal);
        });
        if (!submitted) {
            if (!atomic_exchange(&completed, true)) atomic_store(busy, false);
            return -1;
        }
    } @catch (NSException *exception) {
        // Submission is ambiguous. Only a real completion can reopen this lane.
        return -1;
    }
    return dispatch_semaphore_wait(signal, dispatch_time(DISPATCH_TIME_NOW, nanos)) ? -1 : result;
}
