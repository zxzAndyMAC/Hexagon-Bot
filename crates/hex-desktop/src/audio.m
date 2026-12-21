#import <AVFoundation/AVFoundation.h>
#include <math.h>
#include <os/lock.h>
#include <stdatomic.h>
#include <stdint.h>
#include <string.h>

typedef unsigned char AudioChunk[32768];

@interface HexagonAudio : NSObject
@end

static const uint64_t kMaxPcmHardLimit = 9600000ULL; // 300s * 16kHz * 2B
static const double kTargetSampleRate = 16000.0;

static os_unfair_lock gLock = OS_UNFAIR_LOCK_INIT;
static AVAudioEngine *gEngine = nil;
static AVAudioConverter *gConverter = nil;
static AVAudioFormat *gTargetFormat = nil;
static AVAudioPlayerNode *gSharedPlayerNode = nil;
static AVAudioFormat *gSharedPlayerFormat = nil;
static id gConfigObserver = nil;
static NSMutableData *gPcmData = nil;
static NSMutableData *gFinishedPcm = nil;
static uint64_t gMaxPcmBytes = 0;
static uint64_t gGeneration = 0;
static BOOL gActive = NO;
static BOOL gVoiceProcessingEnabled = NO;
static BOOL gCapReached = NO;
static _Atomic(uint8_t) gCurrentRms = 0;

static dispatch_queue_t audioControlQueue(void) {
    static dispatch_queue_t queue = nil;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        queue = dispatch_queue_create("dev.hexagon.audio.control", DISPATCH_QUEUE_SERIAL);
    });
    return queue;
}

static void zeroBytes(void *ptr, size_t len) {
    volatile unsigned char *p = (volatile unsigned char *)ptr;
    while (len > 0) {
        *p++ = 0;
        --len;
    }
}

static void wipeMutableData(NSMutableData *data) {
    if (!data) return;
    NSUInteger len = data.length;
    if (len > 0 && data.mutableBytes != NULL) {
        zeroBytes(data.mutableBytes, len);
    }
    [data setLength:0];
}

// Detaches AVAudioEngine resources under caller-held gLock and returns objects to tear down outside lock.
static void detachEngineLocked(
    AVAudioEngine **outEngine,
    id *outObserver,
    AVAudioPlayerNode **outSharedPlayer
) {
    *outEngine = gEngine;
    *outObserver = gConfigObserver;
    *outSharedPlayer = gSharedPlayerNode;
    gEngine = nil;
    gConverter = nil;
    gConfigObserver = nil;
    gSharedPlayerNode = nil;
    gSharedPlayerFormat = nil;
    gActive = NO;
    gVoiceProcessingEnabled = NO;
    atomic_store_explicit(&gCurrentRms, 0, memory_order_release);
}

static void teardownEngineObjects(
    AVAudioEngine *engine,
    id observer,
    AVAudioPlayerNode *sharedPlayer
) {
    if (observer) {
        [NSNotificationCenter.defaultCenter removeObserver:observer];
    }
    if (sharedPlayer) {
        [sharedPlayer stop];
        [sharedPlayer reset];
    }
    if (engine) {
        [engine.inputNode removeTapOnBus:0];
        [engine stop];
    }
    if (sharedPlayer && engine && sharedPlayer.engine == engine) {
        [engine detachNode:sharedPlayer];
    }
}

