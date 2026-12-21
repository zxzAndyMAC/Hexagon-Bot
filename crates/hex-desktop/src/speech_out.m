#import <AVFoundation/AVFoundation.h>
#include <os/lock.h>
#include <stdatomic.h>
#include <stdint.h>
#include <string.h>

typedef unsigned char SpeechPcmChunk[24576];
typedef unsigned char SpeechTextBuffer[4096];

@interface HexagonAudio : NSObject
+ (int)voiceProcessingEnabled;
+ (int)attachSharedPlayerNode:(AVAudioPlayerNode *)player format:(AVAudioFormat *)format;
+ (void)detachSharedPlayerNode:(AVAudioPlayerNode *)player;
@end

@interface HexagonSpeechOut : NSObject
@end

static const uint32_t kMaxSpeechPcmBytes = 24576U;
static const uint32_t kMaxSpeechTextBytes = 4096U;

static os_unfair_lock gSpeechLock = OS_UNFAIR_LOCK_INIT;
static AVAudioEngine *gTransientEngine = nil;
static AVAudioPlayerNode *gPlayerNode = nil;
static AVAudioFormat *gPlaybackFormat = nil;
static AVSpeechSynthesizer *gAppleSynth = nil;
static BOOL gUsingSharedEngine = NO;
static _Atomic(uint64_t) gActiveUtteranceSeq = 0;
static _Atomic(uint64_t) gRetainedPcmBytes = 0;
static _Atomic(uint32_t) gQueuedBuffers = 0;

static dispatch_queue_t speechOutControlQueue(void) {
    static dispatch_queue_t queue = nil;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        queue = dispatch_queue_create("dev.hexagon.speech_out.control", DISPATCH_QUEUE_SERIAL);
    });
    return queue;
}

static void advanceMinUtteranceSeq(uint64_t nextMinSeq) {
    uint64_t cur = atomic_load_explicit(&gActiveUtteranceSeq, memory_order_acquire);
    while (cur < nextMinSeq &&
           !atomic_compare_exchange_weak_explicit(
               &gActiveUtteranceSeq, &cur, nextMinSeq,
               memory_order_acq_rel, memory_order_acquire)) {}
}

static void decrementQueuedCounters(uint64_t expectedSeq, uint64_t chunkBytes) {
    // P0-2: Guard against stale completion callbacks fired by stop/reset after seq advance.
    if (atomic_load_explicit(&gActiveUtteranceSeq, memory_order_acquire) != expectedSeq) {
        return;
    }
    uint32_t prevCount = atomic_load_explicit(&gQueuedBuffers, memory_order_acquire);
    while (prevCount > 0U &&
           !atomic_compare_exchange_weak_explicit(
               &gQueuedBuffers, &prevCount, prevCount - 1U,
               memory_order_acq_rel, memory_order_acquire)) {}
    uint64_t prevBytes = atomic_load_explicit(&gRetainedPcmBytes, memory_order_acquire);
    while (prevBytes > 0ULL) {
        uint64_t nextBytes = prevBytes > chunkBytes ? (prevBytes - chunkBytes) : 0ULL;
        if (atomic_compare_exchange_weak_explicit(
                &gRetainedPcmBytes, &prevBytes, nextBytes,
                memory_order_acq_rel, memory_order_acquire)) {
            break;
        }
    }
}

