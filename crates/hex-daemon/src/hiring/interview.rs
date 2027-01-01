//! Candidate generation, swap-count enforcement (`<= 8`), interview prompt assembly via
//! `PersonaGate` (`TurnIntent::Interview`), and `SentenceChunker` streaming for TTS.

use super::{
    HiringCandidateRow, HiringSessionRow, load_candidate, load_session, save_candidate,
    save_session,
};
use crate::{Error, Result};
use hex_core::{
    L3Volatile, SecretRedactor, TimestampMs,
    hiring_fsm::{MAX_HIRING_SWAPS, MAX_INTERVIEW_TURNS},
    persona_gate::{PersonaGate, PersonaOverlaySpec, TurnIntent},
};
use hex_protocol::{
    BackendId, BotVoiceProfile, CandidateRejectTag, ErrorCode, HiringCandidateId,
    HiringCandidateProfile, HiringId, HiringInterviewMessage, HiringSessionView, HiringState,
    MAX_PERSONA_STYLE_BYTES, PersonaOverlay, SafeU64, TurnId,
};
use rusqlite::Connection;
use serde::Deserialize;

#[derive(Clone, Debug)]
pub(crate) struct InterviewTtsStyle {
    pub speech_rate: i16,
    pub loudness_rate: i16,
    pub emotion_scale_tenths: u8,
    pub context_texts: Vec<String>,
    pub calm_mode: bool,
}

pub(crate) fn persona_overlay_to_spec(overlay: &PersonaOverlay) -> PersonaOverlaySpec {
    let vp = overlay.voice_profile.as_ref();
    PersonaOverlaySpec {
        enabled: overlay.enabled,
        calm_mode: overlay.calm_mode,
        style_markdown: overlay.style_markdown.clone(),
        speech_rate: vp.map_or(0, |v| v.speech_rate),
        emotion_scale_tenths: vp.map_or(10, |v| v.emotion_scale_tenths),
        context_texts: vp.and_then(|v| v.tone_hint.clone()).into_iter().collect(),
    }
}

pub(crate) fn check_swap_budget(
    row: &HiringSessionRow,
    incoming_tags: &[CandidateRejectTag],
) -> Result<Vec<CandidateRejectTag>> {
    if row.swap_count >= MAX_HIRING_SWAPS {
        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
    }
    let mut merged = row.negative_tags.clone();
    for tag in incoming_tags {
        if !merged.contains(tag) && merged.len() < 16 {
            merged.push(*tag);
        }
    }
    Ok(merged)
}

pub(crate) fn check_turn_budget(turns: &[HiringInterviewMessage]) -> Result<()> {
    let user_turns = turns.iter().filter(|m| m.role == "user").count();
    if user_turns >= usize::from(MAX_INTERVIEW_TURNS) {
        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
    }
    Ok(())
}

pub(crate) fn build_candidate_prompt(
    role_intent: &str,
    prestudy_capsule: Option<&str>,
    ordinal: u8,
    negative_tags: &[CandidateRejectTag],
    note: Option<&str>,
) -> String {
    let mut out = String::from(
        "No tools or file access. Return ONLY a single compact JSON object (no prose), keeping \
         markdown fields concise.\n\
         Design ONE virtual employee candidate as JSON with keys: display_name, work_soul_summary, \
         work_soul_markdown, persona_style_markdown, recommended_skills (array), \
         recommended_mcp_servers (array).\n",
    );
    out.push_str(&format!(
        "Candidate ordinal: #{ordinal}\nRole intent: {role_intent}\n"
    ));
    if !negative_tags.is_empty() {
        let tags: Vec<String> = negative_tags.iter().map(|t| format!("{t:?}")).collect();
        out.push_str(&format!(
            "Avoid previous candidate flaws: {}\n",
            tags.join(", ")
        ));
    }
    if let Some(note) = note.filter(|n| !n.trim().is_empty()) {
        out.push_str(&format!("Hiring manager feedback: {}\n", note.trim()));
    }
    if let Some(capsule) = prestudy_capsule.filter(|c| !c.trim().is_empty()) {
        let limit = capsule.floor_char_boundary(capsule.len().min(12_000));
        out.push_str("\nWorkspace context:\n");
        out.push_str(&capsule[..limit]);
        out.push('\n');
    }
    out
}

