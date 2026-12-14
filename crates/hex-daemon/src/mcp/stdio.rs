use super::*;
use crate::platform::RunRef;
use nix::poll::{PollFd, PollFlags, poll};
use serde_json::json;
use std::{
    io::{Read, Write},
    os::fd::AsFd,
    process::{ChildStdin, ChildStdout, Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};
type Reply = mpsc::Sender<Result<Value>>;
struct Job {
    id: u64,
    bytes: Vec<u8>,
    reply: Reply,
    dispatch: Dispatch,
}
pub(super) struct Worker {
    run: RunRef,
    thread: Option<thread::JoinHandle<()>>,
    tx: Option<mpsc::SyncSender<Job>>,
    seq: AtomicU64,
}
impl Worker {
    pub fn pid(&self) -> u32 {
        self.run.owned_group() as u32
    }
    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
    pub fn spawn(server: &Server, secret: Option<Zeroizing<String>>) -> Result<Self> {
        let mut command = Command::new(&server.program);
        command
            .args(&server.args)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut redactor = SecretRedactor::new();
        if let Some(secret) = secret {
            if secret.is_empty() {
                return Err(Error::Denied);
            }
            redactor.register_canary(secret.to_string());
            command.env("MCP_CREDENTIAL", secret.as_str());
        }
        let mut run = RunRef::launch(&mut command, false)?;
        let (input, output) = run.take_stdio()?;
        let (tx, rx) = mpsc::sync_channel(16);
        let thread = thread::Builder::new()
            .name("mcp-stdio".into())
            .spawn(move || {
                // Dropping reply senders fails every outstanding caller. Never propagate
                // child diagnostics, unparsed bytes or a JSON-RPC error to persistence.
                let _ = drive(input, output, rx, redactor);
            })?;
        Ok(Self {
            run,
            thread: Some(thread),
            tx: Some(tx),
            seq: AtomicU64::new(1),
        })
    }
    pub fn send(
        &self,
        name: &str,
        args: Value,
        dispatch: Dispatch,
    ) -> Result<mpsc::Receiver<Result<Value>>> {
        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        let bytes = frame(
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}}),
        )?;
        let (reply, rx) = mpsc::channel();
        self.tx
            .as_ref()
            .ok_or(Error::Stopped)?
            .try_send(Job {
                id,
                bytes,
                reply,
                dispatch,
            })
            .map_err(|_| Error::Stopped)?;
        Ok(rx)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.tx.take();
        self.run.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
