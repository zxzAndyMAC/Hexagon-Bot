//! Interrupt the transport, then let its owning worker apply ManualSwitch.
//! The foreground scheduler must never borrow or reconstruct a live runtime.
use super::*;
use std::sync::{Arc, Mutex};
pub(super) type Mailbox = Arc<Mutex<Pending>>;
#[derive(Default)]
pub(super) struct Pending {
    pub lane: Option<Lane>,
    pub request: Option<(usize, Reply, Option<String>)>,
}
impl Workers {
    pub(in crate::transport::wire::turns) fn manual(
        &self,
        rt: &Runtime,
        cmd: &C,
        reply: &mpsc::SyncSender<Result<A>>,
    ) -> Result<bool> {
        let (session_id, turn_id, bot_id, target_backend_id, target_model_id) = match cmd {
            C::SwitchTurnBackend {
                session_id,
                turn_id,
                bot_id,
                target_backend_id,
                target_model_id,
                policy: MidTurnSwitchPolicy::AbortAndHandoff,
            } => (
                session_id,
                turn_id.as_ref(),
                bot_id,
                target_backend_id,
                target_model_id,
            ),
            C::SelectTurnModel {
                session_id,
                bot_id,
                backend_id,
                model_id,
                policy: MidTurnSwitchPolicy::AbortAndHandoff,
                ..
            } => (session_id, None, bot_id, backend_id, model_id),
            _ => return Ok(false),
        };
        for (id, entry) in &self.entries {
            if turn_id.is_some_and(|v| v != id) {
                continue;
            }
            let mut mailbox = entry.control.manual.lock().map_err(|_| Error::Stopped)?;
            let Some(lane) = &mailbox.lane else { continue };
            if lane.active.session_id != *session_id || lane.active.summary.bot_id != *bot_id {
                continue;
            }
            let state = &lane.state;
            require(
                mailbox.request.is_none()
                    && !lane.has_tool()
                    && matches!(
                        state.run_state(),
                        core::RunState::Selecting
                            | core::RunState::Opening
                            | core::RunState::Running
                    ),
            )?;
            let index = state
                .chain()
                .slots()
                .iter()
                .position(|slot| {
                    slot.backend_id.to_string() == target_backend_id.as_str()
                        && slot.model_id == *target_model_id
                })
                .ok_or(Error::Exhausted)?;
            let selecting = *state.run_state() == core::RunState::Selecting;
            let mut attempted = state.attempted_slots().clone();
            if selecting {
                attempted.insert(0);
            }
            state
                .chain()
                .check_slot_eligible(
                    index,
                    &attempted,
                    state.exhausted_pools(),
                    &Default::default(),
                    lane.clock(),
                )
                .map_err(|_| Error::Exhausted)?;
            let (checked, select) = (lane.clone(), matches!(cmd, C::SelectTurnModel { .. }));
            let (command, providers) = (cmd.clone(), rt.providers.clone());
            checked.resources.check(&providers, target_backend_id)?;
            rt.store.db.call(move |db| {
                checked.check(db)?;
                context::writable(db, &checked.active.session_id)?;
                if select {
                    selection::validate(db, &command, &providers)?;
                }
                Ok(())
            })?;
            let mut token = entry.control.token.lock().map_err(|_| Error::Stopped)?;
            require(!token.is_cancelled())?;
            let effort = match cmd {
                C::SelectTurnModel { effort, .. } => effort.clone(),
                _ => None,
            };
            mailbox.request = Some((index, Reply(Some(reply.clone()), select), effort));
            entry.control.steer().drain_preempted();
            entry.control.block_partial(&token);
            if !selecting {
                std::mem::take(&mut *token).cancel();
            }
            drop(token);
            drop(mailbox);
            rt.providers.observe(LoopbackStage::Manual)?;
            return Ok(true);
        }
        Ok(false)
    }
}
pub(super) struct Reply(Option<mpsc::SyncSender<Result<A>>>, bool);
impl Reply {
    pub(super) fn send(mut self, res: Result<A>) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(res);
        }
    }
}
impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(Err(Error::Stale));
        }
    }
}
impl Host {
    pub(super) fn manual(&mut self, runtime: &mut agent::TurnRuntime) -> Result<Option<Reply>> {
        let request = {
            let mut pending = self.control.manual.lock().map_err(|_| Error::Stopped)?;
            pending.lane = None;
            pending.request.take()
        };
        let Some((target_slot_index, reply, effort)) = request else {
            return Ok(None);
        };
        self.token = self
            .control
            .token
            .lock()
            .map_err(|_| Error::Stopped)?
            .clone();
        let attempt = runtime.state().epoch();
        if reply.1 {
            self.lane.manual_effort = Some((target_slot_index, effort));
        }
        require(!self.token.is_cancelled() && !self.lane.has_tool())?;
        let slot = self
            .lane
            .state
            .chain()
            .slot(target_slot_index)
            .ok_or(Error::Invalid)?
            .clone();
        let target_input_budget = self.rt.store.db.call(move |db| {
            context::input_budget(db, &slot.backend_id.to_string().into(), &slot.model_id)
        })?;
        let capsule_required_tokens = self.lane.text.len() as u32;
        runtime
            .control(
                self,
                Input::ManualSwitch {
                    target_slot_index,
                    expected_epoch: Some(attempt),
                    capsule_required_tokens,
                    target_input_budget,
                },
            )
            .map_err(|_| Error::Stale)?;
        require(self.lane.pending.is_some() && runtime.state().epoch() != attempt)?;
        self.output.clear();
        Ok(Some(reply))
    }
    pub(super) fn acknowledge_switch(&self, reply: Reply) {
        let a = &self.lane.active;
        if reply.1 {
            let (s, b) = (a.session_id.clone(), a.summary.bot_id.clone());
            reply.send(self.rt.store.db.call(move |db| selection::ack(db, &s, &b)));
            return;
        }
        reply.send(Ok(A::TurnBackendSwitched {
            session_id: a.session_id.clone(),
            bot_id: a.summary.bot_id.clone(),
            new_attempt_epoch: Some(a.summary.attempt_epoch),
            applied_policy: MidTurnSwitchPolicy::AbortAndHandoff,
        }));
    }
}