#[derive(Deserialize)]
struct CandidateDraftJson {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    work_soul_summary: Option<String>,
    #[serde(default)]
    work_soul_markdown: Option<String>,
    #[serde(default)]
    persona_style_markdown: Option<String>,
    #[serde(default)]
    recommended_skills: Vec<String>,
    #[serde(default)]
    recommended_mcp_servers: Vec<String>,
}

fn is_zh_text(s: &str) -> bool {
    s.chars().any(|c| matches!(c,'一'..='鿿'|'㐀'..='䶿'))
}

fn extract_zh_role_title(role: &str) -> String {
    let s = role
        .trim()
        .trim_start_matches("请")
        .trim_start_matches("帮我")
        .trim_start_matches("我")
        .trim_start_matches("想")
        .trim_start_matches("要")
        .trim_start_matches("找")
        .trim_start_matches("招聘")
        .trim_start_matches("招")
        .trim_start_matches("新建")
        .trim_start_matches("一")
        .trim_start_matches(['个', '位', '名'])
        .trim();
    let title = s
        .split(['，', '。', '、', '：', ',', '\n'])
        .next()
        .unwrap_or_default();
    let title = title.split("负责").next().unwrap_or_default().trim();
    if title.is_empty() {
        "项目助手".into()
    } else {
        title.chars().take(16).collect()
    }
}

