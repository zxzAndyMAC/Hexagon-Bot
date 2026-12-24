//! Wire RPC adapter for Wave 3.5 AI virtual employee hiring & `UpdateBotPersona`.
//! Zero-pollution: never touches official Bot/Group/Session/Memory tables until `ExtendHiringOffer`.

use super::*;
use crate::{
    hiring::{self, HIRING_SESSION_TTL_MS, interview, offer, peer_review, prestudy},
    voice as voice_rt,
};
use hex_agent::live::TurnCancel;
use hex_protocol::HiringStreamEvent as Ev;
use std::{sync::Arc, time::Duration};

pub(super) fn exists(db: &Connection, hiring_id: &HiringId) -> Result<()> {
    hiring::exists(db, hiring_id)
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    let Q::GetActiveHiringSession = q else {
        return Err(Error::Rpc(ErrorCode::Unsupported));
    };
    let now_ms = now()?.get();
    k.store.db.call(move |db| {
        let session = hiring::load_active_session(db, now_ms)?
            .map(|row| hiring::to_session_view(db, &row))
            .transpose()?
            .map(Box::new);
        Ok(R::ActiveHiringSession { session })
    })
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    match c {
        C::StartHiringSession {
            role_intent,
            workspace_scope_id,
            target_group_id,
            preferred_backend_id,
        } => {
            let role = prestudy::validate_role_intent(role_intent)?;
            let route = pick_route(k, preferred_backend_id.as_ref())?;
            if let Some(g) = target_group_id.clone() {
                k.store.db.call(move |db| Group::get(db, &g))?;
            }
            let auth = workspace_scope_id
                .as_ref()
                .map(|ws| k.directory(ws))
                .transpose()?;
            let (ts, hid, cancel) = (now()?, HiringId::new(fresh()), TurnCancel::default());
            let expires_at_ms = safe(ts.get().saturating_add(HIRING_SESSION_TTL_MS))?;
            k.hiring.register_cancel(&hid, cancel.clone());
            let has_ws = !k.store.db.call(|db| workspace::list(db))?.is_empty();
            let (status, summary, capsule) =
                prestudy::resolve_for_session(auth.as_deref(), has_ws, &cancel)?;
            let prompt = interview::build_candidate_prompt(&role, capsule.as_deref(), 1, &[], None);
            let profile = gen_candidate(k, (&hid, &route, 1, &role), (prompt, &[]))?;
            let rec = offer::NewHiringRecord {
                hiring_id: hid,
                role_intent: role,
                workspace_scope_id,
                target_group_id,
                prestudy_status: status,
                prestudy_summary: summary,
                prestudy_capsule: capsule,
                profile,
                ts,
                expires_at_ms,
            };
            let view = k.store.db.write(move |db| {
                let v = offer::create_initial_session_tx(db, rec)?;
                emit_tx(db, &v.hiring_id, |h, seq| Ev::PreStudyFinished {
                    hiring_id: h,
                    seq,
                    status: v.prestudy_status.clone(),
                    summary: v.prestudy_summary.clone(),
                })?;
                if let Some(cand) = v.current_candidate.clone() {
                    emit_tx(db, &v.hiring_id, |h, seq| Ev::CandidateReady {
                        hiring_id: h,
                        seq,
                        candidate: Box::new(cand),
                    })?;
                }
                Ok(v)
            })?;
            Ok(updated_session(k, view))
        }
        C::SendInterviewTurn {
            hiring_id,
            text,
            voice_audio_token,
            speak_reply,
        } => {
            let route = pick_route(k, None)?;
            let txt = voice::merge_hiring_voice_input(k, s, text, voice_audio_token)?;
            let (ts, tid, seq) = (
                now()?,
                TurnId::new(fresh()),
                k.voice.tts().next_utterance_seq()?,
            );
            let (h_w, t_w, txt_w) = (hiring_id.clone(), tid.clone(), txt.clone());
            let (row, cand, app) = k.store.db.write(move |db| {
                let (row, cand) = interview::record_user_turn_tx(db, &h_w, t_w, txt_w, ts)?;
                Ok((row, cand, settings::load(db)?))
            })?;
            let auth = speak_reply
                .then(|| {
                    voice::load_provider_auth(k, s, SpeechCredentialProvider::DoubaoSpeech).ok()
                })
                .flatten();
            let cancel = TurnCancel::default();
            k.hiring.register_cancel(&hiring_id, cancel.clone());
            let (st, ch, p, v, bid) = (
                k.store.clone(),
                k.changes.clone(),
                k.providers.clone(),
                Arc::clone(&k.voice),
                route.id.clone(),
            );
            let (h_cb, c_i) = (hiring_id.clone(), cancel.clone());
            let run = interview::InterviewRun {
                hiring_id: hiring_id.clone(),
                turn_id: tid.clone(),
                cand,
                capsule: row.prestudy_capsule,
                user_text: txt,
                cancel,
            };
            let interview_timeout = if route.native().is_some() {
                Duration::from_secs(30)
            } else {
                Duration::from_secs(20)
            };
            interview::spawn_interview_worker(
                k.store.clone(),
                run,
                move |prompt| infer_opt((p, bid), prompt, interview_timeout, c_i),
                emit_interview_pair,
                move |res| match res {
                    None => emit_bg(&st, &ch, &h_cb, |h, s| Ev::SessionError {
                        hiring_id: h,
                        seq: s,
                        error: ProtocolError::new(
                            ErrorCode::BackendUnavailable,
                            "Interview failed",
                        ),
                    }),
                    Some((reply, style)) => {
                        ch.notify();
                        if !speak_reply {
                            return;
                        }
                        let h_t = h_cb.clone();
                        voice_rt::speak_interview_reply(
                            &v,
                            (h_cb.as_str().to_owned(), seq, style),
                            &reply,
                            (&app, auth),
                            move |state| {
                                emit_bg(&st, &ch, &h_t, move |h, s| Ev::TtsStateChanged {
                                    hiring_id: h,
                                    seq: s,
                                    state,
                                })
                            },
                        );
                    }
                },
                now_or_zero,
            )?;
            Ok(A::InterviewTurnAccepted {
                hiring_id,
                turn_id: tid,
                utterance_seq: seq,
            })
        }
        C::SwapHiringCandidate {
            hiring_id,
            negative_tags,
            note,
        } => {
            prestudy::validate_opt_text(note.as_deref(), MAX_HIRING_SWAP_NOTE_BYTES)?;
            let route = pick_route(k, None)?;
            let h_c = hiring_id.clone();
            let row = k
                .store
                .db
                .call(move |db| hiring::load_session(db, &h_c))?
                .ok_or(Error::Rpc(ErrorCode::NotFound))?;
            require(row.state == HiringState::Interviewing)?;
            let merged = interview::check_swap_budget(&row, &negative_tags)?;
            cancel_active(k, &hiring_id);
            let ord = row.swap_count.saturating_add(2);
            let prompt = interview::build_candidate_prompt(
                &row.role_intent,
                row.prestudy_capsule.as_deref(),
                ord,
                &merged,
                note.as_deref(),
            );
            let prof = gen_candidate(
                k,
                (&hiring_id, &route, ord, &row.role_intent),
                (prompt, &merged),
            )?;
            let (ts, h_done) = (now()?, hiring_id.clone());
            let view = k.store.db.write(move |db| {
                let v = interview::commit_swap_tx(db, &hiring_id, &prof, ord, merged, ts)?;
                emit_tx(db, &hiring_id, |h, seq| Ev::CandidateReady {
                    hiring_id: h,
                    seq,
                    candidate: Box::new(prof),
                })?;
                Ok(v)
            })?;
            cancel_active(k, &h_done);
            Ok(updated_session(k, view))
        }
        C::RequestHiringPeerReview {
            hiring_id,
            reviewer_bot_ids,
            focus_question,
        } => {
            prestudy::validate_opt_text(
                focus_question.as_deref(),
                MAX_HIRING_FOCUS_QUESTION_BYTES,
            )?;
            let route = pick_route(k, None)?;
            let (ts, h_c, cancel) = (now()?, hiring_id.clone(), TurnCancel::default());
            k.hiring.register_cancel(&hiring_id, cancel.clone());
            let c_run = cancel.clone();
            let (run, reviewer_count) = k.store.db.write(move |db| {
                peer_review::begin_peer_review_tx(
                    db,
                    &h_c,
                    &reviewer_bot_ids,
                    focus_question.as_deref(),
                    c_run,
                    ts,
                )
            })?;
            let (ch, p, bid) = (k.changes.clone(), k.providers.clone(), route.id.clone());
            peer_review::spawn_reviewers_bounded(
                run,
                k.store.clone(),
                move |prompt, rem| infer_opt((p.clone(), bid.clone()), prompt, rem, cancel.clone()),
                |db, hid, review| {
                    emit_tx(db, hid, |h, seq| Ev::PeerReviewVerdict {
                        hiring_id: h,
                        seq,
                        review,
                    })
                },
                move || ch.notify(),
                now_or_zero,
            )?;
            Ok(A::HiringPeerReviewStarted {
                hiring_id,
                reviewer_count,
            })
        }
        C::ExtendHiringOffer {
            command_id,
            hiring_id,
            display_name,
            work_soul_override,
            persona,
            target_group_id,
            fallback_chain_id,
            capability_overrides,
            import_interview_summary,
        } => {
            let (ts, h_c) = (now()?, hiring_id.clone());
            cancel_active(k, &h_c);
            let fallback_route = k
                .providers
                .pick_internal_route(
                    None,
                    turns::providers::InternalRoutePolicy::PreferHttpAllowTier2Native,
                )
                .map(|r| (r.id.clone(), resolve_offer_model(k, &r)));
            let input = offer::ExtendOfferInput {
                command_id,
                hiring_id,
                display_name,
                work_soul_override,
                persona,
                target_group_id,
                fallback_chain_id,
                capability_overrides,
                import_interview_summary,
                fallback_route,
            };
            let (mut bot, group) = k
                .store
                .db
                .write(move |db| offer::extend_offer_tx(db, input, ts))?;
            cancel_active(k, &h_c);
            finish_bot(k, s, &mut bot);
            Ok(A::HiringOfferAccepted { bot, group })
        }
        C::CancelHiringSession { hiring_id, reason } => {
            cancel_active(k, &hiring_id);
            let h = hiring_id.clone();
            k.store.db.write(move |db| {
                hiring::exists(db, &h)?;
                hiring::delete_session_rows(db, &h)
            })?;
            k.changes.notify();
            Ok(A::HiringSessionClosed { hiring_id, reason })
        }
        C::UpdateBotPersona {
            bot_id,
            expected_persona_rev,
            persona,
        } => {
            let ts = now()?;
            let mut bot = k.store.db.write(move |db| {
                offer::update_bot_persona_tx(db, &bot_id, expected_persona_rev, persona, ts)
            })?;
            finish_bot(k, s, &mut bot);
            Ok(A::BotUpdated { bot })
        }
        _ => Err(Error::Rpc(ErrorCode::Unsupported)),
    }
}