fn frame(value: Value) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&value).map_err(|_| Error::Invalid)?;
    if bytes.len() > 65535 {
        return Err(Error::Exhausted);
    }
    bytes.push(b'\n');
    Ok(bytes)
}
fn clean(v: &Value, guard: &SecretRedactor) -> bool {
    match v {
        Value::String(s) => guard.inspect(s).is_ok(),
        Value::Array(a) => a.iter().all(|v| clean(v, guard)),
        Value::Object(o) => o
            .iter()
            .all(|(k, v)| guard.inspect(k).is_ok() && clean(v, guard)),
        _ => true,
    }
}
// None means authorization was lost. Hold the connection's generation
// guard across exactly one nonblocking write. A rotation must linearize
// either before that syscall (no bytes) or after it (possibly a prefix).
fn deliver(
    input: &mut ChildStdin,
    bytes: &[u8],
    dispatch: &Dispatch,
) -> Option<std::io::Result<usize>> {
    if !dispatch.allowed() {
        return None;
    }
    let generation = dispatch.grant.lifetime.upgrade()?;
    let live = generation.lock().ok()?;
    if *live != Some(dispatch.grant.generation)
        || dispatch.revision.load(Ordering::Acquire) != dispatch.expected
    {
        return None;
    }
    Some(input.write(bytes))
}
fn drive(
    mut input: ChildStdin,
    mut output: ChildStdout,
    rx: mpsc::Receiver<Job>,
    guard: SecretRedactor,
) -> Result<()> {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    let flags = fcntl(&input, FcntlArg::F_GETFL).map_err(|_| Error::Stopped)?;
    fcntl(
        &input,
        FcntlArg::F_SETFL(OFlag::from_bits_retain(flags) | OFlag::O_NONBLOCK),
    )
    .map_err(|_| Error::Stopped)?;
    let mut pending = BTreeMap::<u64, Reply>::new();
    let mut ready = false;
    let mut line = Zeroizing::new(Vec::new());
    let mut buf = Zeroizing::new([0; 8192]);
    let mut bytes = frame(
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"hex-daemon","version":env!("CARGO_PKG_VERSION")}}}),
    )?;
    let mut cursor = 0;
    let mut sending: Option<(u64, Reply, Dispatch)> = None;
    loop {
        if cursor == bytes.len() && ready {
            match rx.try_recv() {
                Ok(job) => {
                    // Revocation or a policy/index change during the MCP
                    // initialize handshake must fence even queued calls.
                    if !job.dispatch.allowed() {
                        let _ = job.reply.send(Err(Error::Denied));
                        continue;
                    }
                    sending = Some((job.id, job.reply, job.dispatch));
                    bytes = job.bytes;
                    cursor = 0
                }
                Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
        let writing = cursor < bytes.len();
        let mut fds = [
            PollFd::new(output.as_fd(), PollFlags::POLLIN),
            PollFd::new(
                input.as_fd(),
                if writing {
                    PollFlags::POLLOUT
                } else {
                    PollFlags::empty()
                },
            ),
        ];
        match poll(&mut fds, 10_u16) {
            Ok(0) => continue,
            Ok(_) => (),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => return Err(Error::Stopped),
        }
        let read = fds[0].revents().unwrap_or(PollFlags::POLLERR);
        let write = fds[1].revents().unwrap_or(PollFlags::POLLERR);
        if writing && write.contains(PollFlags::POLLOUT) {
            #[cfg(test)]
            if sending
                .as_ref()
                .is_some_and(|(_, _, d)| !d.pressure.write_ready(cursor))
            {
                continue;
            }
            let end = (cursor + 512).min(bytes.len());
            let part = &bytes[cursor..end];
            let written = match &sending {
                Some((_, _, dispatch)) => deliver(&mut input, part, dispatch),
                None => Some(input.write(part)), // protocol handshake
            };
            match written {
                None if cursor == 0 => {
                    let (_, reply, _) = sending.take().ok_or(Error::Invalid)?;
                    let _ = reply.send(Err(Error::Denied));
                    cursor = bytes.len();
                    continue;
                }
                // A prefix cannot be retracted. Discard this channel and
                // fail every outstanding call rather than splice two frames.
                None => return Err(Error::Denied),
                Some(Ok(0)) => return Err(Error::Eof),
                Some(Ok(n)) => cursor += n,
                Some(Err(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    // Retry through poll so authority is checked again.
                }
                Some(Err(e)) => return Err(e.into()),
            }
            // Do not recognize replies to queued or partially written IDs.
            if cursor == bytes.len()
                && let Some((id, reply, _)) = sending.take()
            {
                pending.insert(id, reply);
            }
        }
        if read.contains(PollFlags::POLLIN) {
            let n = output.read(&mut *buf)?;
            if n == 0 {
                return Err(Error::Eof);
            }
            for &b in &buf[..n] {
                if b != b'\n' {
                    if line.len() >= 1048576 {
                        return Err(Error::Exhausted);
                    }
                    line.push(b);
                    continue;
                }
                let mut v: Value = serde_json::from_slice(&line).map_err(|_| Error::Invalid)?;
                line.clear();
                if v["jsonrpc"] != "2.0" {
                    return Err(Error::Invalid);
                }
                let Some(id) = v["id"].as_u64() else {
                    if v.get("id").is_none() && v["method"].is_string() {
                        continue;
                    }
                    return Err(Error::Invalid);
                };
                if !ready {
                    if id != 0 || !v["result"]["capabilities"].is_object() || !clean(&v, &guard) {
                        return Err(Error::Denied);
                    }
                    bytes = frame(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
                    cursor = 0;
                    ready = true;
                } else {
                    let tx = pending.remove(&id).ok_or(Error::Invalid)?;
                    let result = if !clean(&v, &guard) {
                        Err(Error::Denied)
                    } else if v.get("error").is_some() {
                        Err(Error::Stopped)
                    } else {
                        v.get_mut("result").map(Value::take).ok_or(Error::Invalid)
                    };
                    let _ = tx.send(result);
                }
            }
        } else if !read.is_empty() || write.intersects(PollFlags::POLLHUP | PollFlags::POLLERR) {
            return Err(Error::Eof);
        }
    }
}
