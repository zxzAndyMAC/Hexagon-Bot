#![forbid(unsafe_code)]

//! The host classifies each turn (including every tool step). Only L3 can take the overlay.

use crate::{L3Volatile, SecretRedactor, privacy_shield::is_zero_width_or_bidi};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnIntent {
    Chat,
    Interview,
    CodeEdit,
    ToolLoop,
    Commit,
    ErrorDiagnosis,
    QaReport,
    LookAround,
    PeerReview,
    GuardianTriage,
    BackgroundUtility,
}

impl TurnIntent {
    pub const fn allows_persona(self) -> bool {
        matches!(self, Self::Chat | Self::Interview)
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct PersonaOverlaySpec {
    pub enabled: bool,
    pub calm_mode: bool,
    pub style_markdown: String,
    pub speech_rate: i16,
    pub emotion_scale_tenths: u8,
    pub context_texts: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TtsStyle<'a> {
    pub speech_rate: i16,
    pub emotion_scale_tenths: u8,
    pub context_texts: Vec<&'a str>,
}

pub struct PersonaGate;

/// A decision for one turn. Neither a raw overlay nor a default can stand in for it.
///
/// ```compile_fail
/// use hex_core::persona_gate::GatedPersona;
/// let _ = GatedPersona { overlay: None };
/// ```
/// ```compile_fail
/// use hex_core::persona_gate::GatedPersona;
/// let _: GatedPersona<'_> = Default::default();
/// ```
pub struct GatedPersona<'a> {
    overlay: Option<&'a PersonaOverlaySpec>,
}

pub(crate) fn hidden(c: char) -> bool {
    is_zero_width_or_bidi(c)
        || matches!(c, '\u{2061}'..='\u{2065}')
        || (c.is_control() && !c.is_whitespace())
}

fn clean(text: &str) -> bool {
    let redactor = SecretRedactor::new();
    redactor.inspect(text).is_ok()
        && (!text.contains(hidden) || redactor.inspect(&text.replace(hidden, "")).is_ok())
}

fn nonblank(text: &str) -> Option<&str> {
    let text = text.trim_matches(|c: char| c.is_whitespace() || hidden(c));
    (!text.is_empty()).then_some(text)
}

impl PersonaGate {
    pub fn evaluate(intent: TurnIntent, overlay: Option<&PersonaOverlaySpec>) -> GatedPersona<'_> {
        let overlay = overlay.filter(|spec| {
            intent.allows_persona()
                && spec.enabled
                && !spec.calm_mode
                && spec.style_markdown.len() <= 1024
                && clean(&spec.style_markdown)
        });
        GatedPersona { overlay }
    }
}

impl<'a> GatedPersona<'a> {
    pub fn injected_tail(&self) -> Option<&'a str> {
        nonblank(&self.overlay?.style_markdown)
    }

    pub fn append_to_l3(&self, tail: &mut L3Volatile) {
        if let Some(style) = self.injected_tail() {
            tail.current_user_input
                .push_str("\n[communication_style]\n");
            tail.current_user_input.push_str(style);
        }
    }

    pub fn tts_style(&self) -> TtsStyle<'a> {
        let Some(spec) = self.overlay else {
            return TtsStyle {
                speech_rate: 0,
                emotion_scale_tenths: 10,
                context_texts: Vec::new(),
            };
        };
        let mut context_texts: Vec<_> = spec
            .context_texts
            .iter()
            .filter(|text| text.len() <= 160 && clean(text))
            .filter_map(|text| nonblank(text))
            .take(2)
            .collect();
        // A provider can read neighbouring hints as a single phrase.
        if context_texts.len() == 2
            && ["", " "]
                .into_iter()
                .any(|sep| !clean(&context_texts.join(sep)))
        {
            context_texts.clear();
        }
        TtsStyle {
            speech_rate: spec.speech_rate.clamp(-50, 100),
            emotion_scale_tenths: spec.emotion_scale_tenths.clamp(10, 15),
            context_texts,
        }
    }
}