fn cancel_active(k: &Kernel, hid: &HiringId) {
    k.hiring.cancel_session(hid);
    k.voice.tts().cancel_session(hid.as_str());
}

fn finish_bot(k: &Kernel, s: &Session, bot: &mut Bot) {
    let _ = w3_bots::project_bot(k, s, bot);
    k.changes.notify();
}

fn updated_session(k: &Kernel, view: HiringSessionView) -> A {
    k.changes.notify();
    A::HiringSessionUpdated {
        session: Box::new(view),
    }
}

fn infer_opt(
    (p, bid): (Providers, BackendId),
    prompt: String,
    d: Duration,
    c: TurnCancel,
) -> Option<String> {
    turns::live::utility::infer_bounded(p, bid, prompt, d, Some(c))
        .ok()
        .flatten()
}

fn now_or_zero() -> SafeU64 {
    now().unwrap_or(SafeU64::ZERO)
}

fn pick_route(k: &Kernel, pref: Option<&BackendId>) -> Result<Arc<turns::providers::Route>> {
    k.providers
        .pick_internal_route(
            pref,
            turns::providers::InternalRoutePolicy::PreferHttpAllowTier2Native,
        )
        .ok_or_else(hiring::backend_unavailable_error)
}

fn resolve_offer_model(k: &Kernel, r: &turns::providers::Route) -> String {
    if r.model != "default" {
        return r.model.clone();
    }
    let is_real_model = |m: &String| !m.is_empty() && m != "default" && !m.starts_with("demo-");
    if let Ok(backends) = k.backends(false)
        && let Some(model) = backends
            .into_iter()
            .find(|b| b.backend_id == r.id)
            .and_then(|b| b.available_models.into_iter().find(is_real_model))
    {
        return model;
    }
    if let Some(model) = r.live_probe().and_then(|live| {
        live.report
            .available_models
            .iter()
            .find(|m| is_real_model(m))
    }) {
        return model.clone();
    }
    r.model.clone()
}

