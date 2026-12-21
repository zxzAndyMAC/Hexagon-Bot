//! Pure-core boundaries. The host separately assembles StructuredPrompt and commits offers.

use hex_core::hiring_fsm::{
    HiringEffect::{Applied, Replay},
    HiringError::{self, Conflict, QuotaExhausted, ValidationFailed},
    HiringEvent::{self, *},
    HiringFsm,
    HiringState::*,
    MAX_HIRING_SWAPS, MAX_INTERVIEW_TURNS, MAX_NEGATIVE_TAGS, Offer, PreStudyCapsule,
    PreStudyStatus::{self, *},
    recover_after_restart,
};
use hex_core::persona_gate::{GatedPersona, PersonaGate, PersonaOverlaySpec, TurnIntent::*};
use hex_core::speech_chunker::{SentenceChunker, SpeechLanguage};
use hex_core::{
    AppendOnlyEntry, BotId, DeterministicIdGen, L0Frozen, L1VersionedMemory, L2AppendOnly,
    L3Volatile, PromptEnvelope, PromptEnvelopeError, Revision, SecretRedactor, Seq, Soul,
    TimestampMs, UuidV7, WorkspaceScopeId, sha256,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed};

fn fixed(seed: u64) -> Config {
    Config {
        cases: 256,
        failure_persistence: None,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        ..Config::default()
    }
}

fn overlay(style: &str) -> PersonaOverlaySpec {
    PersonaOverlaySpec {
        enabled: true,
        calm_mode: false,
        style_markdown: style.into(),
        emotion_scale_tenths: 14,
        speech_rate: 12,
        context_texts: vec!["自然".into()],
    }
}

fn prompt(work: &str, gated: &GatedPersona<'_>) -> Result<PromptEnvelope, PromptEnvelopeError> {
    let now = TimestampMs::new(35);
    let soul = Soul::new(work, now);
    let l0 = L0Frozen::new(
        soul.soul_rev,
        soul.markdown,
        vec![("read".into(), sha256(b"tool"))],
    );
    let l1 = L1VersionedMemory::new(None, vec![], "team conventions");
    let mut l2 = L2AppendOnly::new(None);
    l2.append_entry(AppendOnlyEntry {
        seq: Seq::new(1),
        content_digest: sha256(b"history"),
        rendered_text: "history".into(),
    })?;
    let mut l3 = L3Volatile {
        observed_at: now,
        git_dirty_summary: None,
        quota_warning: None,
        current_user_input: "next".into(),
        citations: vec![],
    };
    gated.append_to_l3(&mut l3);
    PromptEnvelope::new(l0, l1, l2, l3)
}

fn assert_neutral(gated: &GatedPersona<'_>) {
    assert_eq!(gated.injected_tail(), None);
    let style = gated.tts_style();
    assert_eq!((style.emotion_scale_tenths, style.speech_rate), (10, 0));
    assert!(style.context_texts.is_empty());
}

proptest! {
    #![proptest_config(fixed(350_001))]
    #[test]
    fn engineering_prompt_is_byte_identical(
        style in any::<String>(), work in any::<String>(),
        rate in any::<i16>(), scale in any::<u8>(),
    ) {
        let mut spec = overlay(&style);
        spec.speech_rate = rate;
        spec.emotion_scale_tenths = scale;
        let baseline = prompt(&work, &PersonaGate::evaluate(Chat, None))
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        for intent in [
            CodeEdit, ToolLoop, Commit, ErrorDiagnosis, QaReport, LookAround, PeerReview,
            GuardianTriage, BackgroundUtility,
        ] {
            for enabled in [false, true] {
                spec.enabled = enabled;
                let gated = PersonaGate::evaluate(intent, Some(&spec));
                assert_neutral(&gated);
                let assembled = prompt(&work, &gated)
                    .map_err(|e| TestCaseError::fail(e.to_string()))?;
                prop_assert_eq!(assembled.cache_key(), baseline.cache_key());
                prop_assert_eq!(&assembled, &baseline);
            }
        }
    }
}

