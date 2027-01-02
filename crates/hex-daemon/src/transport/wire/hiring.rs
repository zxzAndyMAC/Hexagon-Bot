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
            let routes = pick_routes(k, preferred_backend_id.as_ref())?;
            if let Some(g) = target_group_id.clone() {
                k.store.db.call(move |db| Group::get(db, &g))?;
            }
            let auth = workspace_scope_id
                .as_ref()
                .map(|ws| k.directory(ws))
                .transpose()?;
            // Commit expiry cleanup even if a different, live draft blocks this request.
            let (active, expired) = k
                .store
                .db
                .write(|db| hiring::active_after_sweep(db, now()?.get()))?;
            if !expired.is_empty() {
                for key in expired {
                    k.changes.byte_index().remove(&key);
                }
                k.changes.notify();
            }
            if active {
                return Err(hiring::active_session_conflict_error());
            }
            let (ts, hid, cancel) = (now()?, HiringId::new(fresh()), TurnCancel::default());
            let expires_at_ms = safe(ts.get().saturating_add(HIRING_SESSION_TTL_MS))?;
            let has_ws = !k.store.db.call(|db| workspace::list(db))?.is_empty();
            k.hiring.register_cancel(&hid, cancel.clone());
            let prepared = prestudy::resolve_for_session(auth.as_deref(), has_ws, &cancel)
                .and_then(|(status, summary, capsule)| {
                    let profile = gen_candidate(
                        k,
                        (&hid, &routes, 1, &role),
                        (capsule.as_deref(), &[], None),
                        preferred_backend_id.is_some(),
                    )?;
                    Ok((status, summary, capsule, profile))
                });
            k.hiring.cancel_session(&hid);
            let (status, summary, capsule, profile) = prepared?;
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
            let (view, expired) = k.store.db.write(move |db| {
                let (v, expired) = offer::create_initial_session_tx(db, rec, now()?.get())?;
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
                Ok((v, expired))
            })?;
            for key in expired {
                k.changes.byte_index().remove(&key);
            }
            Ok(updated_session(k, view))
        }
        C::SendInterviewTurn {
            hiring_id,
            text,
            voice_audio_token,
            speak_reply,
        } => {
            let mut routes = pick_routes(k, None)?;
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
            if let Some(pref_id) = cand.profile.recommended_backend_id.as_ref()
                && let Some(pos) = routes.iter().position(|r| r.id == *pref_id)
            {
                let favored = routes.remove(pos);
                routes.insert(0, favored);
            }
            let auth = speak_reply
                .then(|| {
                    voice::load_provider_auth(k, s, SpeechCredentialProvider::DoubaoSpeech).ok()
                })
                .flatten();
            let cancel = TurnCancel::default();
            k.hiring.register_cancel(&hiring_id, cancel.clone());
            let (st, ch, p, v) = (
                k.store.clone(),
                k.changes.clone(),
                k.providers.clone(),
                Arc::clone(&k.voice),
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
            let interview_timeout = Duration::from_secs(40);
            let runtime = k.hiring.clone();
            let hid = hiring_id.clone();
            interview::spawn_interview_worker(
                k.store.clone(),
                run,
                move |prompt| match infer_hiring(
                    &p,
                    &runtime,
                    &hid,
                    &routes,
                    prompt,
                    (interview_timeout, 20),
                    &c_i,
                ) {
                    Ok((_, text)) => Ok(Some(text)),
                    Err(e)
                        if turns::live::internal_failover::is_failover_eligible(
                            &e, &c_i, false,
                        ) =>
                    {
                        Ok(None)
                    }
                    Err(e) => Err(e),
                },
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
            let routes = pick_routes(k, None)?;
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
            let prof = gen_candidate(
                k,
                (&hiring_id, &routes, ord, &row.role_intent),
                (row.prestudy_capsule.as_deref(), &merged, note.as_deref()),
                false,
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
            let routes = pick_routes(k, None)?;
            let (ts, h_c, cancel) = (now()?, hiring_id.clone(), TurnCancel::default());
            k.hiring.register_cancel(&hiring_id, cancel.clone());
            let c_run = cancel.clone();
            let (run, reviewer_count, local_review) = k.store.db.write(move |db| {
                let (run, count) = peer_review::begin_peer_review_tx(
                    db,
                    &h_c,
                    &reviewer_bot_ids,
                    focus_question.as_deref(),
                    c_run,
                    ts,
                )?;
                let candidate =
                    hiring::load_candidate(db, &run.candidate_id)?.ok_or(Error::Stale)?;
                Ok((run, count, interview::local_review(&candidate)))
            })?;
            let (ch, p) = (k.changes.clone(), k.providers.clone());
            let runtime = k.hiring.clone();
            let hid = hiring_id.clone();
            peer_review::spawn_reviewers_bounded(
                run,
                k.store.clone(),
                move |prompt, rem| match infer_hiring(
                    &p,
                    &runtime,
                    &hid,
                    &routes,
                    prompt,
                    (rem, 20),
                    &cancel,
                ) {
                    Ok((_, text)) => Some(text),
                    Err(e)
                        if turns::live::internal_failover::is_failover_eligible(
                            &e, &cancel, false,
                        ) =>
                    {
                        Some(local_review.clone())
                    }
                    _ => None,
                },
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
            let fallback_route = if fallback_chain_id.is_some() {
                None
            } else if let Some(r) = k
                .providers
                .pick_internal_route(None, turns::providers::InternalRoutePolicy::HttpOnly)
            {
                Some((r.id.clone(), resolve_offer_model(k, &r)))
            } else {
                // Match OfferConfirmCard without invoking a foreground route.
                k.backends(false)?.into_iter().find_map(offline_offer_route)
            };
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
                ready_backends: k
                    .providers
                    .all()
                    .into_iter()
                    .filter(|r| {
                        r.native().is_some()
                            && k.providers.valid_now(&r.id).is_ok()
                            && (r.is_tier2_direct_native_ready()
                                || matches!(r.readiness(), Ok((_, hex_agent::Ready::Ready, _))))
                    })
                    .map(|r| r.id.clone())
                    .collect(),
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
            let key = k.store.db.write(move |db| {
                hiring::exists(db, &h)?;
                hiring::delete_session_rows(db, &h)
            })?;
            k.changes.byte_index().remove(&key);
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

fn infer_hiring(
    providers: &Providers,
    runtime: &hiring::HiringRuntime,
    hid: &HiringId,
    routes: &[Arc<turns::providers::Route>],
    prompt: String,
    (total, cap_seconds): (Duration, u64),
    cancel: &TurnCancel,
) -> Result<(Arc<turns::providers::Route>, String)> {
    let mut providers = providers.clone();
    providers.guard_failover(cancel);
    turns::live::internal_failover::infer_with_failover(
        routes,
        cancel,
        total,
        false,
        |route, budget| {
            let token = TurnCancel::default();
            runtime.register_cancel(hid, token.clone());
            if cancel.is_cancelled() {
                return Err(Error::Stopped);
            }
            let result = turns::live::utility::infer_bounded(
                providers.clone(),
                route.id.clone(),
                prompt.clone(),
                budget.min(Duration::from_secs(cap_seconds)),
                Some(token.clone()),
            );
            token.cancel();
            result
        },
    )
}

fn now_or_zero() -> SafeU64 {
    now().unwrap_or(SafeU64::ZERO)
}

fn http_required() -> Error {
    let mut error = hiring::backend_unavailable_error();
    if let Error::Protocol(details) = &mut error {
        details.message = "Configure a commercial API key or a local HTTP model in Engine Center to continue hiring.".into();
    }
    error
}

fn pick_routes(k: &Kernel, pref: Option<&BackendId>) -> Result<Vec<Arc<turns::providers::Route>>> {
    let routes = k.providers.internal_route_candidates(
        pref,
        turns::providers::InternalRoutePolicy::HttpOnly,
        false,
    );
    if routes.is_empty() && pref.is_some() {
        return Err(http_required());
    }
    Ok(routes)
}

fn offline_offer_route(b: AgentBackendStatus) -> Option<(BackendId, String)> {
    use BackendDispatchReadiness as D;
    let ready = match b.dispatch_readiness {
        Some(D::ReadyDirect | D::ReadyRelay) => true,
        None | Some(D::NeedsDirectOrRelay) => b.ui_status.primary == BackendUiPrimaryState::Ready,
        _ => false,
    };
    if !ready
        || matches!(
            b.backend_id.as_str().to_ascii_lowercase().as_str(),
            "offline-demo" | "offline/backup" | "demo"
        )
    {
        return None;
    }
    let model = b
        .available_models
        .iter()
        .chain(b.model_descriptors.iter().map(|d| &d.id))
        .map(|m| m.trim())
        .find(|m| {
            let lower = m.to_ascii_lowercase();
            !lower.is_empty() && lower != "default" && !lower.starts_with("demo-")
        })?;
    Some((b.backend_id, model.to_owned()))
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
    (hid, routes, ord, role): (&HiringId, &[Arc<turns::providers::Route>], u8, &str),
    (capsule, tags, note): (Option<&str>, &[CandidateRejectTag], Option<&str>),
    pinned: bool,
) -> Result<HiringCandidateProfile> {
    let cancel = TurnCancel::default();
    k.hiring.register_cancel(hid, cancel.clone());
    let prompt = interview::build_candidate_prompt(role, capsule, ord, tags, note);
    let total_budget = Duration::from_secs(24);
    let (winning, raw) = match infer_hiring(
        &k.providers,
        &k.hiring,
        hid,
        routes,
        prompt,
        (total_budget, 12),
        &cancel,
    ) {
        Ok(res) => res,
        Err(err) if turns::live::internal_failover::is_failover_eligible(&err, &cancel, false) => {
            if pinned {
                return Err(http_required());
            }
            return interview::local_candidate(role, capsule, ord, tags, note);
        }
        Err(err) => return Err(err),
    };
    let stripped = turns::live::utility::strip_single_json_fence(&raw);
    interview::parse_candidate_profile(
        stripped,
        ord,
        role,
        (
            Some(winning.id.clone()),
            Some(resolve_offer_model(k, &winning)),
        ),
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
