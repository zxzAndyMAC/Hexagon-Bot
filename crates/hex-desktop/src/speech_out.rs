//! Zero-JS-audio native macOS TTS playback (`speech_out.m` / `AVAudioPlayerNode`).
//! Private UDS `VoiceSynthChunk` -> native audio; WebView sees only `< 256 B` metadata events.

pub use crate::voice::{VoiceTtsPlaybackState, VoiceTtsStateEvent};
use crate::{Result, invalid, unavailable};
use hex_protocol::{
    BARGE_IN_SHIELD_MS, MAX_VOICE_SYNTH_BASE64_BYTES, MAX_VOICE_SYNTH_PCM_BYTES,
    SPEECH_OUT_IDLE_STOP_SECS, SafeU64, SpeechDiagnosticCode, VoiceSynthChunk,
};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

pub const IDLE_STOP_TIMEOUT: Duration = Duration::from_secs(SPEECH_OUT_IDLE_STOP_SECS);
#[cfg(target_os = "macos")]
const MAX_LOCAL_FALLBACK_TEXT_BYTES: usize = 4_096;

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{extern_class, extern_methods, runtime::NSObject};
    pub(super) type PcmChunk = [u8; 24_576];
    pub(super) type TextBuffer = [u8; 4_096];
    extern_class!(
        // SAFETY: speech_out.m defines this NSObject subclass with no Rust ivars.
        #[unsafe(super(NSObject))]
        pub(super) struct HexagonSpeechOut;
    );
    impl HexagonSpeechOut {
        extern_methods!(
            // SAFETY: selectors and fixed chunk/text arrays match speech_out.m exactly.
            #[unsafe(method(beginUtterance:sampleRate:))]
            pub(super) fn begin_utterance(seq: u64, rate: u32) -> i32;
            #[unsafe(method(enqueuePcm:chunk:length:))]
            pub(super) fn enqueue_pcm(seq: u64, chunk: &PcmChunk, len: u32) -> i32;
            #[unsafe(method(speakLocalFallback:text:length:))]
            pub(super) fn speak_local_fallback(seq: u64, text: &TextBuffer, len: u32) -> i32;
            #[unsafe(method(interrupt:))]
            pub(super) fn interrupt(next_min_seq: u64);
            #[unsafe(method(stopAndRelease:))]
            pub(super) fn stop_and_release(next_min_seq: u64);
            #[unsafe(method(isSpeaking))]
            pub(super) fn is_speaking() -> i32;
            #[unsafe(method(retainedBytes))]
            pub(super) fn retained_bytes() -> u64;
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReapStep {
    Continue,
    Exit(Option<VoiceTtsStateEvent>),
}

pub trait SpeechOutBackend: Send + Sync {
    fn begin_utterance(&self, utterance_seq: u64, sample_rate_hz: u32) -> Result<()>;
    fn enqueue_pcm(&self, utterance_seq: u64, pcm_le16: &[u8]) -> Result<bool>;
    fn speak_local_fallback(&self, utterance_seq: u64, text: &str) -> Result<()>;
    fn interrupt(&self, next_min_seq: u64);
    fn stop_and_release(&self, next_min_seq: u64);
    fn is_speaking(&self) -> bool;
    fn retained_bytes(&self) -> u64;
}

struct PlatformSpeechOut;

#[cfg(target_os = "macos")]
fn copy_fixed<const N: usize>(src: &[u8]) -> Result<(Zeroizing<[u8; N]>, u32)> {
    if src.is_empty() || src.len() > N {
        return Err(invalid());
    }
    let mut fixed = Zeroizing::new([0u8; N]);
    fixed[..src.len()].copy_from_slice(src);
    Ok((fixed, u32::try_from(src.len()).map_err(|_| invalid())?))
}

#[cfg(target_os = "macos")]
impl SpeechOutBackend for PlatformSpeechOut {
    fn begin_utterance(&self, seq: u64, rate: u32) -> Result<()> {
        (mac::HexagonSpeechOut::begin_utterance(seq, rate) == 1)
            .then_some(())
            .ok_or_else(unavailable)
    }
    fn enqueue_pcm(&self, seq: u64, pcm: &[u8]) -> Result<bool> {
        if !pcm.len().is_multiple_of(2) {
            return Err(invalid());
        }
        let (fixed, len) = copy_fixed::<MAX_VOICE_SYNTH_PCM_BYTES>(pcm)?;
        Ok(mac::HexagonSpeechOut::enqueue_pcm(seq, &fixed, len) == 1)
    }
    fn speak_local_fallback(&self, seq: u64, text: &str) -> Result<()> {
        let (buf, len) = copy_fixed::<MAX_LOCAL_FALLBACK_TEXT_BYTES>(text.as_bytes())?;
        (mac::HexagonSpeechOut::speak_local_fallback(seq, &buf, len) == 1)
            .then_some(())
            .ok_or_else(unavailable)
    }
    fn interrupt(&self, next_min_seq: u64) {
        mac::HexagonSpeechOut::interrupt(next_min_seq);
    }
    fn stop_and_release(&self, next_min_seq: u64) {
        mac::HexagonSpeechOut::stop_and_release(next_min_seq);
    }
    fn is_speaking(&self) -> bool {
        mac::HexagonSpeechOut::is_speaking() == 1
    }
    fn retained_bytes(&self) -> u64 {
        mac::HexagonSpeechOut::retained_bytes()
    }
}

#[cfg(not(target_os = "macos"))]
impl SpeechOutBackend for PlatformSpeechOut {
    fn begin_utterance(&self, _: u64, _: u32) -> Result<()> {
        Err(hex_protocol::ProtocolError::new(
            hex_protocol::ErrorCode::Unsupported,
            "Native speech playback is supported on macOS only",
        ))
    }
    fn enqueue_pcm(&self, _: u64, _: &[u8]) -> Result<bool> {
        self.begin_utterance(0, 0).map(|()| false)
    }
    fn speak_local_fallback(&self, _: u64, _: &str) -> Result<()> {
        self.begin_utterance(0, 0)
    }
    fn interrupt(&self, _: u64) {}
    fn stop_and_release(&self, _: u64) {}
    fn is_speaking(&self) -> bool {
        false
    }
    fn retained_bytes(&self) -> u64 {
        0
    }
}

fn decode_pcm_chunk(base64: &str, expected_len: usize) -> Result<Zeroizing<Vec<u8>>> {
    if expected_len == 0 {
        return base64
            .is_empty()
            .then(|| Zeroizing::new(Vec::new()))
            .ok_or_else(invalid);
    }
    if expected_len > MAX_VOICE_SYNTH_PCM_BYTES
        || !expected_len.is_multiple_of(2)
        || base64.len() > MAX_VOICE_SYNTH_BASE64_BYTES
    {
        return Err(invalid());
    }
    let out = Zeroizing::new(crate::invoke::decode_base64_strict(base64)?);
    (out.len() == expected_len)
        .then_some(out)
        .ok_or_else(invalid)
}

fn pcm_bytes_to_ms(bytes: u64, sample_rate_hz: u32) -> u32 {
    bytes
        .saturating_mul(1_000)
        .checked_div((sample_rate_hz as u64).saturating_mul(2))
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32
}

#[derive(Default)]
struct InnerState {
    session_id: Option<String>,
    active_seq: u64,
    min_seq: u64,
    started_at: Option<Instant>,
    last_at: Option<Instant>,
    speaking: bool,
    allocated: bool,
    reaper_gen: u64,
    reaper_active: Option<u64>,
}
impl InnerState {
    fn start(&mut self, sid: &str, seq: u64, now: Instant) {
        self.session_id = Some(sid.to_owned());
        self.active_seq = seq;
        (self.started_at, self.last_at, self.allocated) = (Some(now), Some(now), true);
    }
    fn auto_barge_in_ok(&self, now: Instant) -> bool {
        self.speaking
            && self.started_at.is_some_and(|s| {
                now.saturating_duration_since(s).as_millis() >= u128::from(BARGE_IN_SHIELD_MS)
            })
    }
    fn clear_released(&mut self) {
        (self.speaking, self.allocated, self.started_at, self.last_at) = (false, false, None, None);
    }
}

pub struct SpeechOutController {
    backend: Arc<dyn SpeechOutBackend>,
    state: Mutex<InnerState>,
}

impl SpeechOutController {
    pub fn new(backend: Arc<dyn SpeechOutBackend>) -> Self {
        Self {
            backend,
            state: Mutex::new(InnerState::default()),
        }
    }

    pub fn ingest_chunk(
        &self,
        chunk: &VoiceSynthChunk,
        now: Instant,
    ) -> Result<Option<VoiceTtsStateEvent>> {
        if !chunk.validate_bounds() {
            return Err(invalid());
        }
        let pcm = decode_pcm_chunk(&chunk.pcm_base64, chunk.pcm_byte_len as usize)?;
        let seq = chunk.utterance_seq.get();
        let mut g = self.state.lock().map_err(|_| unavailable())?;
        if seq < g.min_seq || seq < g.active_seq {
            return Ok(None);
        }
        if seq > g.active_seq || !g.allocated || g.started_at.is_none() {
            self.backend.begin_utterance(seq, chunk.sample_rate_hz)?;
            g.start(&chunk.session_id, seq, now);
        }
        if !pcm.is_empty() && !self.backend.enqueue_pcm(seq, &pcm)? {
            return Ok(None);
        }
        g.last_at = Some(now);
        g.speaking = !chunk.is_final || self.backend.is_speaking();
        let st = match chunk.diagnostic_code {
            Some(c)
                if !matches!(
                    c,
                    SpeechDiagnosticCode::Ok | SpeechDiagnosticCode::LocalFallbackActive
                ) =>
            {
                VoiceTtsPlaybackState::Error
            }
            _ if chunk.is_final => VoiceTtsPlaybackState::Completed,
            _ => VoiceTtsPlaybackState::Playing,
        };
        let ms = pcm_bytes_to_ms(self.backend.retained_bytes(), chunk.sample_rate_hz);
        VoiceTtsStateEvent::validated(
            &chunk.session_id,
            chunk.utterance_seq,
            st,
            g.speaking,
            ms,
            chunk.diagnostic_code,
        )
        .map(Some)
    }

    pub fn interrupt(
        &self,
        sid: &str,
        seq: u64,
        manual: bool,
        now: Instant,
    ) -> Result<Option<VoiceTtsStateEvent>> {
        let mut g = self.state.lock().map_err(|_| unavailable())?;
        if !manual && !g.auto_barge_in_ok(now) {
            return Ok(None);
        }
        let next_min = if g.speaking {
            g.active_seq.max(seq).saturating_add(1)
        } else {
            seq.saturating_add(1)
        };
        g.min_seq = g.min_seq.max(next_min);
        (g.speaking, g.started_at, g.last_at) = (false, None, Some(now));
        self.backend.interrupt(g.min_seq);
        let safe = SafeU64::new(seq).map_err(|_| invalid())?;
        VoiceTtsStateEvent::validated(
            sid,
            safe,
            VoiceTtsPlaybackState::Interrupted,
            false,
            0,
            None,
        )
        .map(Some)
    }

    pub fn auto_barge_in(&self, now: Instant) -> Option<VoiceTtsStateEvent> {
        let (sid, seq) = {
            let g = self.state.lock().ok()?;
            g.speaking
                .then(|| Some((g.session_id.clone()?, g.active_seq)))
                .flatten()?
        };
        self.interrupt(&sid, seq, false, now).ok().flatten()
    }

    pub fn speak_local_fallback(
        &self,
        sid: &str,
        seq: SafeU64,
        text: &str,
        now: Instant,
    ) -> Result<VoiceTtsStateEvent> {
        let mut g = self.state.lock().map_err(|_| unavailable())?;
        if seq.get() < g.min_seq {
            return Err(invalid());
        }
        self.backend.speak_local_fallback(seq.get(), text)?;
        g.start(sid, seq.get(), now);
        g.speaking = true;
        VoiceTtsStateEvent::validated(
            sid,
            seq,
            VoiceTtsPlaybackState::FallbackLocal,
            true,
            0,
            Some(SpeechDiagnosticCode::LocalFallbackActive),
        )
    }

    fn reap_locked(&self, g: &mut InnerState, now: Instant) -> Option<VoiceTtsStateEvent> {
        if !g.allocated {
            return None;
        }
        if self.backend.is_speaking() {
            (g.speaking, g.last_at) = (true, Some(now));
            return None;
        }
        g.speaking = false;
        if !g
            .last_at
            .is_some_and(|t| now.saturating_duration_since(t) >= IDLE_STOP_TIMEOUT)
        {
            return None;
        }
        g.min_seq = g.min_seq.max(g.active_seq.saturating_add(1));
        self.backend.stop_and_release(g.min_seq);
        let sid = g.session_id.clone().unwrap_or_default();
        let seq = SafeU64::new(g.active_seq).unwrap_or(SafeU64::ZERO);
        g.clear_released();
        VoiceTtsStateEvent::validated(&sid, seq, VoiceTtsPlaybackState::Idle, false, 0, None).ok()
    }

    pub fn try_claim_reaper(&self) -> Option<u64> {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if g.allocated && g.reaper_active.is_none() {
            g.reaper_gen = g.reaper_gen.saturating_add(1);
            g.reaper_active = Some(g.reaper_gen);
            Some(g.reaper_gen)
        } else {
            None
        }
    }

    pub fn reap_step(&self, generation: u64, now: Instant) -> ReapStep {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if g.reaper_active != Some(generation) {
            return ReapStep::Exit(None);
        }
        let ev = self.reap_locked(&mut g, now);
        if !g.allocated {
            g.reaper_active = None;
            ReapStep::Exit(ev)
        } else {
            ReapStep::Continue
        }
    }

    pub fn release_reaper(&self, generation: u64) {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if g.reaper_active == Some(generation) {
            g.reaper_active = None;
        }
    }

    pub fn stop_all(&self) {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if g.allocated || g.speaking {
            g.min_seq = g.min_seq.max(g.active_seq.saturating_add(1));
            g.clear_released();
            self.backend.stop_and_release(g.min_seq);
        }
    }

    #[cfg(test)]
    pub fn reap_if_idle(&self, now: Instant) -> Option<VoiceTtsStateEvent> {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        self.reap_locked(&mut g, now)
    }
    #[cfg(test)]
    pub fn auto_barge_in_allowed(&self, now: Instant) -> bool {
        self.state.lock().is_ok_and(|g| g.auto_barge_in_ok(now))
    }
    #[cfg(test)]
    pub fn retained_bytes(&self) -> u64 {
        self.backend.retained_bytes()
    }
    #[cfg(test)]
    pub fn reaper_active(&self) -> bool {
        self.state.lock().is_ok_and(|g| g.reaper_active.is_some())
    }
}

pub fn global() -> &'static SpeechOutController {
    static SPEECH_OUT: OnceLock<SpeechOutController> = OnceLock::new();
    SPEECH_OUT.get_or_init(|| SpeechOutController::new(Arc::new(PlatformSpeechOut)))
}