proptest! {
    #![proptest_config(fixed(350_002))]
    #[test]
    fn conversational_voice_is_bounded(
        rate in any::<i16>(), scale in any::<u8>(),
        hints in prop::collection::vec(any::<String>(), 0..6),
        size in 1usize..=1024,
    ) {
        let text = "a".repeat(size);
        let mut spec = overlay(&text);
        spec.speech_rate = rate;
        spec.emotion_scale_tenths = scale;
        spec.context_texts = hints;
        for intent in [Chat, Interview] {
            let gated = PersonaGate::evaluate(intent, Some(&spec));
            prop_assert_eq!(gated.injected_tail(), Some(text.as_str()));
            let voice = gated.tts_style();
            prop_assert_eq!(voice.speech_rate, rate.clamp(-50, 100));
            prop_assert_eq!(voice.emotion_scale_tenths, scale.clamp(10, 15));
            prop_assert!(voice.context_texts.len() <= 2);
            for hint in voice.context_texts {
                prop_assert!(!hint.trim().is_empty() && hint.len() <= 160);
                prop_assert!(SecretRedactor::new().inspect(hint).is_ok());
            }
            spec.calm_mode = true;
            assert_neutral(&PersonaGate::evaluate(intent, Some(&spec)));
            spec.calm_mode = false;
            for blocked in [format!("sk-synthetic{text}"), format!("{text}{}", " ".repeat(1024))] {
                assert_neutral(&PersonaGate::evaluate(intent, Some(&overlay(&blocked))));
            }
        }
    }
}

#[test]
fn conversational_tail_is_the_only_change() -> Result<(), PromptEnvelopeError> {
    let mut spec = overlay("  concise  ");
    let limit = "🙂".repeat(40);
    spec.context_texts = vec![
        "sk-synthetic".into(),
        "🙂".repeat(41),
        limit.clone(),
        " calm ".into(),
        "third".into(),
    ];
    for intent in [Chat, Interview] {
        let missing = PersonaGate::evaluate(intent, None);
        assert_neutral(&missing);
        let plain = prompt("engineer", &missing)?;
        let gated = PersonaGate::evaluate(intent, Some(&spec));
        assert_eq!(gated.tts_style().context_texts, [limit.as_str(), "calm"]);
        let styled = prompt("engineer", &gated)?;
        assert_eq!(plain.l0(), styled.l0());
        assert_eq!(plain.l1(), styled.l1());
        assert_eq!(plain.l2(), styled.l2());
        assert_eq!(plain.cache_key(), styled.cache_key());
        assert_ne!(
            plain.l0().digest(),
            prompt("reviewer", &gated)?.l0().digest()
        );
        assert_eq!(plain.l3().current_user_input, "next");
        assert_eq!(
            styled.l3().current_user_input,
            "next\n[communication_style]\nconcise"
        );
        for (enabled, calm) in [(false, false), (true, true)] {
            spec.enabled = enabled;
            spec.calm_mode = calm;
            let blocked = PersonaGate::evaluate(intent, Some(&spec));
            assert_neutral(&blocked);
            assert_eq!(prompt("engineer", &blocked)?, plain);
        }
        spec.calm_mode = false;
        let limit_style = overlay(&"🙂".repeat(256));
        let exact = PersonaGate::evaluate(intent, Some(&limit_style));
        assert_eq!(exact.injected_tail().map(str::len), Some(1024));
        for bad in [
            "sk-synthetic",
            &"🙂".repeat(257),
            &format!(" {}", "x".repeat(1024)),
        ] {
            assert_neutral(&PersonaGate::evaluate(intent, Some(&overlay(bad))));
        }
    }
    spec.context_texts = vec!["sk-".into(), "synthetic".into()];
    assert!(
        PersonaGate::evaluate(Chat, Some(&spec))
            .tts_style()
            .context_texts
            .is_empty()
    );
    Ok(())
}

#[test]
fn voice_only_overlays_leave_the_entire_prompt_alone() -> Result<(), PromptEnvelopeError> {
    for intent in [Chat, Interview] {
        let baseline = prompt("engineer", &PersonaGate::evaluate(intent, None))?;
        for style in ["", " \n\t", "\u{200b}\u{2066} "] {
            let mut spec = overlay(style);
            spec.speech_rate = 101;
            spec.emotion_scale_tenths = 20;
            spec.context_texts = vec![" ".into(), "\u{200b}".into(), " clear ".into()];
            let gate = PersonaGate::evaluate(intent, Some(&spec));
            assert_eq!(gate.injected_tail(), None);
            assert_eq!(prompt("engineer", &gate)?, baseline);
            let voice = gate.tts_style();
            assert_eq!((voice.speech_rate, voice.emotion_scale_tenths), (100, 15));
            assert_eq!(voice.context_texts, ["clear"]);
            for blocked in [
                CodeEdit,
                ToolLoop,
                Commit,
                ErrorDiagnosis,
                QaReport,
                LookAround,
                PeerReview,
                GuardianTriage,
                BackgroundUtility,
            ] {
                let gated = PersonaGate::evaluate(blocked, Some(&spec));
                assert_neutral(&gated);
                assert_eq!(prompt("engineer", &gated)?, baseline);
            }
            spec.calm_mode = true;
            assert_neutral(&PersonaGate::evaluate(intent, Some(&spec)));
            spec.calm_mode = false;
            spec.enabled = false;
            assert_neutral(&PersonaGate::evaluate(intent, Some(&spec)));
        }
    }
    Ok(())
}