pub(crate) fn local_candidate(
    role: &str,
    capsule: Option<&str>,
    ordinal: u8,
    tags: &[CandidateRejectTag],
    note: Option<&str>,
) -> Result<HiringCandidateProfile> {
    use CandidateRejectTag::*;
    if ordinal == 0 {
        return Err(Error::Invalid);
    }
    if is_zh_text(role) {
        let title = extract_zh_role_title(role);
        let (domain, practice) = [
            ("导游", "规划游览路线，标明集合点和疏散出口，按站讲解典故。"),
            ("护士", "按护理规范核对身份，记录体征变化并交接异常情况。"),
            ("校对", "对照原稿逐行核实人名、数字、标点和术语。"),
            ("画画", "从观察轮廓和明暗开始，示范一笔，再请学生画一遍。"),
            ("绘画", "观察光源，画出大形，再逐层铺设明暗与色彩。"),
            ("音乐", "先听一段旋律，分句练习节奏和音准。"),
            ("设计", "观察构图和留白，用两张草图说明视觉重点。"),
            ("老师", "用一个例子示范，再根据学生的回答调整练习。"),
            ("教师", "按学习目标设计例题，用课堂反馈调整练习。"),
            ("厨师", "核对食材过敏原，安排备料顺序和出菜火候。"),
            ("会计", "逐笔核对凭证、科目和账面余额，追踪差额。"),
            ("测试", "按风险划分覆盖范围，复现缺陷并验证修复。"),
            ("木工", "核对图纸和下料尺寸，按工序检查接合与收口。"),
        ]
        .into_iter()
        .find(|(key, _)| title.contains(key))
        .unwrap_or((&title, "先核对岗位范围和具体工作样例。"));
        let (specialty, method, voice) = [
            (
                "示范",
                "先做一次示范，说明最容易忽略的地方。",
                "用实例讲解。",
            ),
            ("观察", "先听对方描述困难，再一起观察细节。", "先听再问。"),
            (
                "对照",
                "把两个例子放在一起，指出它们的差异。",
                "用对比说明。",
            ),
            ("引导", "用一个问题引出下一步。", "每次只问一件事。"),
            ("拆解", "把复杂之处分成几个小步骤。", "按顺序说明。"),
            ("练习", "从简单的例子开始，再逐步加深。", "鼓励动手尝试。"),
            (
                "反馈",
                "先指出做得好的地方，再给一条具体建议。",
                "语气友善。",
            ),
            (
                "回顾",
                "回顾过程，找出下次可以尝试的新方法。",
                "用简短问答回顾。",
            ),
        ][usize::from(ordinal - 1) % 8];
        let mut style = voice.to_owned();
        for tag in tags {
            style.push_str(match tag {
                TooVerbose => "简短作答。",
                StyleMismatch => "使用中性表述。",
                PreferCalmerPersona => "语气平和。",
                NeedsMoreEngineeringDepth => "说明实现和验证细节。",
                WrongDomainFocus => "围绕原岗位举例。",
                TooCautious => "提出可撤销的第一步。",
            });
        }
        if let Some(note) = note {
            style.push_str(&truncate_clean(note, 256, &SecretRedactor::new()));
        }
        let focus = if tags.contains(&WrongDomainFocus) {
            format!(
                "重新聚焦{domain}，{}。",
                truncate_clean(
                    note.unwrap_or("从实际例子开始"),
                    128,
                    &SecretRedactor::new()
                )
            )
        } else {
            String::new()
        };
        let method = format!("{focus}{practice}{method}");
        let draft = CandidateDraftJson {
            display_name: Some(if ordinal == 1 || tags.contains(&WrongDomainFocus) {
                format!("{title} {ordinal}")
            } else {
                format!("{title}·{specialty} {ordinal}")
            }),
            work_soul_summary: Some(format!("{title}擅长{specialty}。{method}")),
            work_soul_markdown: Some(format!(
                "# 职责\n{role}\n\n# 工作方法\n{method}{}",
                capsule.map_or_else(String::new, |brief| {
                    let files = brief.lines().filter(|line| line.starts_with("## ")).count();
                    format!("\n逐项核对预研中的 {files} 个章节，并确认遗漏。")
                })
            )),
            persona_style_markdown: Some(style),
            recommended_skills: vec![],
            recommended_mcp_servers: vec![],
        };
        return Ok(candidate_profile(
            Some(draft),
            "",
            ordinal,
            role,
            (None, None),
            tags,
        ));
    }
    const EXPERTS: [(&str, &str, &str); 8] = [
        (
            "Systems architect",
            "Map interfaces, constraints and trade-offs before choosing a design.",
            "Explain decisions with a diagram and a short example.",
        ),
        (
            "Reliability engineer",
            "Define a failure budget, reproduce outages and verify recovery.",
            "Start with a failure scenario and ask one precise question.",
        ),
        (
            "Test engineer",
            "Turn acceptance criteria into boundary tests and regression cases.",
            "Walk through examples in a patient, methodical voice.",
        ),
        (
            "Product analyst",
            "Identify user goals and define a measurable success criterion.",
            "Open with the user's perspective and speak plainly.",
        ),
        (
            "Data analyst",
            "Check provenance, missing values and bias before drawing conclusions.",
            "Lead with a number and explain its limits.",
        ),
        (
            "Security reviewer",
            "Map trust boundaries and verify least privilege with negative tests.",
            "Use a calm tone and distinguish evidence from assumptions.",
        ),
        (
            "Delivery lead",
            "Sequence dependencies and assign milestones with exit criteria.",
            "Summarize decisions and next steps in short bullets.",
        ),
        (
            "Technical writer",
            "Validate each instruction from a clean start and document recovery.",
            "Use concrete verbs and a worked example.",
        ),
    ];
    let role_lower = role.to_ascii_lowercase();
    let (name, method, style) = if [
        "engineer",
        "developer",
        "architect",
        "software",
        "programmer",
        "system",
        "rust",
    ]
    .iter()
    .any(|word| role_lower.contains(word))
        && !tags.contains(&WrongDomainFocus)
    {
        EXPERTS[usize::from(ordinal - 1) % EXPERTS.len()]
    } else {
        (
            role,
            "Start with an example from the role and explain each step.",
            "Ask about experience and adapt the example.",
        )
    };
    let red = SecretRedactor::new();
    let mut soul = format!("# Mission\n{role}\n\n# Method\n{method}");
    if let Some(brief) = capsule {
        // Keep untrusted project instructions out of the employee's permanent work prompt.
        let files = brief.lines().filter(|line| line.starts_with("## ")).count();
        soul.push_str(&format!(
            "\nValidate the plan against the {files} pre-study sections and confirm gaps."
        ));
    }
    let mut style = style.to_owned();
    for tag in tags {
        match tag {
            TooVerbose => style.push_str(" Keep the answer concise."),
            StyleMismatch => style.push_str(" Use neutral language."),
            PreferCalmerPersona => style.push_str(" Speak slowly and calmly."),
            NeedsMoreEngineeringDepth => {
                soul.push_str("\nInclude implementation details and tests.")
            }
            WrongDomainFocus => soul.push_str("\nVerify the domain with the requester first."),
            TooCautious => soul.push_str("\nPropose a reversible first step."),
        }
    }
    if let Some(note) = note {
        style.push_str(&format!("\nFeedback: {}", truncate_clean(note, 256, &red)));
    }
    if ordinal > 8 {
        soul.push_str("\nValidate an alternative design with a small prototype.");
    }
    let draft = CandidateDraftJson {
        display_name: Some(format!("{name} {ordinal}")),
        work_soul_summary: Some(format!("{method} {role}")),
        work_soul_markdown: Some(soul),
        persona_style_markdown: Some(style),
        recommended_skills: vec![],
        recommended_mcp_servers: vec![],
    };
    Ok(candidate_profile(
        Some(draft),
        "",
        ordinal,
        role,
        (None, None),
        tags,
    ))
}

