//! Zero-dependency native macOS microphone capture (`AVAudioEngine + AVAudioConverter`).
//!
//! Hardware-resamples any input rate/channel layout to **16 kHz / 16-bit LE / mono PCM**,
//! wraps a standard 44-byte RIFF/WAVE header in pure Rust, enforces the 5-minute hard cap,
//! and strictly zeroes/releases all capture handles and audio buffers (`0 B`) on stop/cancel/exit.

use crate::{Result, busy, denied, invalid, unavailable};
use hex_protocol::{ErrorCode, MAX_VOICE_AUDIO_BYTES, MAX_VOICE_DURATION_MS, ProtocolError};
use std::{
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};
use zeroize::Zeroizing;

pub const SAMPLE_RATE_HZ: u32 = 16_000;
pub const CHANNELS: u16 = 1;
pub const BITS_PER_SAMPLE: u16 = 16;
pub const BYTES_PER_SEC: u64 =
    (SAMPLE_RATE_HZ as u64) * (CHANNELS as u64) * ((BITS_PER_SAMPLE / 8) as u64);
pub const MAX_DURATION_MS: u64 = MAX_VOICE_DURATION_MS;
pub const MAX_PCM_BYTES: u64 = (MAX_DURATION_MS / 1_000) * BYTES_PER_SEC;
pub const WAV_HEADER_BYTES: usize = 44;

const DRAIN_CHUNK_BYTES: usize = 32_768;

/// Capture session mode governing Apple `AUVoiceIO` hardware AEC activation.
///
/// - `PushToTalk`: keeps `voiceProcessing = NO` (W34B zero-regression path).
/// - `FullDuplexInterview`: enables `setVoiceProcessingEnabled:YES` ONLY while `[engine stop]`,
///   sharing the same `AVAudioEngine` with `speech_out.m`'s `AVAudioPlayerNode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureMode {
    #[default]
    PushToTalk,
    FullDuplexInterview,
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{extern_class, extern_methods, runtime::NSObject};

    extern_class!(
        // SAFETY: audio.m defines this NSObject subclass with no Rust ivars.
        #[unsafe(super(NSObject))]
        pub(super) struct HexagonAudio;
    );

    impl HexagonAudio {
        extern_methods!(
            // SAFETY: selectors and fixed 32 KiB chunk buffer match audio.m exactly.
            #[unsafe(method(start:))]
            pub(super) fn start(max_pcm_bytes: u64) -> i32;
            #[unsafe(method(start:voiceProcessing:))]
            pub(super) fn start_with_voice_processing(max_pcm_bytes: u64, enable_aec: i32) -> i32;
            #[unsafe(method(voiceProcessingEnabled))]
            pub(super) fn voice_processing_enabled() -> i32;
            #[unsafe(method(isRecording))]
            pub(super) fn is_recording() -> i32;
            #[unsafe(method(capReached))]
            pub(super) fn cap_reached() -> i32;
            #[unsafe(method(currentRms))]
            pub(super) fn current_rms() -> i32;
            #[unsafe(method(pcmByteLength))]
            pub(super) fn pcm_byte_length() -> u64;
            #[unsafe(method(retainedBytes))]
            pub(super) fn retained_bytes() -> u64;
            #[unsafe(method(finishCapture))]
            pub(super) fn finish_capture() -> u64;
            #[unsafe(method(drainChunk:output:))]
            pub(super) fn drain_chunk(offset: u64, out: &mut [u8; 32_768]) -> i32;
            #[unsafe(method(stopHardwareAtCap))]
            pub(super) fn stop_hardware_at_cap();
            #[unsafe(method(stopAll))]
            pub(super) fn stop_all();
        );
    }
}

/// Instantaneous snapshot returned while polling an active capture session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapturePoll {
    pub active: bool,
    pub cap_reached: bool,
    pub rms: u8,
    pub pcm_bytes: u64,
    pub elapsed_ms: u64,
    pub mode: CaptureMode,
}

