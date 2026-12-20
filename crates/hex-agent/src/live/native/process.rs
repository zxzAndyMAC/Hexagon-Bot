use super::*;
use nix::{
    errno::Errno,
    sys::signal::{Signal, killpg},
    unistd::{Pid, getpgid},
};
use std::{os::unix::process::ExitStatusExt, process::Child, time::Instant};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{ChildStdin, ChildStdout},
    sync::{mpsc, oneshot},
};

struct Group {
    child: Child,
    id: Pid,
    verified: bool,
    cancel: TurnCancel,
}
impl Group {
    fn start(cmd: &mut Command, cancel: TurnCancel) -> Result<Self> {
        Self::adopt(cmd.spawn().map_err(|_| Unavailable)?, cancel)
    }

    fn adopt(child: Child, cancel: TurnCancel) -> Result<Self> {
        let id = Pid::from_raw(child.id() as i32);
        let verified = id.as_raw() > 1 && getpgid(Some(id)) == Ok(id);
        let group = Self {
            child,
            id,
            cancel,
            verified,
        };
        if !verified {
            return Err(Denied);
        }
        Ok(group)
    }
    fn owned(&self) -> bool {
        // Darwin returns ESRCH for an exited leader even before wait. Its PID
        // is still reserved, so the originally verified group cannot be reused.
        // The host must leave SIGCHLD and exclusive wait ownership with us.
        self.verified
            && self.child.id() == self.id.as_raw() as u32
            && match getpgid(Some(self.id)) {
                Ok(id) => id == self.id,
                Err(Errno::ESRCH) => true,
                Err(_) => false,
            }
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        self.child.stdin.take();
        self.child.stdout.take();
        // No wait/try_wait until the last signal: the child still owns its PID.
        if self.owned() {
            let _ = killpg(self.id, Signal::SIGTERM);
            std::thread::sleep(Duration::from_millis(30));
        }
        if !self.owned() || killpg(self.id, Signal::SIGKILL).is_err() {
            let _ = self.child.kill();
        }
        let until = Instant::now() + Duration::from_millis(600);
        let mut status = None;
        let group = loop {
            if status.is_none() {
                match self.child.try_wait() {
                    Ok(s) => status = s,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break Cleanup::Unknown,
                }
            }
            // A group probe can be inconclusive while descendants are exiting.
            // After wait, only observe. Never signal again, even on an error.
            let probe = if status.is_some() {
                if !self.verified {
                    break Cleanup::Unknown;
                }
                match killpg(self.id, None) {
                    Err(Errno::ESRCH) => break Cleanup::Confirmed,
                    Err(_) => Cleanup::Unknown,
                    Ok(()) => Cleanup::Partial,
                }
            } else {
                Cleanup::Unknown
            };
            if Instant::now() >= until {
                break probe;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let _ = self.cancel.0.exit.set(GroupExit {
            leader_reaped: status.is_some(),
            code: status.and_then(|s| s.code()),
            signal: status.and_then(|s| s.signal()),
            group,
        });
    }
}

impl<H: LiveHost> LiveTurn<'_, H> {
    pub(in crate::live) async fn native(
        &mut self,
        mut installation: Installation,
        mut first: Outbound,
        media: Media,
        observed: &mut Observation,
    ) -> Result<()> {
        let cli = match &mut first {
            Outbound::Cli { profile, stdin } if matches!(self.session.protocol, Protocol::Cli(p) if p == *profile) =>
            {
                media.append_text(stdin)?;
                if !media.paths.is_empty() {
                    let slot = self.lane.current_slot(self.session.dispatch())?;
                    installation.attach_images(&slot.model_id, media.paths)?;
                }
                Some(*profile)
            }
            Outbound::Rpc(_) if self.session.awaiting_initialize() => None,
            _ => return Err(Denied),
        };
        let cwd = self.host.workspace(&self.session.spec.run)?;
        let mut prepared =
            prepare::command(installation, cwd, self.lane.draft.is_some(), cli).await?;
        let current = self.host.workspace(&self.session.spec.run)?;
        if prepared.command.get_current_dir() != Some(Path::new(&current)) {
            return Err(Denied);
        }
        self.check()?;
        let mut group = Group::start(&mut prepared.command, self.cancel.clone())?;
        let mut stdin = Some(
            ChildStdin::from_std(group.child.stdin.take().ok_or(Unavailable)?)
                .map_err(|_| Unavailable)?,
        );
        let mut stdout = ChildStdout::from_std(group.child.stdout.take().ok_or(Unavailable)?)
            .map_err(|_| Unavailable)?;
        let mut next = Some(first);
        let mut buf = Zeroizing::new([0u8; 8192]);
        let steer_notify = self.host.steer_notify();
        let mut acp_steer_deadline: Option<tokio::time::Instant> = None;
        loop {
            while let Some(io) = next.take() {
                self.check()?;
                let input = stdin.as_mut().ok_or(Denied)?;
                match io {
                    Outbound::Cli {
                        profile,
                        stdin: prompt,
                    } if cli == Some(profile) => {
                        input
                            .write_all(prompt.as_bytes())
                            .await
                            .map_err(|_| Unavailable)?;
                        observed.prompted = true;
                        stdin.take(); // One-shot CLI prompts end at EOF.
                    }
                    Outbound::Rpc(line) if cli.is_none() => {
                        let rpc: Value = serde_json::from_slice(&line).map_err(|_| Denied)?;
                        input.write_all(&line).await.map_err(|_| Unavailable)?;
                        if rpc["method"] == "session/prompt" {
                            observed.prompted = true;
                        }
                    }
                    _ => return Err(Denied),
                }
                next = self.take()?;
            }
            self.flush_acp_steer_events(&mut acp_steer_deadline)?;
            let steer_notified = steer_notify.as_ref().map(|n| n.notified());
            tokio::pin!(steer_notified);
            if let Some(fut) = steer_notified.as_mut().as_pin_mut() {
                fut.enable();
            }
            if cli.is_none() {
                self.try_dispatch_acp_steer(&mut stdin, &mut acp_steer_deadline)
                    .await?;
            }
            let can_poll_steer = cli.is_none()
                && steer_notify.is_some()
                && self.session.acp_in_prompt_phase()
                && self.session.steer_capability() == SteerCapability::OverlappingPrompt
                && !self.session.acp_has_pending_steer();
            let count = tokio::select! {
                biased;
                () = async {
                    if let Some(dl) = acp_steer_deadline {
                        tokio::time::sleep_until(dl).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if acp_steer_deadline.is_some() => {
                    acp_steer_deadline = None;
                    if let Some((steer_id, disposition)) = self.session.expire_acp_steer_unknown() {
                        let fence = self.session.dispatch().clone();
                        self.host.resolve_steer(&fence, &steer_id, disposition)?;
                    }
                    continue;
                }
                () = async {
                    if let Some(fut) = steer_notified.as_mut().as_pin_mut() {
                        fut.await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if can_poll_steer => {
                    self.try_dispatch_acp_steer(&mut stdin, &mut acp_steer_deadline)
                        .await?;
                    continue;
                }
                read_res = stdout.read(&mut *buf) => match read_res {
                    Ok(n) => n,
                    Err(_) => {
                        if let Some((steer_id, disposition)) = self.session.expire_acp_steer_unknown() {
                            let fence = self.session.dispatch().clone();
                            let _ = self.host.resolve_steer(&fence, &steer_id, disposition);
                        }
                        return Err(Unavailable);
                    }
                }
            };
            if count == 0 {
                self.eof()?;
                self.flush_acp_steer_events(&mut acp_steer_deadline)?;
                if self.session.terminal() != Some(&Stop::Completed) {
                    return Ok(());
                }
                break;
            }
            self.feed(&buf[..count])?;
            self.flush_acp_steer_events(&mut acp_steer_deadline)?;
            if self.session.terminal().is_some() {
                break;
            }
            next = self.take()?;
            tokio::task::yield_now().await;
        }
        drop(stdin);
        // Completion may precede CLI shutdown by seconds. Drain trailing bytes
        // without dispatching them. Keep the PID reserved through the last signal.
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            while let Ok(1..) = stdout.read(&mut *buf).await {
                tokio::task::yield_now().await;
            }
            // On Darwin an exited, unreaped leader disappears from getpgid.
            // EOF alone does not demonstrate process exit.
            #[cfg(target_os = "macos")]
            while getpgid(Some(group.id)) == Ok(group.id) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            #[cfg(not(target_os = "macos"))]
            tokio::time::sleep(Duration::from_millis(50)).await;
        })
        .await;
        drop(group);
        prepared.finish().await
    }
}

pub type NativeMailbox = mpsc::Sender<NativeTurn>;
pub type NativeSteer = mpsc::Sender<SteerPayload>;
pub type NativeResult = oneshot::Receiver<NativeReply>;

pub fn native_mailbox() -> (NativeMailbox, mpsc::Receiver<NativeTurn>) {
    mpsc::channel(2)
}

pub struct NativeTurn {
    pub prompt: String,
    pub steer: mpsc::Receiver<SteerPayload>,
    pub done: oneshot::Sender<NativeReply>,
}

impl NativeTurn {
    pub fn prepare(prompt: String) -> (Self, NativeSteer, NativeResult) {
        let (tx, steer) = mpsc::channel(8);
        let (done, reply) = oneshot::channel();
        (
            Self {
                prompt,
                steer,
                done,
            },
            tx,
            reply,
        )
    }
}

pub struct NativeReply {
    pub native_id: String,
    pub text: String,
    pub steering: Vec<(String, SteerDisposition)>,
}

/// One owner for the pipe, including partial reads interrupted by live steer.
pub(super) struct Channel {
    input: Option<ChildStdin>,
    output: tokio::io::BufReader<ChildStdout>,
    partial: Zeroizing<Vec<u8>>,
    group: Group,
}

impl Channel {
    pub(super) fn adopt(child: Child, cancel: TurnCancel) -> Result<Self> {
        let mut group = Group::adopt(child, cancel)?;
        let input = ChildStdin::from_std(group.child.stdin.take().ok_or(Unavailable)?)
            .map_err(|_| Unavailable)?;
        let output = ChildStdout::from_std(group.child.stdout.take().ok_or(Unavailable)?)
            .map_err(|_| Unavailable)?;
        Ok(Self {
            input: Some(input),
            output: tokio::io::BufReader::new(output),
            partial: Zeroizing::default(),
            group,
        })
    }

    pub(super) fn leader(&self) -> Pid {
        self.group.id
    }

    pub(super) async fn write(&mut self, frame: Value) -> Result<()> {
        let Outbound::Rpc(line) = crate::wire::rpc(frame)? else {
            return Err(Denied);
        };
        self.input
            .as_mut()
            .ok_or(Stale)?
            .write_all(&line)
            .await
            .map_err(|_| Unavailable)
    }

    pub(super) async fn exec_prompt(&mut self, text: &str) -> Result<()> {
        let mut input = self.input.take().ok_or(Stale)?;
        input
            .write_all(text.as_bytes())
            .await
            .map_err(|_| Unavailable)
    }

    pub(super) async fn read(&mut self) -> Result<Value> {
        use tokio::io::AsyncBufReadExt;
        loop {
            let bytes = self.output.fill_buf().await.map_err(|_| Unavailable)?;
            if bytes.is_empty() {
                return Err(Unavailable);
            }
            let end = bytes.iter().position(|&b| b == b'\n');
            let n = end.unwrap_or(bytes.len());
            if self.partial.len() + n > crate::stream::FRAME {
                return Err(AgentError::TooLarge);
            }
            self.partial.extend_from_slice(&bytes[..n]);
            self.output.consume(n + usize::from(end.is_some()));
            if end.is_some() {
                let frame = serde_json::from_slice::<Value>(&self.partial)
                    .map_err(|_| AgentError::InvalidFrame)?;
                self.partial.fill(0);
                self.partial.clear();
                if !frame.is_object() {
                    return Err(AgentError::InvalidFrame);
                }
                return Ok(frame);
            }
        }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.group.cancel.cancel();
        self.input.take();
    }
}

pub(super) fn alive(id: Pid) -> bool {
    if getpgid(Some(id)) != Ok(id) {
        return false;
    }
    // Linux retains a zombie's pgid until wait. Do not release its PID to probe it.
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string(format!("/proc/{id}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(") ")
                .is_some_and(|(_, tail)| !tail.starts_with(['Z', 'X']))
        })
    }
    #[cfg(not(target_os = "linux"))]
    true
}

/// Only finalized, bounded message text leaves the protocol decoder. In
/// particular, never publish partial deltas on error, truncation or EOF.
pub(super) fn sanitize(raw: &str, redactor: &SecretRedactor) -> String {
    let mut visible = Zeroizing::new(String::new());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    let _ = chars.find(|c| ('@'..='~').contains(c));
                }
                Some(']' | 'P' | '_' | '^') => {
                    let _ = chars.find(|&c| matches!(c, '\x07' | '\x1b'));
                    if chars.clone().next() == Some('\\') {
                        let _ = chars.next();
                    }
                }
                _ => {}
            },
            '\n' | '\t' => visible.push(c),
            _ if !c.is_control() => visible.push(c),
            _ => {}
        }
    }
    redactor.redact_for_diagnostic(&visible)
}

impl<H: session::NativeHost> session::Run<'_, H> {
    pub async fn send(&mut self, frame: Value) -> Result<()> {
        self.check()?;
        if let Some(end) = self.approved_until.take() {
            if end <= Instant::now() {
                return Err(Stale);
            }
            tokio::time::timeout_at(end.into(), self.pipe.write(frame))
                .await
                .map_err(|_| AgentError::Timeout)?
        } else {
            self.pipe.write(frame).await
        }
    }

    pub async fn read(&mut self) -> Result<Value> {
        let frame = self.pipe.read().await?;
        self.check()?;
        Ok(frame)
    }

    pub fn delta(&mut self, text: &Value) -> Result<()> {
        let part = text.as_str().ok_or(AgentError::InvalidFrame)?;
        if self.text.len() + part.len() > 65536 {
            return Err(AgentError::TooLarge);
        }
        self.text.push_str(part);
        Ok(())
    }
}