fn local_reply(
    profile: &HiringCandidateProfile,
    user_text: &str,
    calm: bool,
    round: usize,
) -> String {
    let question = truncate_clean(user_text, 240, &SecretRedactor::new());
    if is_zh_text(&profile.display_name) || is_zh_text(&profile.work_soul_summary) {
        let focus = if question.contains("交接") {
            "我会与接手人确认交接时间、未完成项和验收人。"
        } else if question.contains("风险") {
            "我会先约定停止条件，出现偏差就暂停并核实原因。"
        } else if question.contains("验收") {
            "我会让验收人用一条正常样例和一条反例核对结果。"
        } else {
            "我会先问清你最看重的结果和不能突破的限制。"
        };
        let next = [
            "可以先看一个例子。",
            "可以换个角度试试。",
            "可以一起回顾刚才的做法。",
        ][round % 3];
        return format!(
            "这是离线草稿，仅展示候选人的预设介绍。实时面试需在引擎中心配置 HTTP 模型。\n我是{}。关于“{question}”，{focus}{}{next}",
            profile.display_name, profile.work_soul_summary
        );
    }
    let intro = if calm {
        "I would start with one small step."
    } else {
        "Here is my approach."
    };
    format!(
        "Local interview · {}\nOffline draft. Configure an HTTP model in Engine Center for a full interview.\n{intro} For “{question}” I would use this method. {}",
        profile.display_name, profile.work_soul_summary
    )
}

pub(crate) fn local_review(candidate: &HiringCandidateRow) -> String {
    let interviewed = candidate
        .interview_turns
        .iter()
        .any(|turn| turn.role == "assistant" && !turn.interrupted);
    if is_zh_text(&candidate.profile.display_name) {
        let evidence = if interviewed {
            "已有面试答复，建议核对工作样例。"
        } else {
            "请先完成面试并索取工作样例。"
        };
        return serde_json::json!({"verdict":"observe_with_caution","summary":format!("{}的本地评审。{evidence}",candidate.profile.display_name),
            "risk_points":["尚未独立核验工作样例。"],"follow_up_questions":[format!("如何用实际样例验证这项能力？{}",candidate.profile.work_soul_summary)]}).to_string();
    }
    let evidence = if interviewed {
        "An interview answer is available. Verify it with a work sample."
    } else {
        "Ask for an interview answer and a work sample."
    };
    serde_json::json!({
        "verdict":"observe_with_caution",
        "summary":format!("Local review of {}. {evidence}",candidate.profile.display_name),
        "risk_points":["No independently checked work sample."],
        "follow_up_questions":[format!("How would you demonstrate this approach with an acceptance test? {}",candidate.profile.work_soul_summary)]
    }).to_string()
}