#[test]
fn hidden_controls_cannot_mask_a_style_or_joined_hint() {
    for intent in [Chat, Interview] {
        for hidden in ['\u{200b}', '\u{061c}', '\u{202e}', '\u{2066}', '\0'] {
            let masked = format!("s{hidden}k-synthetic");
            assert_neutral(&PersonaGate::evaluate(intent, Some(&overlay(&masked))));
            let mut spec = overlay("warm");
            spec.context_texts = vec![masked, "calm".into()];
            let gate = PersonaGate::evaluate(intent, Some(&spec));
            assert_eq!(gate.injected_tail(), Some("warm"));
            assert_eq!(gate.tts_style().context_texts, ["calm"]);
            for pair in [
                [format!("s{hidden}k-"), "synthetic".into()],
                [format!("Be{hidden}arer"), "fictional".into()],
            ] {
                spec.context_texts = pair.into();
                let style = PersonaGate::evaluate(intent, Some(&spec)).tts_style();
                assert!(style.context_texts.is_empty());
            }
        }
    }
}

fn unbound(has_workspaces: bool) -> HiringEvent<'static> {
    Start {
        scope_id: None,
        has_workspaces,
    }
}

fn studying() -> HiringFsm {
    let mut fsm = HiringFsm::default();
    let start = Start {
        scope_id: Some(WorkspaceScopeId::from_digest(sha256(b"workspace"))),
        has_workspaces: true,
    };
    assert_eq!(fsm.apply(start, &[]), Ok(Applied));
    assert_eq!(fsm.state(), PreStudying);
    fsm
}

fn study(status: PreStudyStatus) -> HiringEvent<'static> {
    let capsule = PreStudyCapsule {
        scope_id: WorkspaceScopeId::from_digest(sha256(b"workspace")),
        body: if status == EmptyWorkspace {
            String::new()
        } else {
            "Rust\nEvidence: src/lib.rs\nCheck bounded queues.".into()
        },
    };
    FinishPreStudy { status, capsule }
}

fn colleagues() -> [BotId; 4] {
    let mut ids = DeterministicIdGen::new(35, 1);
    std::array::from_fn(|_| BotId::generate(&mut ids))
}

fn review(reviewer_bot_ids: &[BotId]) -> HiringEvent<'_> {
    RequestPeerReview { reviewer_bot_ids }
}

fn offer(base_rev: Revision) -> Offer {
    Offer {
        command_id: UuidV7::from_parts(35, 1, [1; 8]),
        base_rev,
        avatar: Some(sha256(b"portrait")),
        display_name: Some("Rui".into()),
        persona: Some(overlay("brief")),
        work_soul_override: Some("review changes".into()),
        target_group_id: None,
        import_interview_summary: true,
    }
}

fn denied(fsm: &mut HiringFsm, event: HiringEvent<'_>, eligible: &[BotId], error: HiringError) {
    let before = fsm.clone();
    assert_eq!(fsm.apply(event, eligible), Err(error));
    assert!(*fsm == before);
}