/// Platform audio capture abstraction enabling deterministic offline tests.
pub trait AudioBackend: Send + Sync {
    fn start(&self, max_pcm_bytes: u64) -> Result<()>;
    fn start_with_mode(&self, max_pcm_bytes: u64, mode: CaptureMode) -> Result<()> {
        let _ = mode;
        self.start(max_pcm_bytes)
    }
    fn is_recording(&self) -> bool;
    fn cap_reached(&self) -> bool;
    fn current_rms(&self) -> u8;
    fn pcm_byte_length(&self) -> u64;
    fn finish_and_drain(&self) -> Result<Zeroizing<Vec<u8>>>;
    fn stop_hardware_at_cap(&self);
    fn stop_all(&self);
    #[cfg(test)]
    fn retained_bytes(&self) -> u64;
}

struct PlatformBackend;

impl AudioBackend for PlatformBackend {
    fn start(&self, max_pcm_bytes: u64) -> Result<()> {
        self.start_with_mode(max_pcm_bytes, CaptureMode::PushToTalk)
    }

    fn start_with_mode(&self, max_pcm_bytes: u64, mode: CaptureMode) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            let enable_aec = i32::from(mode == CaptureMode::FullDuplexInterview);
            let started = if enable_aec == 0 {
                mac::HexagonAudio::start(max_pcm_bytes)
            } else {
                mac::HexagonAudio::start_with_voice_processing(max_pcm_bytes, enable_aec)
            };
            if started == 1
                && (enable_aec == 0 || mac::HexagonAudio::voice_processing_enabled() == 1)
            {
                Ok(())
            } else {
                mac::HexagonAudio::stop_all();
                Err(unavailable())
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (max_pcm_bytes, mode);
            Err(ProtocolError::new(
                ErrorCode::Unsupported,
                "Native microphone capture is supported on macOS only",
            ))
        }
    }

    fn is_recording(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            mac::HexagonAudio::is_recording() == 1
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn cap_reached(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            mac::HexagonAudio::cap_reached() == 1
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn current_rms(&self) -> u8 {
        #[cfg(target_os = "macos")]
        {
            let raw = mac::HexagonAudio::current_rms();
            u8::try_from(raw.clamp(0, 255)).unwrap_or(0)
        }
        #[cfg(not(target_os = "macos"))]
        {
            0
        }
    }

    fn pcm_byte_length(&self) -> u64 {
        #[cfg(target_os = "macos")]
        {
            mac::HexagonAudio::pcm_byte_length()
        }
        #[cfg(not(target_os = "macos"))]
        {
            0
        }
    }

    fn finish_and_drain(&self) -> Result<Zeroizing<Vec<u8>>> {
        #[cfg(target_os = "macos")]
        {
            let total = mac::HexagonAudio::finish_capture();
            if total == 0 || total > MAX_PCM_BYTES {
                mac::HexagonAudio::stop_all();
                return Err(invalid());
            }
            let total_usize = usize::try_from(total).map_err(|_| {
                mac::HexagonAudio::stop_all();
                invalid()
            })?;
            let mut pcm = Zeroizing::new(Vec::with_capacity(total_usize));
            let mut chunk = Zeroizing::new([0u8; DRAIN_CHUNK_BYTES]);
            let mut offset = 0u64;
            while offset < total {
                let copied = mac::HexagonAudio::drain_chunk(offset, &mut chunk);
                if copied <= 0 {
                    mac::HexagonAudio::stop_all();
                    return Err(unavailable());
                }
                let count = usize::try_from(copied).map_err(|_| {
                    mac::HexagonAudio::stop_all();
                    unavailable()
                })?;
                let slice = chunk.get(..count).ok_or_else(|| {
                    mac::HexagonAudio::stop_all();
                    unavailable()
                })?;
                pcm.extend_from_slice(slice);
                offset = offset.saturating_add(count as u64);
            }
            // Guarantee zero retained bytes in ObjC even on unexpected length skew.
            if mac::HexagonAudio::retained_bytes() != 0 {
                mac::HexagonAudio::stop_all();
            }
            Ok(pcm)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(ProtocolError::new(
                ErrorCode::Unsupported,
                "Native microphone capture is supported on macOS only",
            ))
        }
    }

    fn stop_hardware_at_cap(&self) {
        #[cfg(target_os = "macos")]
        mac::HexagonAudio::stop_hardware_at_cap();
    }

    fn stop_all(&self) {
        #[cfg(target_os = "macos")]
        mac::HexagonAudio::stop_all();
    }

    #[cfg(test)]
    fn retained_bytes(&self) -> u64 {
        #[cfg(target_os = "macos")]
        {
            mac::HexagonAudio::retained_bytes()
        }
        #[cfg(not(target_os = "macos"))]
        {
            0
        }
    }
}

/// Computes duration in milliseconds for 16 kHz / 16-bit mono PCM byte length.
#[must_use]
pub const fn pcm_duration_ms(pcm_bytes: u64) -> u64 {
    pcm_bytes.saturating_mul(1_000) / BYTES_PER_SEC
}

/// Wraps raw 16 kHz / 16-bit LE mono PCM bytes into a standard 44-byte RIFF/WAVE payload.
pub fn encode_wav(pcm: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let pcm_len = pcm.len() as u64;
    if pcm.is_empty()
        || !pcm.len().is_multiple_of(2)
        || pcm_len > MAX_PCM_BYTES
        || pcm_len.saturating_add(WAV_HEADER_BYTES as u64) > MAX_VOICE_AUDIO_BYTES
    {
        return Err(invalid());
    }
    let data_len = u32::try_from(pcm.len()).map_err(|_| invalid())?;
    let riff_len = 36u32.checked_add(data_len).ok_or_else(invalid)?;
    let byte_rate = u32::try_from(BYTES_PER_SEC).map_err(|_| invalid())?;
    let block_align = CHANNELS.saturating_mul(BITS_PER_SAMPLE / 8);

    let mut out = Zeroizing::new(Vec::with_capacity(WAV_HEADER_BYTES + pcm.len()));
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&CHANNELS.to_le_bytes());
    out.extend_from_slice(&SAMPLE_RATE_HZ.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    Ok(out)
}

struct ActiveCapture {
    page: u64,
    generation: u64,
    mode: CaptureMode,
    started_at: Instant,
}

/// Thread-safe capture lifecycle coordinator ensuring single active mic session and 0 B teardown.
pub struct AudioController {
    backend: Arc<dyn AudioBackend>,
    state: Mutex<(u64, Option<ActiveCapture>)>,
}

impl AudioController {
    pub fn new(backend: Arc<dyn AudioBackend>) -> Self {
        Self {
            backend,
            state: Mutex::new((0, None)),
        }
    }

    pub fn start(&self, page: u64) -> Result<u64> {
        self.start_with_mode(page, CaptureMode::PushToTalk)
    }

    pub fn start_with_mode(&self, page: u64, mode: CaptureMode) -> Result<u64> {
        let mut guard = self.state.lock().map_err(|_| unavailable())?;
        if guard.1.is_some() {
            return Err(busy());
        }
        self.backend.start_with_mode(MAX_PCM_BYTES, mode)?;
        guard.0 = guard.0.saturating_add(1);
        let generation = guard.0;
        guard.1 = Some(ActiveCapture {
            page,
            generation,
            mode,
            started_at: Instant::now(),
        });
        Ok(generation)
    }

    /// Strict stop-before-switch AEC transition: always tears down any active engine before
    /// starting capture in `next_mode` so `setVoiceProcessingEnabled` never toggles on a live graph.
    #[cfg(test)]
    pub fn switch_mode(&self, page: u64, next_mode: CaptureMode) -> Result<u64> {
        let mut guard = self.state.lock().map_err(|_| unavailable())?;
        if let Some(active) = guard.1.as_ref()
            && active.page != page
        {
            self.backend.stop_all();
            guard.1 = None;
            return Err(denied());
        }
        if guard.1.is_some() {
            self.backend.stop_all();
            guard.1 = None;
        }
        self.backend.start_with_mode(MAX_PCM_BYTES, next_mode)?;
        guard.0 = guard.0.saturating_add(1);
        let generation = guard.0;
        guard.1 = Some(ActiveCapture {
            page,
            generation,
            mode: next_mode,
            started_at: Instant::now(),
        });
        Ok(generation)
    }

    #[cfg(test)]
    pub fn active_mode(&self) -> Option<CaptureMode> {
        self.state.lock().ok()?.1.as_ref().map(|a| a.mode)
    }

    pub fn poll(&self, page: u64, generation: u64) -> Option<CapturePoll> {
        let guard = self.state.lock().ok()?;
        let active = guard.1.as_ref()?;
        if active.page != page || active.generation != generation {
            return None;
        }
        let pcm_bytes = self.backend.pcm_byte_length().min(MAX_PCM_BYTES);
        let wall_ms =
            u64::try_from(active.started_at.elapsed().as_millis()).unwrap_or(MAX_DURATION_MS);
        let elapsed_ms = wall_ms.max(pcm_duration_ms(pcm_bytes)).min(MAX_DURATION_MS);
        let cap_reached = self.backend.cap_reached()
            || pcm_bytes >= MAX_PCM_BYTES
            || elapsed_ms >= MAX_DURATION_MS;
        let recording = self.backend.is_recording() && !cap_reached;
        Some(CapturePoll {
            active: recording,
            cap_reached,
            rms: if recording {
                self.backend.current_rms()
            } else {
                0
            },
            pcm_bytes,
            elapsed_ms,
            mode: active.mode,
        })
    }

    /// Stops capture for `page` and encodes PCM into a zeroizing WAV buffer, releasing backend to 0 B.
    pub fn stop_and_take_wav(&self, page: u64) -> Result<Zeroizing<Vec<u8>>> {
        let mut guard = self.state.lock().map_err(|_| unavailable())?;
        let Some(active) = guard.1.as_ref() else {
            return Err(ProtocolError::new(
                ErrorCode::NotFound,
                "No active voice capture session",
            ));
        };
        if active.page != page {
            self.backend.stop_all();
            guard.1 = None;
            return Err(denied());
        }
        guard.1 = None;
        let pcm = self.backend.finish_and_drain()?;
        encode_wav(&pcm)
    }

    /// Stops hardware microphone capture at the 5-min wall-clock cap while preserving buffered PCM.
    pub fn stop_hardware_at_cap(&self, page: u64, generation: u64) {
        let guard = match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard
            .1
            .as_ref()
            .is_some_and(|a| a.page == page && a.generation == generation)
        {
            self.backend.stop_hardware_at_cap();
        }
    }

    /// Unconditionally stops capture, destroys OS audio handles, and wipes buffers to 0 B.
    pub fn stop_all(&self) {
        let mut guard = match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.0 = guard.0.saturating_add(1);
        guard.1 = None;
        self.backend.stop_all();
    }

    #[cfg(test)]
    pub fn retained_bytes(&self) -> u64 {
        self.backend.retained_bytes()
    }
}

fn global() -> &'static AudioController {
    static AUDIO: OnceLock<AudioController> = OnceLock::new();
    AUDIO.get_or_init(|| AudioController::new(Arc::new(PlatformBackend)))
}

pub fn start(page: u64) -> Result<u64> {
    global().start(page)
}

pub fn start_with_mode(page: u64, mode: CaptureMode) -> Result<u64> {
    global().start_with_mode(page, mode)
}

pub fn poll(page: u64, generation: u64) -> Option<CapturePoll> {
    global().poll(page, generation)
}

pub fn stop_and_take_wav(page: u64) -> Result<Zeroizing<Vec<u8>>> {
    global().stop_and_take_wav(page)
}

pub fn stop_hardware_at_cap(page: u64, generation: u64) {
    global().stop_hardware_at_cap(page, generation);
}

pub fn stop_all() {
    global().stop_all();
}