pub(crate) fn parse_candidate_profile(
    raw_output: &str,
    ordinal: u8,
    role_intent: &str,
    route: (Option<BackendId>, Option<String>),
    negative_tags: &[CandidateRejectTag],
) -> Result<HiringCandidateProfile> {
    let redactor = SecretRedactor::new();
    let cleaned_raw = redactor.redact_for_diagnostic(raw_output);
    let parsed = extract_json_object(&cleaned_raw)
        .and_then(|json_str| serde_json::from_str::<CandidateDraftJson>(json_str).ok());

    Ok(candidate_profile(
        parsed,
        &cleaned_raw,
        ordinal,
        role_intent,
        route,
        negative_tags,
    ))
}

fn candidate_profile(
    parsed: Option<CandidateDraftJson>,
    cleaned_raw: &str,
    ordinal: u8,
    role_intent: &str,
    route: (Option<BackendId>, Option<String>),
    negative_tags: &[CandidateRejectTag],
) -> HiringCandidateProfile {
    let redactor = SecretRedactor::new();
    let pick = |v: Option<&str>, max| {
        v.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_clean(s, max, &redactor))
    };
    let p_ref = parsed.as_ref();
    let display_name = pick(p_ref.and_then(|p| p.display_name.as_deref()), 64)
        .unwrap_or_else(|| format!("Candidate #{ordinal}"));
    let default_soul = format!(
        "# Role Mission\n{role_intent}\n\n# Execution Principles\n- Verify facts from primary sources before proposing changes.\n- Keep outputs structured, minimal, and testable."
    );
    let work_soul_markdown = pick(p_ref.and_then(|p| p.work_soul_markdown.as_deref()), 8_192)
        .unwrap_or_else(|| {
            if cleaned_raw.trim().is_empty() {
                default_soul
            } else {
                truncate_clean(cleaned_raw.trim(), 4_096, &redactor)
            }
        });
    let work_soul_summary = pick(p_ref.and_then(|p| p.work_soul_summary.as_deref()), 256)
        .unwrap_or_else(|| truncate_clean(role_intent, 160, &redactor));
    let style_md = pick(
        p_ref.and_then(|p| p.persona_style_markdown.as_deref()),
        MAX_PERSONA_STYLE_BYTES,
    )
    .unwrap_or_else(|| "Clear, direct, and collaborative tone.".into());

    let calm_mode = negative_tags.contains(&CandidateRejectTag::PreferCalmerPersona);
    let persona = PersonaOverlay {
        enabled: true,
        calm_mode,
        style_markdown: style_md,
        voice_profile: None,
        persona_rev: SafeU64::from_u32(1),
    };

    let sanitize_list = |items: Vec<String>| -> Vec<String> {
        items
            .into_iter()
            .map(|s| truncate_clean(s.trim(), 64, &redactor))
            .filter(|t| !t.is_empty())
            .take(8)
            .collect()
    };
    let (skills, mcps) = parsed
        .map(|p| (p.recommended_skills, p.recommended_mcp_servers))
        .unwrap_or_default();
    HiringCandidateProfile {
        candidate_id: HiringCandidateId::new(uuid::Uuid::now_v7().to_string()),
        ordinal,
        display_name,
        color_token: "accent".into(),
        work_soul_summary,
        work_soul_markdown,
        persona: Some(persona),
        recommended_backend_id: route.0,
        recommended_model_id: route.1,
        recommended_skills: sanitize_list(skills),
        recommended_mcp_servers: sanitize_list(mcps),
    }
}