#[test]
fn pre_study_outcomes_and_per_candidate_limits() {
    assert_eq!((MAX_INTERVIEW_TURNS, MAX_HIRING_SWAPS), (24, 8));
    let truncated = Truncated {
        scanned: 64,
        total_seen: 200,
    };
    for status in [Completed, EmptyWorkspace, truncated] {
        let mut fsm = studying();
        denied(&mut fsm, study(SkippedNotSelected), &[], ValidationFailed);
        assert_eq!(fsm.apply(study(status), &[]), Ok(Applied));
        assert_eq!(fsm.state(), Interviewing);
        assert_eq!(fsm.prestudy_status(), Some(status));
        let original = fsm.clone();
        assert!(original.capsule().is_some());
        for swap in 1..=8 {
            for _ in 0..24 {
                assert_eq!(fsm.apply(SendInterviewTurn, &[]), Ok(Applied));
            }
            assert_eq!(fsm.interview_turns(), 24);
            denied(&mut fsm, SendInterviewTurn, &[], QuotaExhausted);
            let reason = format!("reason-{swap}");
            let tags = [" slow ", "slow", "", &reason];
            assert_eq!(
                fsm.apply(
                    SwapCandidate {
                        negative_tags: &tags
                    },
                    &[]
                ),
                Ok(Applied)
            );
            assert_eq!((fsm.swap_count(), fsm.interview_turns()), (swap, 0));
            assert!(fsm.capsule() == original.capsule());
            assert_eq!(fsm.prestudy_status(), Some(status));
            assert!(fsm.negative_tags().contains("slow"));
            assert!(fsm.negative_tags().contains(&reason));
            assert_eq!(fsm.negative_tags().len(), usize::from(swap) + 1);
        }
        let ninth = SwapCandidate {
            negative_tags: &["ninth"],
        };
        denied(&mut fsm, ninth, &[], QuotaExhausted);
        assert_eq!(fsm.apply(RejectOrCancel, &[]), Ok(Applied));
        assert!(fsm.capsule().is_none() && fsm.negative_tags().is_empty());
    }
}

#[test]
fn missing_and_unselected_workspace_allow_only_real_reviewers() {
    let ids = colleagues();
    for (has_projects, status) in [(false, SkippedNoWorkspace), (true, SkippedNotSelected)] {
        let mut fsm = HiringFsm::default();
        assert_eq!(fsm.apply(unbound(has_projects), &[]), Ok(Applied));
        assert_eq!(fsm.state(), Interviewing);
        assert_eq!(fsm.prestudy_status(), Some(status));
        assert!(fsm.capsule().is_none());
        denied(&mut fsm, review(&[]), &ids, ValidationFailed);
        denied(&mut fsm, review(&ids[..1]), &[], ValidationFailed);
        denied(&mut fsm, review(&ids[..2]), &ids[1..], ValidationFailed);
        denied(&mut fsm, review(&[ids[0], ids[0]]), &ids, ValidationFailed);
        denied(&mut fsm, review(&ids), &ids, ValidationFailed);
        for n in 1..=3 {
            assert_eq!(fsm.apply(review(&ids[..n]), &ids), Ok(Applied));
            assert_eq!(fsm.state(), PeerReviewing);
            assert_eq!(recover_after_restart(fsm.state(), false), Interviewing);
            denied(&mut fsm, SendInterviewTurn, &[], Conflict);
            assert_eq!(fsm.apply(FinishPeerReview, &[]), Ok(Applied));
            assert_eq!(fsm.state(), Interviewing);
        }
        let tags: Vec<_> = (0..99).map(|i| format!("tag-{i}")).collect();
        let refs: Vec<_> = tags.iter().map(String::as_str).collect();
        assert_eq!(
            fsm.apply(
                SwapCandidate {
                    negative_tags: &refs
                },
                &[]
            ),
            Ok(Applied)
        );
        assert_eq!(fsm.negative_tags().len(), MAX_NEGATIVE_TAGS);
    }
}

#[test]
fn offer_checks_revision_and_replays_only_the_exact_command() {
    let ids = colleagues();
    for with_review in [false, true] {
        let mut fsm = HiringFsm::default();
        assert_eq!(fsm.apply(unbound(false), &[]), Ok(Applied));
        let stale = offer(fsm.revision());
        assert_eq!(fsm.apply(SendInterviewTurn, &[]), Ok(Applied));
        if with_review {
            assert_eq!(fsm.apply(review(&ids[..1]), &ids), Ok(Applied));
        }
        denied(&mut fsm, ExtendOffer(&stale), &[], Conflict);
        let mut request = offer(fsm.revision());
        assert_eq!(fsm.apply(ExtendOffer(&request), &[]), Ok(Applied));
        assert_eq!(fsm.state(), Offered);
        assert!(fsm.accepted_offer() == Some(&request));
        let committed = fsm.clone();
        assert_eq!(fsm.apply(ExtendOffer(&request), &[]), Ok(Replay));
        assert!(fsm == committed);
        request.display_name = None;
        denied(&mut fsm, ExtendOffer(&request), &[], Conflict);
        request = offer(request.base_rev);
        request.command_id = UuidV7::from_parts(35, 2, [2; 8]);
        denied(&mut fsm, ExtendOffer(&request), &[], Conflict);
        denied(&mut fsm, RejectOrCancel, &[], Conflict);
        denied(&mut fsm, FinishPeerReview, &[], Conflict);
    }
}