fn gen_candidate(
    k: &Kernel,
    (hid, r, ord, role): (&HiringId, &turns::providers::Route, u8, &str),
    (prompt, tags): (String, &[CandidateRejectTag]),
) -> Result<HiringCandidateProfile> {
    let (c, bid) = (TurnCancel::default(), r.id.clone());
    k.hiring.register_cancel(hid, c.clone());
    let timeout = if r.native().is_some() {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(12)
    };
    let raw = infer_opt((k.providers.clone(), bid.clone()), prompt, timeout, c)
        .ok_or_else(hiring::backend_unavailable_error)?;
    let stripped = turns::live::utility::strip_single_json_fence(&raw);
    interview::parse_candidate_profile(
        stripped,
        ord,
        role,
        (Some(bid), Some(resolve_offer_model(k, r))),
        tags,
    )
}

fn emit_interview_pair(db: &Connection, hid: &HiringId, tid: TurnId, reply: String) -> Result<()> {
    emit_tx(db, hid, |h, s| Ev::InterviewDelta {
        hiring_id: h,
        seq: s,
        turn_id: tid.clone(),
        delta: reply.clone(),
    })?;
    emit_tx(db, hid, |h, s| Ev::InterviewDone {
        hiring_id: h,
        seq: s,
        turn_id: tid,
        text: reply,
        interrupted: false,
    })
}

fn emit_tx(db: &Connection, hid: &HiringId, f: impl FnOnce(HiringId, SafeU64) -> Ev) -> Result<()> {
    let topic = StreamTopic::Hiring {
        hiring_id: hid.clone(),
    };
    streams::emit(db, &topic, |seq| StreamPayload::HiringEvent {
        event: f(hid.clone(), seq),
    })?;
    Ok(())
}

fn emit_bg(
    st: &Store,
    ch: &Changes,
    hid: &HiringId,
    f: impl FnOnce(HiringId, SafeU64) -> Ev + Send + 'static,
) {
    let h = hid.clone();
    let _ = st.db.write(move |db| {
        if hiring::exists(db, &h).is_ok() {
            emit_tx(db, &h, f)?;
        }
        Ok(())
    });
    ch.notify();
}