/// Builds a bounded interview prompt routing candidate `PersonaOverlay` strictly through
/// `PersonaGate::evaluate(TurnIntent::Interview, ...)` onto `L3Volatile` tail.
pub(crate) fn build_interview_prompt(
    candidate: &HiringCandidateProfile,
    prestudy_capsule: Option<&str>,
    history: &[HiringInterviewMessage],
    user_text: &str,
    now_ms: u64,
) -> (String, InterviewTtsStyle) {
    let spec = candidate.persona.as_ref().map(persona_overlay_to_spec);
    let gated = PersonaGate::evaluate(TurnIntent::Interview, spec.as_ref());
    let tts = gated.tts_style();
    let loudness_rate = candidate
        .persona
        .as_ref()
        .and_then(|p| p.voice_profile.as_ref())
        .map_or(0, |v: &BotVoiceProfile| v.loudness_rate.clamp(-50, 100));
    let calm_mode = candidate
        .persona
        .as_ref()
        .is_some_and(|p| p.calm_mode || !p.enabled);

    let mut prompt = String::from("# Candidate WorkSoul (L0)\n");
    prompt.push_str(&candidate.work_soul_markdown);
    if let Some(capsule) = prestudy_capsule.filter(|c| !c.trim().is_empty()) {
        let cap = capsule.floor_char_boundary(capsule.len().min(6_000));
        prompt.push_str("\n\n# Workspace Brief\n");
        prompt.push_str(&capsule[..cap]);
    }
    if !history.is_empty() {
        prompt.push_str("\n\n# Recent Interview History\n");
        let start = history.len().saturating_sub(10);
        for msg in &history[start..] {
            prompt.push_str(&format!("[{}]: {}\n", msg.role, msg.text));
        }
    }

    let mut l3 = L3Volatile {
        observed_at: TimestampMs::new(now_ms),
        git_dirty_summary: None,
        quota_warning: None,
        current_user_input: user_text.to_owned(),
        citations: Vec::new(),
    };
    gated.append_to_l3(&mut l3);
    prompt.push_str("\n\n# Interviewer Question\n");
    prompt.push_str(&l3.current_user_input);

    let style = InterviewTtsStyle {
        speech_rate: tts.speech_rate,
        loudness_rate,
        emotion_scale_tenths: tts.emotion_scale_tenths,
        context_texts: tts.context_texts.into_iter().map(str::to_owned).collect(),
        calm_mode,
    };
    (prompt, style)
}

pub(crate) struct InterviewRun {
    pub hiring_id: HiringId,
    pub turn_id: TurnId,
    pub cand: HiringCandidateRow,
    pub capsule: Option<String>,
    pub user_text: String,
    pub cancel: hex_agent::live::TurnCancel,
}