#[test]
fn invalid_offer_edits_are_atomic_in_both_open_states() {
    for with_review in [false, true] {
        let mut fsm = HiringFsm::default();
        assert_eq!(fsm.apply(unbound(false), &[]), Ok(Applied));
        if with_review {
            let ids = colleagues();
            assert_eq!(fsm.apply(review(&ids[..1]), &ids), Ok(Applied));
        }
        let mut request = offer(fsm.revision());
        let limit = "🙂".repeat(16);
        assert_eq!(limit.len(), 64);
        for bad in ["", " \t\n", "sk-synthetic", &format!("{limit}a")] {
            request.display_name = Some(bad.into());
            denied(&mut fsm, ExtendOffer(&request), &[], ValidationFailed);
        }
        request.display_name = Some(limit);
        for bad in ["", " \n", "password: fictional"] {
            request.work_soul_override = Some(bad.into());
            denied(&mut fsm, ExtendOffer(&request), &[], ValidationFailed);
        }
        request.work_soul_override = Some("工程审查".repeat(12));
        assert_eq!(fsm.apply(ExtendOffer(&request), &[]), Ok(Applied));
        let committed = fsm.clone();
        assert_eq!(fsm.apply(ExtendOffer(&request), &[]), Ok(Replay));
        assert!(fsm == committed);
    }
}

#[test]
fn rejection_is_final_and_restart_has_no_loading_state() {
    let mut interview = HiringFsm::default();
    assert_eq!(interview.apply(unbound(false), &[]), Ok(Applied));
    let mut peer = interview.clone();
    let ids = colleagues();
    assert_eq!(peer.apply(review(&ids[..1]), &ids), Ok(Applied));
    for mut fsm in [HiringFsm::default(), studying(), interview, peer] {
        if matches!(fsm.state(), Drafting | PreStudying) {
            let request = offer(fsm.revision());
            denied(&mut fsm, ExtendOffer(&request), &[], Conflict);
        }
        assert_eq!(fsm.apply(RejectOrCancel, &[]), Ok(Applied));
        assert_eq!(fsm.state(), Rejected);
        let request = offer(fsm.revision());
        denied(&mut fsm, ExtendOffer(&request), &[], Conflict);
        denied(&mut fsm, unbound(false), &[], Conflict);
    }
    assert_eq!(recover_after_restart(PreStudying, false), Drafting);
    assert_eq!(recover_after_restart(PreStudying, true), Interviewing);
    for has_capsule in [false, true] {
        assert_eq!(
            recover_after_restart(PeerReviewing, has_capsule),
            Interviewing
        );
        for state in [Drafting, Interviewing, Offered, Rejected] {
            assert_eq!(recover_after_restart(state, has_capsule), state);
        }
    }
}

proptest! {
    #![proptest_config(fixed(350_003))]
    #[test]
    fn random_hiring_events_follow_one_candidate(
        selected in any::<bool>(), projects in any::<bool>(),
        events in prop::collection::vec(0u8..=20, 32..100),
    ) {
        let mut fsm = if selected { studying() } else { HiringFsm::default() };
        let opening = if selected { study(Completed) } else { unbound(projects) };
        prop_assert_eq!(fsm.apply(opening, &[]), Ok(Applied));
        let capsule = fsm.clone();
        let ids = colleagues();
        let mut state = Interviewing;
        let (mut swaps, mut turns) = (0u8, 0u8);
        for (i, op) in events.into_iter().enumerate() {
            let before = fsm.clone();
            let request = offer(before.revision());
            let event = match op {
                0..=8 => SendInterviewTurn,
                9..=11 => SwapCandidate { negative_tags: &["slow", "slow"] },
                12 => review(&ids[..2]),
                13 => review(&ids[3..]),
                14..=16 => FinishPeerReview,
                17 => review(&[]),
                18 if i >= 24 => ExtendOffer(&request),
                19 if i >= 24 => RejectOrCancel,
                _ => unbound(false),
            };
            let result = fsm.apply(event, &ids[..3]);
            let legal = match (state, op) {
                (Interviewing, 0..=8) if turns < 24 => {
                    turns += 1;
                    true
                }
                (Interviewing, 9..=11) if swaps < 8 => {
                    swaps += 1;
                    turns = 0;
                    true
                }
                (Interviewing, 12) => {
                    state = PeerReviewing;
                    true
                }
                (PeerReviewing, 14..=16) => {
                    state = Interviewing;
                    true
                }
                (Interviewing | PeerReviewing, 18) if i >= 24 => {
                    state = Offered;
                    true
                }
                (Interviewing | PeerReviewing, 19) if i >= 24 => {
                    state = Rejected;
                    true
                }
                _ => false,
            };
            prop_assert_eq!(result.is_ok(), legal);
            if legal {
                prop_assert_eq!(Some(fsm.revision()), before.revision().next());
            } else {
                prop_assert!(fsm == before);
            }
            prop_assert_eq!(fsm.state(), state);
            prop_assert_eq!(fsm.accepted_offer().is_some(), state == Offered);
            if state != Rejected {
                prop_assert_eq!((fsm.swap_count(), fsm.interview_turns()), (swaps, turns));
                prop_assert_eq!(fsm.negative_tags().len(), usize::from(swaps > 0));
                prop_assert!(fsm.capsule() == capsule.capsule());
            }
        }
    }
}