// Runs exclusively on audioControlQueue() with gLock NOT held across CoreAudio HAL calls.
// W35 AEC invariant: setVoiceProcessingEnabled MUST only be toggled while `[engine stop]` holds.
static BOOL installTapAndStartOnControlQueue(
    uint64_t gen,
    AVAudioEngine *engine,
    AVAudioFormat *targetFormat,
    BOOL enableVoiceProcessing
) {
    AVAudioInputNode *input = engine.inputNode;
    if (!input) return NO;

    if (engine.isRunning) {
        [engine stop];
    }
    if (enableVoiceProcessing) {
        NSError *vpError = nil;
        if (![input setVoiceProcessingEnabled:YES error:&vpError] || vpError != nil) {
            return NO;
        }
    }

    AVAudioPlayerNode *sharedPlayer = nil;
    AVAudioFormat *sharedFormat = nil;
    os_unfair_lock_lock(&gLock);
    if (gActive && gGeneration == gen && gEngine == engine) {
        sharedPlayer = gSharedPlayerNode;
        sharedFormat = gSharedPlayerFormat;
    }
    os_unfair_lock_unlock(&gLock);
    if (sharedPlayer && sharedFormat) {
        if (sharedPlayer.engine != engine) {
            [engine attachNode:sharedPlayer];
        }
        [engine connect:sharedPlayer to:engine.mainMixerNode format:sharedFormat];
    }

    AVAudioFormat *hwFormat = [input outputFormatForBus:0];
    if (!hwFormat || hwFormat.sampleRate <= 0.0 || hwFormat.channelCount == 0) {
        return NO;
    }
    AVAudioConverter *converter = [[AVAudioConverter alloc] initFromFormat:hwFormat toFormat:targetFormat];
    if (!converter) return NO;

    double hwRate = hwFormat.sampleRate;
    os_unfair_lock_lock(&gLock);
    BOOL stillCurrent = gActive && gGeneration == gen && !gCapReached && gEngine == engine;
    if (stillCurrent) {
        gConverter = converter;
    }
    os_unfair_lock_unlock(&gLock);
    if (!stillCurrent) {
        return NO;
    }

    [input removeTapOnBus:0];
    [input installTapOnBus:0
                bufferSize:4096
                    format:hwFormat
                     block:^(AVAudioPCMBuffer *buffer, AVAudioTime *when) {
        (void)when;
        if (!buffer || buffer.frameLength == 0) return;

        double ratio = kTargetSampleRate / hwRate;
        double est = ceil((double)buffer.frameLength * ratio) + 16.0;
        if (est < 256.0) est = 256.0;
        if (est > 65536.0) est = 65536.0;
        AVAudioFrameCount capacity = (AVAudioFrameCount)est;
        AVAudioPCMBuffer *converted = [[AVAudioPCMBuffer alloc] initWithPCMFormat:targetFormat
                                                                    frameCapacity:capacity];
        if (!converted) return;

        __block BOOL provided = NO;
        NSError *convError = nil;
        AVAudioConverterOutputStatus status = [converter convertToBuffer:converted
                                                                   error:&convError
                                                      withInputFromBlock:^AVAudioBuffer * _Nullable(
                                                          AVAudioPacketCount inNumberOfPackets,
                                                          AVAudioConverterInputStatus *outStatus) {
            (void)inNumberOfPackets;
            if (provided) {
                *outStatus = AVAudioConverterInputStatus_NoDataNow;
                return nil;
            }
            provided = YES;
            *outStatus = AVAudioConverterInputStatus_HaveData;
            return buffer;
        }];
        if (convError ||
            (status != AVAudioConverterOutputStatus_HaveData &&
             status != AVAudioConverterOutputStatus_InputRanDry)) {
            return;
        }
        AVAudioFrameCount frames = converted.frameLength;
        if (frames == 0 || converted.int16ChannelData == NULL || converted.int16ChannelData[0] == NULL) {
            return;
        }

        const int16_t *samples = converted.int16ChannelData[0];
        double sumSq = 0.0;
        for (AVAudioFrameCount i = 0; i < frames; ++i) {
            double s = (double)samples[i] / 32768.0;
            sumSq += s * s;
        }
        double rmsNorm = sqrt(sumSq / (double)frames);
        long scaled = lround(fmin(1.0, rmsNorm * 4.0) * 255.0);
        if (scaled < 0) scaled = 0;
        if (scaled > 255) scaled = 255;

        size_t byteCount = (size_t)frames * sizeof(int16_t);
        BOOL hitCap = NO;
        os_unfair_lock_lock(&gLock);
        if (gActive && gGeneration == gen && gPcmData != nil && !gCapReached) {
            atomic_store_explicit(&gCurrentRms, (uint8_t)scaled, memory_order_release);
            uint64_t current = (uint64_t)gPcmData.length;
            if (current < gMaxPcmBytes) {
                uint64_t remaining = gMaxPcmBytes - current;
                size_t toAppend = (uint64_t)byteCount > remaining ? (size_t)remaining : byteCount;
                toAppend &= ~(size_t)1; // Preserve 16-bit PCM frame alignment.
                if (toAppend > 0) {
                    [gPcmData appendBytes:samples length:toAppend];
                }
            }
            if ((uint64_t)gPcmData.length >= gMaxPcmBytes) {
                gCapReached = YES;
                hitCap = YES;
                atomic_store_explicit(&gCurrentRms, 0, memory_order_release);
            }
        }
        os_unfair_lock_unlock(&gLock);

        if (hitCap) {
            dispatch_async(audioControlQueue(), ^{
                AVAudioEngine *oldEngine = nil;
                id oldObserver = nil;
                AVAudioPlayerNode *oldPlayer = nil;
                os_unfair_lock_lock(&gLock);
                if (gGeneration == gen && gActive) {
                    detachEngineLocked(&oldEngine, &oldObserver, &oldPlayer);
                }
                os_unfair_lock_unlock(&gLock);
                teardownEngineObjects(oldEngine, oldObserver, oldPlayer);
            });
        }
    }];

    [engine prepare];
    NSError *startError = nil;
    if (![engine startAndReturnError:&startError] || startError != nil) {
        [input removeTapOnBus:0];
        os_unfair_lock_lock(&gLock);
        if (gGeneration == gen && gConverter == converter) {
            gConverter = nil;
        }
        os_unfair_lock_unlock(&gLock);
        return NO;
    }
    return YES;
}