/// Spawns the background interview turn worker: infers reply, re-reads live session & candidate
/// under SQLite write CAS (never writing back stale snapshots), emits delta+done, and notifies.
pub(crate) fn spawn_interview_worker(
    store: crate::store::Store,
    run: InterviewRun,
    infer: impl FnOnce(String) -> Result<Option<String>> + Send + 'static,
    emit_pair: fn(&Connection, &HiringId, TurnId, String) -> Result<()>,
    on_done: impl FnOnce(Option<(String, InterviewTtsStyle)>) + Send + 'static,
    now_ms: fn() -> SafeU64,
) -> Result<()> {
    std::thread::Builder::new()
        .name("hex-hiring-interview".into())
        .spawn(move || {
            let (prompt, style) = build_interview_prompt(
                &run.cand.profile,
                run.capsule.as_deref(),
                &run.cand.interview_turns,
                &run.user_text,
                now_ms().get(),
            );
            let reply = match infer(prompt) {
                Ok(Some(reply)) => reply,
                Ok(None) => local_reply(
                    &run.cand.profile,
                    &run.user_text,
                    style.calm_mode,
                    run.cand.interview_turns.len() / 2,
                ),
                Err(_) => {
                    if !run.cancel.is_cancelled() {
                        on_done(None);
                    }
                    return;
                }
            };
            if run.cancel.is_cancelled() {
                return;
            }
            let (h, cid, tid, r_c, ts) = (
                run.hiring_id,
                run.cand.candidate_id,
                run.turn_id,
                reply.clone(),
                now_ms(),
            );
            let saved = store.db.write(move |db| {
                let Some(sess) = load_session(db, &h)? else {
                    return Ok(false);
                };
                if sess.state != HiringState::Interviewing
                    || sess.current_candidate_id.as_ref() != Some(&cid)
                {
                    return Ok(false);
                }
                let Some(mut live_cand) = load_candidate(db, &cid)? else {
                    return Ok(false);
                };
                if live_cand.hiring_id != h || live_cand.status != "active" {
                    return Ok(false);
                }
                live_cand.interview_turns.push(HiringInterviewMessage {
                    turn_id: tid.clone(),
                    role: "assistant".into(),
                    text: r_c.clone(),
                    interrupted: false,
                    created_at_ms: ts,
                });
                save_candidate(db, &live_cand)?;
                emit_pair(db, &h, tid, r_c)?;
                Ok(true)
            });
            if matches!(saved, Ok(true)) && !run.cancel.is_cancelled() {
                on_done(Some((reply, style)));
            }
        })?;
    Ok(())
}

fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    (end > start).then(|| &raw[start..=end])
}

fn truncate_clean(input: &str, max_bytes: usize, redactor: &SecretRedactor) -> String {
    let safe = redactor.redact_for_diagnostic(input);
    let cleaned: String = safe
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .collect();
    let end = cleaned.floor_char_boundary(cleaned.len().min(max_bytes));
    cleaned[..end].trim().to_owned()
}

pub(crate) fn record_user_turn_tx(
    db: &Connection,
    hiring_id: &HiringId,
    turn_id: TurnId,
    user_text: String,
    ts: SafeU64,
) -> Result<(HiringSessionRow, HiringCandidateRow)> {
    let mut row = load_session(db, hiring_id)?.ok_or(Error::Rpc(ErrorCode::NotFound))?;
    if row.state != HiringState::Interviewing {
        return Err(Error::Stale);
    }
    let cid = row
        .current_candidate_id
        .clone()
        .ok_or(Error::Rpc(ErrorCode::Conflict))?;
    let mut cand = load_candidate(db, &cid)?.ok_or(Error::Rpc(ErrorCode::Conflict))?;
    check_turn_budget(&cand.interview_turns)?;
    cand.interview_turns.push(HiringInterviewMessage {
        turn_id,
        role: "user".into(),
        text: user_text,
        interrupted: false,
        created_at_ms: ts,
    });
    row.updated_at_ms = ts;
    save_candidate(db, &cand)?;
    save_session(db, &row)?;
    Ok((row, cand))
}

pub(crate) fn commit_swap_tx(
    db: &Connection,
    hiring_id: &HiringId,
    profile: &HiringCandidateProfile,
    ordinal: u8,
    merged: Vec<CandidateRejectTag>,
    ts: SafeU64,
) -> Result<HiringSessionView> {
    let mut live = load_session(db, hiring_id)?.ok_or(Error::Rpc(ErrorCode::NotFound))?;
    if live.state != HiringState::Interviewing {
        return Err(Error::Stale);
    }
    if let Some(old_cid) = live.current_candidate_id.as_ref() {
        db.execute(
            "UPDATE hiring_candidates SET status='swapped' WHERE candidate_id=?",
            [old_cid.as_str()],
        )?;
    }
    let cand = HiringCandidateRow {
        candidate_id: profile.candidate_id.clone(),
        hiring_id: live.hiring_id.clone(),
        ordinal,
        profile: profile.clone(),
        interview_turns: Vec::new(),
        peer_reviews: Vec::new(),
        status: "active".into(),
        created_at_ms: ts,
    };
    live.current_candidate_id = Some(cand.candidate_id.clone());
    live.swap_count = live.swap_count.saturating_add(1);
    live.negative_tags = merged;
    live.revision = live.revision.saturating_add(1);
    live.updated_at_ms = ts;
    save_candidate(db, &cand)?;
    save_session(db, &live)?;
    super::to_session_view(db, &live)
}