const CODE_ZH: &str = "代码片段已展示在屏幕上";
const CODE_EN: &str = "(code shown on screen)";

fn stream(text: &str, width: usize) -> Vec<String> {
    stream_with(&mut SentenceChunker::default(), text, width)
}

fn stream_with(reader: &mut SentenceChunker, text: &str, width: usize) -> Vec<String> {
    let mut chunks = vec![];
    let mut collect = |s: &str| chunks.push(s.to_owned());
    if let Some(seq) = reader.begin() {
        let mut start = 0;
        for (end, _) in text.char_indices().step_by(width).skip(1) {
            reader.push(seq, &text[start..end], &mut collect);
            start = end;
        }
        reader.push(seq, &text[start..], &mut collect);
        reader.flush(seq, collect);
    }
    chunks
}

#[test]
fn first_clause_is_fast_then_only_sentence_endings_split() -> Result<(), &'static str> {
    let mut reader = SentenceChunker::default();
    for (unit, min, max, mark) in [("字", 8, 20, "，"), ("a", 40, 80, ",")] {
        for n in [min - 1, min, max] {
            let seq = reader.begin().ok_or("missing sequence")?;
            let mut chunks = vec![];
            let input = format!("{}{mark}", unit.repeat(n));
            reader.push(seq, &input, |s| chunks.push(s.to_owned()));
            if n < min {
                assert!(chunks.is_empty());
                continue;
            }
            assert_eq!(chunks, [input]);
            let rest = "甲，乙。丙！丁？A. B! C? D;戊；己\n庚";
            reader.push(seq, rest, |s| chunks.push(s.to_owned()));
            assert_eq!(
                &chunks[1..],
                [
                    "甲，乙。",
                    "丙！",
                    "丁？",
                    "A.",
                    "B!",
                    "C?",
                    "D;",
                    "戊；",
                    "己"
                ]
            );
            reader.flush(seq, |s| chunks.push(s.to_owned()));
            assert_eq!(chunks.last().map(String::as_str), Some("庚"));
        }
    }
    Ok(())
}

#[test]
fn markup_and_sensitive_windows_do_not_escape() {
    let safe = "欢迎参加今天的面试，";
    let input = format!(
        "{safe}# **你好**[链接](https://invalid.test/a;b?c)\0\u{202e}\n\
        ```rust\nHIDDEN!\n```继续看https://invalid.test/Q。~~~hide~~~结束。"
    );
    assert_eq!(
        stream(&input, 1).concat(),
        format!("{safe}你好链接{CODE_ZH}继续看。{CODE_ZH}结束。")
    );
    for suffix in ["```HIDDEN。", "~~~HIDDEN", "````text\n```\nHIDDEN。"] {
        for width in [1, 3, 80] {
            assert_eq!(stream(&format!("{safe}{suffix}"), width), [safe, CODE_ZH]);
        }
    }
    for suffix in [
        "label`gho_synthetic`",
        "https://invalid.test/HIDDEN",
        "www.invalid.test/HIDDEN",
        "sk-synthetic",
        "ghp_synthetic",
        "gh**p**_synthetic",
        "s\u{200b}k-synthetic",
        "s\0k-synthetic",
        "sk-a.bcd!",
        "eyJaaaaa.bbbbbbbb.cccc.",
        "Bearer\nfictional!",
        "password: \nfictional",
        "api_key: |\n  fictional",
        "Authorization: Basic dTpw",
        "0123456789.ABCDEFGHIJKLMNOP.qrstuvwxyz",
        "s**k**-synthetic",
        "ghp_",
        "-----BEGIN PRIVATE KEY-----\nfictional\n-----END PRIVATE KEY-----",
    ] {
        let text = format!("{safe}{suffix}");
        for width in [1, 3, 80] {
            assert_eq!(stream(&text, width), [safe], "suffix {suffix:?}");
        }
    }
    for long in ["面🙂".repeat(8000), "word ".repeat(4000)] {
        let chunks = stream(&long, 13);
        assert!(chunks.iter().all(|s| s.chars().count() <= 512));
        assert_eq!(chunks.concat().replace(' ', ""), long.replace(' ', ""));
    }
}