static void handleConfigurationChange(uint64_t gen) {
    dispatch_async(audioControlQueue(), ^{
        AVAudioEngine *engine = nil;
        AVAudioFormat *target = nil;
        BOOL enableVp = NO;
        os_unfair_lock_lock(&gLock);
        if (!gActive || gGeneration != gen || gCapReached || !gEngine || !gTargetFormat) {
            os_unfair_lock_unlock(&gLock);
            return;
        }
        engine = gEngine;
        target = gTargetFormat;
        enableVp = gVoiceProcessingEnabled;
        os_unfair_lock_unlock(&gLock);

        [engine.inputNode removeTapOnBus:0];
        [engine stop];

        BOOL restarted = installTapAndStartOnControlQueue(gen, engine, target, enableVp);
        if (!restarted) {
            AVAudioEngine *failedEngine = nil;
            id failedObserver = nil;
            AVAudioPlayerNode *failedPlayer = nil;
            os_unfair_lock_lock(&gLock);
            if (gActive && gGeneration == gen && gEngine == engine) {
                detachEngineLocked(&failedEngine, &failedObserver, &failedPlayer);
            }
            os_unfair_lock_unlock(&gLock);
            teardownEngineObjects(failedEngine, failedObserver, failedPlayer);
        }
    });
}

@implementation HexagonAudio

+ (int)start:(uint64_t)maxPcmBytes {
    return [self start:maxPcmBytes voiceProcessing:0];
}

+ (int)start:(uint64_t)maxPcmBytes voiceProcessing:(int)enableAec {
    @autoreleasepool {
        if (maxPcmBytes == 0 || maxPcmBytes > kMaxPcmHardLimit) {
            return 0;
        }

        // Synchronize teardown + start through serial control queue to prevent audio-device races.
        // Stop-before-switch: any existing engine is always stopped and torn down before toggling AEC.
        BOOL useVp = enableAec != 0;
        __block int ok = 0;
        dispatch_sync(audioControlQueue(), ^{
            AVAudioEngine *oldEngine = nil;
            id oldObserver = nil;
            AVAudioPlayerNode *oldPlayer = nil;
            os_unfair_lock_lock(&gLock);
            detachEngineLocked(&oldEngine, &oldObserver, &oldPlayer);
            wipeMutableData(gPcmData);
            gPcmData = nil;
            wipeMutableData(gFinishedPcm);
            gFinishedPcm = nil;
            gCapReached = NO;
            gMaxPcmBytes = 0;
            os_unfair_lock_unlock(&gLock);
            teardownEngineObjects(oldEngine, oldObserver, oldPlayer);

            AVAudioFormat *target = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatInt16
                                                                     sampleRate:kTargetSampleRate
                                                                       channels:1
                                                                    interleaved:YES];
            AVAudioEngine *engine = [[AVAudioEngine alloc] init];
            if (!target || !engine) {
                return;
            }

            os_unfair_lock_lock(&gLock);
            uint64_t gen = ++gGeneration;
            gEngine = engine;
            gTargetFormat = target;
            gPcmData = [NSMutableData data];
            gMaxPcmBytes = maxPcmBytes;
            gCapReached = NO;
            gActive = YES;
            gVoiceProcessingEnabled = useVp;
            os_unfair_lock_unlock(&gLock);

            id observer = [NSNotificationCenter.defaultCenter
                addObserverForName:AVAudioEngineConfigurationChangeNotification
                            object:engine
                             queue:nil
                        usingBlock:^(NSNotification *note) {
                (void)note;
                handleConfigurationChange(gen);
            }];
            os_unfair_lock_lock(&gLock);
            if (gActive && gGeneration == gen && gEngine == engine) {
                gConfigObserver = observer;
            }
            os_unfair_lock_unlock(&gLock);

            BOOL started = installTapAndStartOnControlQueue(gen, engine, target, useVp);
            if (!started) {
                AVAudioEngine *failEngine = nil;
                id failObserver = nil;
                AVAudioPlayerNode *failPlayer = nil;
                os_unfair_lock_lock(&gLock);
                detachEngineLocked(&failEngine, &failObserver, &failPlayer);
                wipeMutableData(gPcmData);
                gPcmData = nil;
                gTargetFormat = nil;
                gMaxPcmBytes = 0;
                os_unfair_lock_unlock(&gLock);
                teardownEngineObjects(failEngine, failObserver, failPlayer);
                return;
            }
            ok = 1;
        });
        return ok;
    }
}