#[cfg(test)]
mod d78_prompt_tests {
    use super::*;

    #[test]
    fn v414_art_teacher() -> Result<()> {
        for n in 1..=8 {
            let p = local_candidate(
                "教画画的老师",
                None,
                n,
                &[CandidateRejectTag::WrongDomainFocus],
                None,
            )?;
            let reply = local_reply(&p, "怎么画海浪", false, 0);
            assert!(reply.contains("离线") && reply.contains("HTTP"));
            for term in [
                "需求分析",
                "访谈使用者",
                "验收",
                "先确认专业范围",
                "可验证的目标",
                "·",
            ] {
                assert!(!reply.contains(term), "{reply}");
            }
        }
        Ok(())
    }
    #[test]
    fn inv_v47_tail_07_local_specialties() -> Result<()> {
        assert_eq!(extract_zh_role_title("我想招一位灯会导游"), "灯会导游");
        let mut methods = std::collections::HashSet::new();
        for title in [
            "灯会导游",
            "护士",
            "校对员",
            "教师",
            "厨师",
            "会计",
            "测试主管",
            "木工领班",
        ] {
            let p = local_candidate(title, None, 1, &[], None)?;
            assert!(!p.work_soul_summary.contains("交付统筹"));
            assert!(methods.insert(p.work_soul_summary.replace(title, "")));
            assert!(local_reply(&p, "介绍", false, 0).contains("离线"));
            let next = local_candidate(
                title,
                None,
                1,
                &[CandidateRejectTag::WrongDomainFocus],
                Some("重点复核"),
            )?;
            assert!(next.work_soul_summary.contains("重点复核"));
        }
        Ok(())
    }

    #[test]
    fn inv_v46_eight_local_profiles() -> Result<()> {
        let mut summaries = std::collections::HashSet::new();
        for n in 1..=8 {
            let p = local_candidate(
                "招聘测试主管",
                None,
                n,
                &[CandidateRejectTag::TooVerbose],
                Some("举例"),
            )?;
            assert!(summaries.insert(p.work_soul_summary.clone()));
            assert!(
                p.persona
                    .as_ref()
                    .is_some_and(|v| v.style_markdown.contains("举例"))
            );
            assert_ne!(
                local_reply(&p, "怎样验收", false, 0),
                local_reply(&p, "怎样验收", false, 2)
            );
        }
        Ok(())
    }

    #[test]
    fn v45_offline_role() -> Result<()> {
        let p = local_candidate("请找个木工领班，安排工序", None, 1, &[], None)?;
        assert_eq!(p.display_name, "木工领班 1");
        assert!(p.work_soul_summary.contains("工序"));
        assert!(!p.work_soul_markdown.contains("Mission"));
        let answer = local_reply(&p, "怎样交接？", false, 0);
        assert!(
            answer.contains("木工领班")
                && answer.contains("交接时间")
                && !answer.contains("Local interview")
        );
        let en = local_candidate("Build engineer", None, 1, &[], None)?;
        assert!(
            local_reply(&en, "How?", true, 0).starts_with("Local interview · Systems architect 1")
        );
        Ok(())
    }

    #[test]
    fn build_candidate_prompt_starts_with_compact_no_tools_json_directive() {
        let prompt = build_candidate_prompt("Rust systems reviewer", None, 1, &[], None);
        assert!(prompt.starts_with(
            "No tools or file access. Return ONLY a single compact JSON object (no prose), \
             keeping markdown fields concise.\n"
        ));
    }
}