proptest! {
    #![proptest_config(fixed(350_004))]
    #[test]
    fn arbitrary_deltas_preserve_clean_speech(
        noise in any::<String>(), width in 1usize..=64, size in 1usize..=600,
    ) {
        let intro = "这段开场内容足够长，";
        let clean = format!("{intro}{}。", "面试🙂".repeat(size));
        prop_assert_eq!(stream(&clean, width).concat(), clean);
        let raw = format!("{intro}{noise}🎤。");
        let chunks = stream(&raw, width);
        prop_assert_eq!(&chunks, &stream(&raw, 1));
        prop_assert_eq!(chunks.first().map(String::as_str), Some(intro));
        for chunk in chunks {
            prop_assert!(!chunk.is_empty() && chunk.chars().count() <= 512);
            prop_assert!(!chunk.chars().any(char::is_control));
            prop_assert!(SecretRedactor::new().inspect(&chunk).is_ok());
        }
    }
}

proptest! {
    #![proptest_config(fixed(350_005))]
    #[test]
    fn secrets_never_cross_a_cut(
        padding in prop_oneof![35usize..85, 500usize..522, 2030usize..2060, 4080usize..4110],
        width in 1usize..=47, suffix in "[a-z]{6,20}",
    ) {
        let intro = "清晰说明项目的背景，";
        let prefix = format!("{intro}{} ", "x".repeat(padding));
        let secret = format!("sk-a.shield{suffix}");
        prop_assert!(SecretRedactor::new().inspect(&secret).is_err());
        let input = format!("{prefix}{secret}。");
        let chunks = stream(&input, width);
        prop_assert_eq!(chunks.first().map(String::as_str), Some(intro));
        prop_assert!(chunks.concat().trim_start_matches(intro).chars().all(|c| c == 'x'));
        let mut reader = SentenceChunker::default();
        let seq = reader.begin().ok_or_else(|| TestCaseError::fail("no sequence"))?;
        let mut late = String::new();
        reader.push(seq, &suffix, |s| late.push_str(s));
        if width.is_multiple_of(2) {
            reader.cancel(seq);
        } else {
            reader.barge_in();
        }
        reader.push(seq, &input, |s| late.push_str(s));
        reader.flush(seq, |s| late.push_str(s));
        prop_assert!(late.is_empty());
        let hidden = format!("{intro}```\n{suffix}。\n```已完成。https://invalid.test/{suffix}");
        let visible = format!("{intro}{CODE_ZH}已完成。");
        prop_assert_eq!(stream(&hidden, width).concat(), visible);
    }
}

#[test]
fn cancelled_or_flushed_generations_stay_closed() -> Result<(), &'static str> {
    let mut reader = SentenceChunker::default();
    let mut out = String::new();
    let mut emit = |s: &str| out.push_str(s);
    let a = reader.begin().ok_or("first")?;
    reader.push(a, "old", &mut emit);
    reader.cancel(a);
    reader.flush(a, &mut emit);
    let b = reader.begin().ok_or("second")?;
    reader.push(b, "unfinished ```", &mut emit);
    reader.barge_in();
    reader.push(b, "late。", &mut emit);
    reader.flush(b, &mut emit);
    let c = reader.begin().ok_or("third")?;
    assert!(a < b && b < c);
    reader.push(c, "current", &mut emit);
    reader.cancel(a);
    reader.push(a, "late", &mut emit);
    reader.flush(b, &mut emit);
    reader.flush(c, &mut emit);
    reader.push(c, "late", &mut emit);
    reader.flush(c, emit);
    assert_eq!(out, "current");
    Ok(())
}