static void releasePlaybackObjectsOnQueue(void) {
    AVAudioPlayerNode *player = nil;
    AVAudioEngine *transient = nil;
    AVSpeechSynthesizer *synth = nil;
    BOOL wasShared = NO;

    os_unfair_lock_lock(&gSpeechLock);
    player = gPlayerNode;
    transient = gTransientEngine;
    synth = gAppleSynth;
    wasShared = gUsingSharedEngine;
    gPlayerNode = nil;
    gTransientEngine = nil;
    gPlaybackFormat = nil;
    gAppleSynth = nil;
    gUsingSharedEngine = NO;
    os_unfair_lock_unlock(&gSpeechLock);

    atomic_store_explicit(&gQueuedBuffers, 0U, memory_order_release);
    atomic_store_explicit(&gRetainedPcmBytes, 0ULL, memory_order_release);

    if (synth) {
        [synth stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
    }
    if (player) {
        [player stop];
        [player reset];
        if (wasShared) {
            [HexagonAudio detachSharedPlayerNode:player];
        } else if (transient && player.engine == transient) {
            if (transient.isRunning) {
                [transient stop];
            }
            [transient detachNode:player];
        }
    }
    if (transient && transient.isRunning) {
        [transient stop];
    }
}

@implementation HexagonSpeechOut

+ (int)beginUtterance:(uint64_t)utteranceSeq sampleRate:(uint32_t)sampleRateHz {
    @autoreleasepool {
        if (sampleRateHz < 8000U || sampleRateHz > 48000U) {
            return 0;
        }
        __block int ok = 0;
        dispatch_sync(speechOutControlQueue(), ^{
            uint64_t current = atomic_load_explicit(&gActiveUtteranceSeq, memory_order_acquire);
            if (utteranceSeq < current) {
                return;
            }
            atomic_store_explicit(&gActiveUtteranceSeq, utteranceSeq, memory_order_release);
            atomic_store_explicit(&gQueuedBuffers, 0U, memory_order_release);
            atomic_store_explicit(&gRetainedPcmBytes, 0ULL, memory_order_release);

            // P1-2: Reuse attached shared AVAudioPlayerNode across utterances when sample rate
            // and AEC state match, avoiding shared engine teardown/restart and input tap dropout.
            BOOL sharedVpActive = ([HexagonAudio voiceProcessingEnabled] == 1);
            AVAudioPlayerNode *reusePlayer = nil;
            AVSpeechSynthesizer *staleSynth = nil;
            os_unfair_lock_lock(&gSpeechLock);
            if (sharedVpActive && gUsingSharedEngine && gPlayerNode != nil &&
                gPlaybackFormat != nil && gPlaybackFormat.sampleRate == (double)sampleRateHz) {
                reusePlayer = gPlayerNode;
                staleSynth = gAppleSynth;
                gAppleSynth = nil;
            }
            os_unfair_lock_unlock(&gSpeechLock);

            if (staleSynth) {
                [staleSynth stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
            }
            if (reusePlayer != nil && reusePlayer.engine != nil && reusePlayer.engine.isRunning) {
                [reusePlayer stop];
                [reusePlayer reset];
                ok = 1;
                return;
            }

            releasePlaybackObjectsOnQueue();

            AVAudioFormat *fmt = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32
                                                                  sampleRate:(double)sampleRateHz
                                                                    channels:1
                                                                 interleaved:NO];
            AVAudioPlayerNode *player = [[AVAudioPlayerNode alloc] init];
            if (!fmt || !player) {
                return;
            }

            // Single-engine AEC invariant: attach directly onto HexagonAudio's full-duplex engine when active.
            if ([HexagonAudio attachSharedPlayerNode:player format:fmt] == 1) {
                os_unfair_lock_lock(&gSpeechLock);
                gPlayerNode = player;
                gPlaybackFormat = fmt;
                gTransientEngine = nil;
                gUsingSharedEngine = YES;
                os_unfair_lock_unlock(&gSpeechLock);
                ok = 1;
                return;
            }

            // Standalone playback outside capture uses a transient engine released to 0 B after 30s idle.
            AVAudioEngine *engine = [[AVAudioEngine alloc] init];
            if (!engine) {
                return;
            }
            [engine attachNode:player];
            [engine connect:player to:engine.mainMixerNode format:fmt];
            [engine prepare];
            NSError *startError = nil;
            if (![engine startAndReturnError:&startError] || startError != nil) {
                [engine detachNode:player];
                [engine stop];
                return;
            }
            os_unfair_lock_lock(&gSpeechLock);
            gPlayerNode = player;
            gPlaybackFormat = fmt;
            gTransientEngine = engine;
            gUsingSharedEngine = NO;
            os_unfair_lock_unlock(&gSpeechLock);
            ok = 1;
        });
        return ok;
    }
}

+ (int)enqueuePcm:(uint64_t)utteranceSeq chunk:(const SpeechPcmChunk *)chunk length:(uint32_t)len {
    @autoreleasepool {
        if (!chunk || len == 0 || len > kMaxSpeechPcmBytes || (len % 2U) != 0U) {
            return 0;
        }
        // O(1) monotonic cancellation filter: drop late chunks from prior utterances without allocating.
        if (utteranceSeq != atomic_load_explicit(&gActiveUtteranceSeq, memory_order_acquire)) {
            return 0;
        }
        __block int scheduled = 0;
        dispatch_sync(speechOutControlQueue(), ^{
            if (utteranceSeq != atomic_load_explicit(&gActiveUtteranceSeq, memory_order_acquire)) {
                return;
            }
            AVAudioPlayerNode *player = nil;
            AVAudioFormat *fmt = nil;
            os_unfair_lock_lock(&gSpeechLock);
            player = gPlayerNode;
            fmt = gPlaybackFormat;
            os_unfair_lock_unlock(&gSpeechLock);
            if (!player || !fmt) {
                return;
            }
            AVAudioEngine *attachedEngine = player.engine;
            if (!attachedEngine || !attachedEngine.isRunning) {
                os_unfair_lock_lock(&gSpeechLock);
                if (gPlayerNode == player) {
                    gPlayerNode = nil;
                    gPlaybackFormat = nil;
                    gTransientEngine = nil;
                    gUsingSharedEngine = NO;
                }
                os_unfair_lock_unlock(&gSpeechLock);
                return;
            }

            AVAudioFrameCount frames = (AVAudioFrameCount)(len / 2U);
            AVAudioPCMBuffer *buffer = [[AVAudioPCMBuffer alloc] initWithPCMFormat:fmt
                                                                     frameCapacity:frames];
            if (!buffer || buffer.floatChannelData == NULL || buffer.floatChannelData[0] == NULL) {
                return;
            }
            buffer.frameLength = frames;
            float *dst = buffer.floatChannelData[0];
            const unsigned char *src = (const unsigned char *)chunk;
            for (AVAudioFrameCount i = 0; i < frames; ++i) {
                int16_t sample = (int16_t)((uint16_t)src[i * 2U] | ((uint16_t)src[i * 2U + 1U] << 8U));
                dst[i] = (float)sample / 32768.0f;
            }

            uint64_t expectedSeq = utteranceSeq;
            uint64_t chunkBytes = (uint64_t)len;
            atomic_fetch_add_explicit(&gQueuedBuffers, 1U, memory_order_acq_rel);
            atomic_fetch_add_explicit(&gRetainedPcmBytes, chunkBytes, memory_order_acq_rel);

            @try {
                [player scheduleBuffer:buffer
                     completionHandler:^{
                    decrementQueuedCounters(expectedSeq, chunkBytes);
                }];
                if (!player.isPlaying) {
                    [player play];
                }
                scheduled = 1;
            } @catch (NSException *ex) {
                (void)ex;
                decrementQueuedCounters(expectedSeq, chunkBytes);
                os_unfair_lock_lock(&gSpeechLock);
                if (gPlayerNode == player) {
                    gPlayerNode = nil;
                    gPlaybackFormat = nil;
                    gTransientEngine = nil;
                    gUsingSharedEngine = NO;
                }
                os_unfair_lock_unlock(&gSpeechLock);
                scheduled = 0;
            }
        });
        return scheduled;
    }
}

+ (int)speakLocalFallback:(uint64_t)utteranceSeq text:(const SpeechTextBuffer *)text length:(uint32_t)len {
    @autoreleasepool {
        if (!text || len == 0 || len > kMaxSpeechTextBytes) {
            return 0;
        }
        __block int started = 0;
        dispatch_sync(speechOutControlQueue(), ^{
            uint64_t current = atomic_load_explicit(&gActiveUtteranceSeq, memory_order_acquire);
            if (utteranceSeq < current) {
                return;
            }
            atomic_store_explicit(&gActiveUtteranceSeq, utteranceSeq, memory_order_release);
            releasePlaybackObjectsOnQueue();

            NSString *str = [[NSString alloc] initWithBytes:text length:len encoding:NSUTF8StringEncoding];
            if (!str || str.length == 0) {
                return;
            }
            AVSpeechSynthesizer *synth = [[AVSpeechSynthesizer alloc] init];
            AVSpeechUtterance *utterance = [AVSpeechUtterance speechUtteranceWithString:str];
            if (!synth || !utterance) {
                return;
            }
            os_unfair_lock_lock(&gSpeechLock);
            gAppleSynth = synth;
            os_unfair_lock_unlock(&gSpeechLock);
            [synth speakUtterance:utterance];
            started = 1;
        });
        return started;
    }
}

+ (void)interrupt:(uint64_t)nextMinSeq {
    @autoreleasepool {
        // P0-2: Atomically advance gActiveUtteranceSeq first so expired chunks drop in O(1),
        // then serialize AVAudioPlayerNode stop/reset and AVSpeechSynthesizer stop on control queue.
        advanceMinUtteranceSeq(nextMinSeq);
        dispatch_sync(speechOutControlQueue(), ^{
            atomic_store_explicit(&gQueuedBuffers, 0U, memory_order_release);
            atomic_store_explicit(&gRetainedPcmBytes, 0ULL, memory_order_release);

            AVAudioPlayerNode *player = nil;
            AVSpeechSynthesizer *synth = nil;
            os_unfair_lock_lock(&gSpeechLock);
            player = gPlayerNode;
            synth = gAppleSynth;
            os_unfair_lock_unlock(&gSpeechLock);

            if (player) {
                [player stop];
                [player reset];
            }
            if (synth) {
                [synth stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
            }
        });
    }
}

+ (void)stopAndRelease:(uint64_t)nextMinSeq {
    @autoreleasepool {
        // P1-3: CAS-advance to nextMinSeq so repeated stopAndRelease calls are strictly idempotent.
        advanceMinUtteranceSeq(nextMinSeq);
        dispatch_sync(speechOutControlQueue(), ^{
            releasePlaybackObjectsOnQueue();
        });
    }
}

+ (int)isSpeaking {
    // P0-1: Determine AVAudioPlayerNode speaking strictly from queued buffers (never player.isPlaying,
    // which stays YES after buffers drain). Keep gAppleSynth.isSpeaking only for AVSpeechSynthesizer.
    if (atomic_load_explicit(&gQueuedBuffers, memory_order_acquire) > 0U) {
        return 1;
    }
    os_unfair_lock_lock(&gSpeechLock);
    BOOL synthSpeaking = (gAppleSynth != nil && gAppleSynth.isSpeaking);
    os_unfair_lock_unlock(&gSpeechLock);
    return synthSpeaking ? 1 : 0;
}

+ (uint64_t)retainedBytes {
    return atomic_load_explicit(&gRetainedPcmBytes, memory_order_acquire);
}

@end
