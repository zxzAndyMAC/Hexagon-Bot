// Test-only ABI. No native SDK, OS permission check, device, or input.
// The director releases the main run loop through an inherited test-only FD.
#import <Foundation/Foundation.h>
#import <unistd.h>
uint32_t hexagon_computer_permissions_v1(void) {
    int fd = atoi(getenv("C02_TEST_RELEASE_FD"));
    dispatch_async(dispatch_get_main_queue(), ^{
        fputs("main-stalled\n", stderr);
        fflush(stderr);
        char byte;
        (void)read(fd, &byte, 1);
    });
    return 0x1000;
}
uint32_t hexagon_computer_capture_preparation_v1(uint32_t start) { return start ? 0 : 0x1000; }
uint64_t hexagon_computer_start_v1(const char *request) { return request ? 1 : 0; }
char *hexagon_computer_poll_v1(uint64_t id) { (void)id; return NULL; }
void hexagon_computer_free_v1(char *buffer) { free(buffer); }
void hexagon_computer_cancel_v1(uint64_t id) { (void)id; }