#[test]
fn ordinary_credential_terms_preserve_the_rest_of_the_sentence() {
    for width in [1, 3, 80] {
        let chinese = "这个设计能把每轮对话的输入输出长度和 token ";
        let english = "In this architecture, we carefully design the session ";
        assert_eq!(chinese.trim_end().len(), 60);
        for prefix in [chinese, english] {
            assert_eq!(stream(prefix, width), [prefix.trim_end()]);
        }
        let text = format!("{chinese}预算。后文。");
        assert_eq!(stream(&text, width).concat(), text);
        let text = format!("{english}flow. Next.");
        assert_eq!(
            stream(&text, width),
            [format!("{english}flow."), "Next.".into()]
        );
        let text = "严格控制每轮对话的 token\n并保持低延迟。";
        assert_eq!(
            stream(text, width),
            ["严格控制每轮对话的 token", "并保持低延迟。"]
        );
        for phrase in [
            "We use OAuth Bearer auth.",
            "Let's start with the basic architecture.",
        ] {
            assert_eq!(stream(phrase, width), [phrase]);
            let continued = format!("{phrase} Next.");
            assert_eq!(stream(&continued, width).concat(), continued);
        }
        for term in ["token", "session", "Bearer", "basic"] {
            let aligned = format!("{} {term}", "x".repeat(59 - term.len()));
            assert_eq!(aligned.len(), 60);
            let continued = format!("{aligned} auth.");
            assert_eq!(stream(&continued, width).concat(), continued);
        }
        assert_eq!(stream("retry_count", width), ["retry count"]);
        assert!(stream("s_k-synthetic", width).is_empty());
    }
}

#[test]
fn credential_grammar_survives_whitespace_and_soft_cuts() {
    for (intro, boundary) in [("", 60usize), ("清晰说明项目的背景，", 2048)] {
        for (key, rest) in [
            ("Bearer", " \r\n  fictional!"),
            ("Basic", "\n  dTpw"),
            ("password", " \t: \n fictional"),
            ("token", "  = \tfictional"),
            ("api_key", ": |- # note\n  fictional"),
            ("api_key", ": >\r\n  fictional"),
            ("Authorization", ": Basic dTpw"),
        ] {
            let padding = "x".repeat(boundary - key.len() - 1);
            let window = format!("{padding} {key}");
            assert_eq!(window.len(), boundary);
            let text = format!("{intro}{window}{rest}。后文。");
            for width in [1, 3, 80] {
                assert_eq!(stream(&text, width).concat(), intro, "{key} at {boundary}");
            }
        }
    }
    for text in ["sk-", "github_pat_", "gho_", "xoxb-", "ghp_ab", "sk-xy"] {
        assert!(stream(text, 1).is_empty());
    }
}

#[test]
fn code_hints_are_independent_checked_chunks() -> Result<(), &'static str> {
    for (language, hint) in [
        (SpeechLanguage::Chinese, CODE_ZH),
        (SpeechLanguage::English, CODE_EN),
    ] {
        let mut reader = SentenceChunker::new(language);
        for width in [1, 3, 80] {
            for code in [
                "```rust\nHIDDEN\n```",
                "~~~HIDDEN~~~",
                "````\n```HIDDEN\n`````",
            ] {
                assert_eq!(stream_with(&mut reader, code, width), [hint]);
                let text = format!("前{code}中{code}后");
                assert_eq!(
                    stream_with(&mut reader, &text, width),
                    ["前", hint, "中", hint, "后"]
                );
                let blocked = format!("sk-synthetic{code}后");
                assert!(stream_with(&mut reader, &blocked, width).is_empty());
            }
            let linked = "前https://invalid.test/path```rust\nHIDDEN\n```后";
            assert_eq!(stream_with(&mut reader, linked, width), ["前", hint, "后"]);
            for open in ["```", "~~~HIDDEN", "````\n```\nHIDDEN"] {
                assert_eq!(stream_with(&mut reader, open, width), [hint]);
            }
        }
        let mut out = Vec::new();
        for interrupt in [false, true] {
            let seq = reader.begin().ok_or("sequence")?;
            reader.push(seq, "```HIDDEN", |s| out.push(s.to_owned()));
            if interrupt {
                reader.barge_in();
            } else {
                reader.cancel(seq);
            }
            reader.flush(seq, |s| out.push(s.to_owned()));
            assert!(out.is_empty());
            assert_eq!(stream_with(&mut reader, "~~~source~~~", 1), [hint]);
        }
    }
    Ok(())
}