+ (int)voiceProcessingEnabled {
    os_unfair_lock_lock(&gLock);
    int enabled = (gActive && gVoiceProcessingEnabled) ? 1 : 0;
    os_unfair_lock_unlock(&gLock);
    return enabled;
}

+ (int)attachSharedPlayerNode:(AVAudioPlayerNode *)player format:(AVAudioFormat *)format {
    @autoreleasepool {
        if (!player || !format) return 0;
        __block int attached = 0;
        dispatch_sync(audioControlQueue(), ^{
            AVAudioEngine *engine = nil;
            AVAudioFormat *target = nil;
            uint64_t gen = 0;
            os_unfair_lock_lock(&gLock);
            if (gActive && gVoiceProcessingEnabled && !gCapReached && gEngine != nil && gTargetFormat != nil) {
                engine = gEngine;
                target = gTargetFormat;
                gen = gGeneration;
                gSharedPlayerNode = player;
                gSharedPlayerFormat = format;
            }
            os_unfair_lock_unlock(&gLock);
            if (!engine) return;

            [engine.inputNode removeTapOnBus:0];
            [engine stop];
            if (installTapAndStartOnControlQueue(gen, engine, target, YES)) {
                attached = 1;
            } else {
                os_unfair_lock_lock(&gLock);
                if (gSharedPlayerNode == player) {
                    gSharedPlayerNode = nil;
                    gSharedPlayerFormat = nil;
                }
                os_unfair_lock_unlock(&gLock);
            }
        });
        return attached;
    }
}

+ (void)detachSharedPlayerNode:(AVAudioPlayerNode *)player {
    @autoreleasepool {
        if (!player) return;
        dispatch_sync(audioControlQueue(), ^{
            AVAudioEngine *engine = nil;
            AVAudioFormat *target = nil;
            uint64_t gen = 0;
            BOOL shouldResumeCapture = NO;
            BOOL enableVp = NO;
            os_unfair_lock_lock(&gLock);
            if (gSharedPlayerNode == player) {
                engine = gEngine;
                target = gTargetFormat;
                gen = gGeneration;
                shouldResumeCapture = gActive && !gCapReached && gEngine != nil && gTargetFormat != nil;
                enableVp = gVoiceProcessingEnabled;
                gSharedPlayerNode = nil;
                gSharedPlayerFormat = nil;
            }
            os_unfair_lock_unlock(&gLock);

            [player stop];
            [player reset];
            if (engine && player.engine == engine) {
                BOOL wasRunning = engine.isRunning;
                if (wasRunning) {
                    [engine.inputNode removeTapOnBus:0];
                    [engine stop];
                }
                [engine detachNode:player];
                if (shouldResumeCapture && target != nil) {
                    if (!installTapAndStartOnControlQueue(gen, engine, target, enableVp)) {
                        AVAudioEngine *failEngine = nil;
                        id failObserver = nil;
                        AVAudioPlayerNode *failPlayer = nil;
                        os_unfair_lock_lock(&gLock);
                        if (gActive && gGeneration == gen && gEngine == engine) {
                            detachEngineLocked(&failEngine, &failObserver, &failPlayer);
                        }
                        os_unfair_lock_unlock(&gLock);
                        teardownEngineObjects(failEngine, failObserver, failPlayer);
                    }
                }
            }
        });
    }
}