#[cfg(test)]
pub(super) const BARRIER_START: u8 = 1;
#[cfg(test)]
pub(super) const BARRIER_PREPARE: u8 = 2;
#[cfg(test)]
type BarrierHook = (u8, String, mpsc::SyncSender<()>, mpsc::Receiver<()>);
#[cfg(test)]
static TEST_BARRIER: Mutex<Option<BarrierHook>> = Mutex::new(None);
#[cfg(test)]
pub(super) fn test_barrier_hit(stage: u8, sid: &SessionId) {
    let h = TEST_BARRIER
        .lock()
        .ok()
        .and_then(|mut g| g.take_if(|x| x.0 == stage && x.1 == sid.as_str()));
    if let Some((_, _, tx, rx)) = h {
        let _ = (tx.send(()), rx.recv());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AppKey;
    use crate::transport::{Client, Request, serve_observed_loopback};
    use serde_json::{Value, from_value, json, to_value};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
    type Ctx<'a> = (
        &'a std::path::Path,
        &'a [String; 2],
        &'a [Arc<AtomicUsize>; 2],
    );
    const KEY: [u8; 32] = [66; 32];
    const WAIT: Duration = Duration::from_secs(5);
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    fn rpc(c: &mut Client, k: &str, v: Value) -> Test<Value> {
        let f = from_value(json!({"type": k, "request_id": fresh(), k: v}))?;
        Ok(to_value(c.ping(f)?)?)
    }
    fn run_case(case: u8) -> Test {
        let _lock = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::Builder::new().prefix("hx-d66-").tempdir()?;
        let (run, stop) = (tmp.path().join("run"), Arc::new(AtomicBool::new(false)));
        let (sock, mut srvs) = (run.join("daemon.sock"), Vec::new());
        let hits = [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))];
        for (i, m) in ["s0", "s1"].into_iter().enumerate() {
            let l = TcpListener::bind("127.0.0.1:0")?;
            let (addr, h, s) = (l.local_addr()?, hits[i].clone(), stop.clone());
            let r = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{m}\"}}}}]}}\n\ndata: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
            );
            let th = thread::spawn(move || {
                while let Ok((mut io, _)) = l.accept()
                    && !s.load(Ordering::Acquire)
                {
                    h.fetch_add(1, Ordering::AcqRel);
                    let _ = (io.read(&mut [0u8; 8192]), io.write_all(r.as_bytes()));
                }
            });
            srvs.push((addr, th));
        }
        let (u0, u1) = (Uuid::now_v7(), Uuid::now_v7());
        let b = [u0.to_string(), u1.to_string()];
        let data = serde_json::to_vec(&json!([
            {"id": u0, "model": "m0", "api": "chat", "address": srvs[0].0, "composer": false},
            {"id": u1, "model": "m1", "api": "chat", "address": srvs[1].0, "composer": false}
        ]))?;
        let (mtx, rx) = mpsc::sync_channel(4);
        let hook = Arc::new(move |s| {
            let _ = matches!(s, LoopbackStage::Manual).then(|| mtx.send(()));
            Ok(())
        });
        let ctrl = LoopbackControls {
            clock: Default::default(),
            hook,
        };
        let d = thread::spawn(move || serve_observed_loopback(&run, KEY, &data, ctrl));
        let res = drive(case, (&sock, &b, &hits), &rx);
        let _ = TEST_BARRIER.lock().ok().and_then(|mut g| g.take());
        let _ = Client::connect(&sock, &AppKey::new(KEY))
            .and_then(|mut c| c.request(&Request::Shutdown));
        stop.store(true, Ordering::Release);
        let _ = d.join();
        srvs.into_iter().for_each(|(a, t)| {
            let _ = (TcpStream::connect(a), t.join());
        });
        res
    }
    fn drive(case: u8, (sock, b, hits): Ctx<'_>, rx: &mpsc::Receiver<()>) -> Test {
        let dl = Instant::now() + WAIT;
        let mut c = loop {
            if let Ok(c) = Client::connect(sock, &AppKey::new(KEY)) {
                break c;
            }
            require(Instant::now() < dl)?;
            thread::yield_now();
        };
        let bot0 = &rpc(&mut c, "query", json!({"op":"list_bots"}))?["result"]["bots"][0];
        let bot = bot0["bot_id"].as_str().ok_or("bot")?.to_owned();
        let cid = bot0["fallback_chain_id"].as_str().ok_or("cid")?.to_owned();
        let upsert = |c: &mut Client, ord: [usize; 2]| -> Test<u64> {
            let slots: Vec<_> = ord.into_iter().map(|i| json!({"backend_id":b[i],"model_id":if i==0{"m0"}else{"m1"},"health":{"kind":"ready"}})).collect();
            Ok(rpc(c, "command", json!({"op":"upsert_fallback_chain","chain_id":cid,"name":"d66","shared":true,"slots":slots}))?["result"]["chain"]["updated_at_ms"].as_u64().ok_or("rev")?)
        };
        let rev = upsert(&mut c, [0, 1])?;
        let sid = rpc(&mut c, "command", json!({"op":"create_session","target":{"kind":"direct_bot","bot_id":bot},"workspace":{"kind":"unbound"},"title":null,"is_instant":true}))?["result"]["session"]["session_id"].as_str().ok_or("sid")?.to_owned();
        let ((etx, erx), (rtx, rrx)) = (mpsc::sync_channel(1), mpsc::sync_channel(1));
        let st = [BARRIER_START, BARRIER_PREPARE][usize::from(case == 1)];
        *TEST_BARRIER.lock().map_err(|_| Error::Stopped)? = Some((st, sid.clone(), etx, rrx));
        let tid = rpc(&mut c, "command", json!({"op":"send_message","session_id":sid,"text":"hi","attachments":[],"mentions":[],"override_backend_id":null,"override_model_id":null}))?["result"]["dispatched_turn_ids"][0].as_str().ok_or("tid")?.to_owned();
        erx.recv_timeout(WAIT)?;
        let sel = |i: usize, r: u64| json!({"op":"select_turn_model","session_id":sid,"bot_id":bot,"backend_id":b[i],"model_id":if i==0{"m0"}else{"m1"},"effort":null,"expected_rev":r,"policy":"abort_and_handoff"});
        let spawn_sel = |i: usize, r: u64| {
            let (sk, v) = (sock.to_path_buf(), sel(i, r));
            thread::spawn(move || rpc(&mut Client::connect(&sk, &AppKey::new(KEY))?, "command", v))
        };
        let (w0, w1, want_msg) = match case {
            0 | 1 => {
                let mut exp = rev;
                if case == 0 {
                    exp = upsert(&mut c, [1, 0])?;
                }
                let req = spawn_sel(1, exp);
                rx.recv_timeout(WAIT)?;
                rtx.send(())?;
                let ack = req.join().map_err(|_| "j")??;
                let (r, cap) = (&ack["result"]["resolution"], &ack["result"]["handoff"]);
                assert!(r["session_id"] == sid && r["bot_id"] == bot);
                assert!(r["next_turn_backend_id"] == b[1] && cap["to_backend_id"] == b[1]);
                assert!(r["next_turn_model_id"] == "m1" && cap["to_model_id"] == "m1");
                assert!(r["next_turn_effort"].is_null() && cap["to_effort"].is_null());
                assert!(r["applied_policy"] == "abort_and_handoff" && r["rev"] == exp);
                (0, 1, Some("s1"))
            }
            2 => {
                let err = rpc(&mut c, "command", sel(0, rev))?;
                assert_eq!(err["error"]["code"], "backend_unavailable");
                rtx.send(())?;
                (1, 0, Some("s0"))
            }
            _ => {
                let req = spawn_sel(1, rev);
                rx.recv_timeout(WAIT)?;
                let q = json!({"op":"cancel_turn","session_id":sid,"turn_id":tid});
                assert_eq!(rpc(&mut c, "command", q)?["result"]["turn_id"], tid);
                rtx.send(())?;
                assert_eq!(req.join().map_err(|_| "j")??["error"]["code"], "conflict");
                (0, 0, None)
            }
        };
        let lq = json!({"op":"load_session","session_id":sid});
        let entries = loop {
            let s = rpc(&mut c, "query", lq.clone())?;
            let sm = &s["result"]["snapshot"];
            if sm["summary"]["is_running"] == false && sm["active_turns"] == json!([]) {
                break sm["entries"].clone();
            }
            require(Instant::now() < dl)?;
            thread::yield_now();
        };
        assert_eq!(hits[0].load(Ordering::Acquire), w0);
        assert_eq!(hits[1].load(Ordering::Acquire), w1);
        let got = entries
            .as_array()
            .and_then(|es| es.iter().find(|e| e["kind"]["kind"] == "assistant_message"));
        assert_eq!(got.and_then(|e| e["kind"]["text"].as_str()), want_msg);
        Ok(())
    }
    #[test]
    fn window1_selecting_abort_and_handoff_skips_slot0() -> Test {
        run_case(0)
    }
    #[test]
    fn window2_opening_abort_and_handoff_short_circuits_prepare() -> Test {
        run_case(1)
    }
    #[test]
    fn window1_selecting_self_switch_slot0_returns_exhausted() -> Test {
        run_case(2)
    }
    #[test]
    fn window1_cancel_preempts_queued_manual_switch_without_hang() -> Test {
        run_case(3)
    }
}