+ (int)isRecording {
    os_unfair_lock_lock(&gLock);
    int active = gActive ? 1 : 0;
    os_unfair_lock_unlock(&gLock);
    return active;
}

+ (int)capReached {
    os_unfair_lock_lock(&gLock);
    int capped = gCapReached ? 1 : 0;
    os_unfair_lock_unlock(&gLock);
    return capped;
}

+ (int)currentRms {
    return (int)atomic_load_explicit(&gCurrentRms, memory_order_acquire);
}

+ (uint64_t)pcmByteLength {
    os_unfair_lock_lock(&gLock);
    uint64_t len = (uint64_t)gPcmData.length;
    os_unfair_lock_unlock(&gLock);
    return len;
}

+ (uint64_t)retainedBytes {
    os_unfair_lock_lock(&gLock);
    uint64_t total = (uint64_t)gPcmData.length + (uint64_t)gFinishedPcm.length;
    os_unfair_lock_unlock(&gLock);
    return total;
}

+ (uint64_t)finishCapture {
    @autoreleasepool {
        __block uint64_t totalLen = 0;
        dispatch_sync(audioControlQueue(), ^{
            AVAudioEngine *oldEngine = nil;
            id oldObserver = nil;
            AVAudioPlayerNode *oldPlayer = nil;
            os_unfair_lock_lock(&gLock);
            ++gGeneration;
            detachEngineLocked(&oldEngine, &oldObserver, &oldPlayer);
            wipeMutableData(gFinishedPcm);
            gFinishedPcm = gPcmData;
            gPcmData = nil;
            gTargetFormat = nil;
            gMaxPcmBytes = 0;
            gCapReached = NO;
            totalLen = (uint64_t)gFinishedPcm.length;
            os_unfair_lock_unlock(&gLock);
            teardownEngineObjects(oldEngine, oldObserver, oldPlayer);
        });
        return totalLen;
    }
}

+ (int)drainChunk:(uint64_t)offset output:(AudioChunk *)out {
    @autoreleasepool {
        if (!out) return -1;
        os_unfair_lock_lock(&gLock);
        if (!gFinishedPcm) {
            os_unfair_lock_unlock(&gLock);
            return 0;
        }
        uint64_t total = (uint64_t)gFinishedPcm.length;
        if (offset >= total) {
            wipeMutableData(gFinishedPcm);
            gFinishedPcm = nil;
            os_unfair_lock_unlock(&gLock);
            return 0;
        }
        uint64_t remaining = total - offset;
        size_t copyLen = remaining > sizeof(AudioChunk) ? sizeof(AudioChunk) : (size_t)remaining;
        memcpy(out, (const unsigned char *)gFinishedPcm.bytes + offset, copyLen);
        if (offset + (uint64_t)copyLen >= total) {
            wipeMutableData(gFinishedPcm);
            gFinishedPcm = nil;
        }
        os_unfair_lock_unlock(&gLock);
        return (int)copyLen;
    }
}

+ (void)stopHardwareAtCap {
    @autoreleasepool {
        dispatch_sync(audioControlQueue(), ^{
            AVAudioEngine *oldEngine = nil;
            id oldObserver = nil;
            AVAudioPlayerNode *oldPlayer = nil;
            os_unfair_lock_lock(&gLock);
            if (gActive) {
                gCapReached = YES;
                detachEngineLocked(&oldEngine, &oldObserver, &oldPlayer);
            }
            os_unfair_lock_unlock(&gLock);
            teardownEngineObjects(oldEngine, oldObserver, oldPlayer);
        });
    }
}

+ (void)stopAll {
    @autoreleasepool {
        dispatch_sync(audioControlQueue(), ^{
            AVAudioEngine *oldEngine = nil;
            id oldObserver = nil;
            AVAudioPlayerNode *oldPlayer = nil;
            os_unfair_lock_lock(&gLock);
            ++gGeneration;
            detachEngineLocked(&oldEngine, &oldObserver, &oldPlayer);
            wipeMutableData(gPcmData);
            gPcmData = nil;
            wipeMutableData(gFinishedPcm);
            gFinishedPcm = nil;
            gTargetFormat = nil;
            gMaxPcmBytes = 0;
            gCapReached = NO;
            os_unfair_lock_unlock(&gLock);
            teardownEngineObjects(oldEngine, oldObserver, oldPlayer);
        });
    }
}

@end
