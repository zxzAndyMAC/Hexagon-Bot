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
        name: Option<&str>,
        args: Value,
        dispatch: Dispatch,
    ) -> Result<mpsc::Receiver<Result<Value>>> {
        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        let bytes = frame(match name {
            Some(name) => {
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}})
            }
            None => json!({"jsonrpc":"2.0","id":id,"method":"tools/list","params":{}}),
        })?;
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
    recheck_scope: bool,
    final_part: bool,
) -> Option<std::io::Result<usize>> {
    // Resolve Git and SQLite outside all short delivery locks. Recheck
    // on first byte, after pressure, and at the only executable boundary.
    // A successful unbind must linearize outside an authorized pipe write.
    // Do not hold a pool lock here or while consulting the writer.
    let _boundary = dispatch.boundary.read().ok()?;
    if (recheck_scope || dispatch.workspace.is_some()) && !dispatch.allowed() {
        return None;
    }
    #[cfg(test)]
    dispatch.pressure.checked();
    // No path holding the revision lock waits on a connection or SQLite.
    let generation = dispatch.grant.lifetime.upgrade()?;
    let live = generation.lock().ok()?;
    let revision = dispatch.revision.lock().ok()?;
    if *live != Some(dispatch.grant.generation) || *revision != dispatch.expected {
        return None;
    }
    let mut delivery = dispatch.delivery.lock().ok()?;
    if !matches!(*delivery, Delivery::Pending) {
        return None;
    }
    let result = input.write(bytes);
    if final_part && matches!(result,Ok(n) if n==bytes.len()) {
        *delivery = Delivery::Delivered;
    }
    Some(result)
}
// ChildStdin is a pipe. Nonblocking writes up to the POSIX minimum
// PIPE_BUF are all-or-EAGAIN. Keep the final JSON brace and newline
// together: a line reader may parse a complete value on EOF without LF.
fn chunk_end(cursor: usize, len: usize) -> usize {
    let end = (cursor + 512).min(len);
    if end == len - 1 { end - 1 } else { end }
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
    let mut pressure = false;
    let mut sending: Option<(u64, Reply, Dispatch)> = None;
    loop {
        if cursor == bytes.len() && ready {
            match rx.try_recv() {
                Ok(job) => {
                    // Revocation or a policy/index change during the MCP
                    // initialize handshake must fence even queued calls.
                    if !job.dispatch.live() {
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
            Ok(0) => {
                pressure = writing;
                continue;
            }
            Ok(_) => (),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => return Err(Error::Stopped),
        }
        let read = fds[0].revents().unwrap_or(PollFlags::POLLERR);
        let write = fds[1].revents().unwrap_or(PollFlags::POLLERR);
        if writing && !write.contains(PollFlags::POLLOUT) {
            pressure = true;
        }
        if writing && write.contains(PollFlags::POLLOUT) {
            #[cfg(test)]
            if sending
                .as_ref()
                .is_some_and(|(_, _, d)| !d.pressure.write_ready(cursor))
            {
                pressure = true;
                continue;
            }
            let end = chunk_end(cursor, bytes.len());
            let part = &bytes[cursor..end];
            let written = match &sending {
                Some((_, _, dispatch)) => deliver(
                    &mut input,
                    part,
                    dispatch,
                    cursor == 0 || pressure || end == bytes.len(),
                    end == bytes.len(),
                ),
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
                Some(Ok(n)) => {
                    pressure = n < part.len();
                    cursor += n;
                }
                Some(Err(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    pressure = true;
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
                    // An ID alone is not a receipt. A malformed envelope
                    // loses the channel and cannot establish nonexecution.
                    let failed = match (v.get("result"), v.get("error")) {
                        (Some(_), None) => false,
                        (None, Some(e))
                            if (e["code"].is_i64() || e["code"].is_u64())
                                && e["message"].is_string() =>
                        {
                            true
                        }
                        _ => return Err(Error::Invalid),
                    };
                    if v.get("method").is_some() {
                        return Err(Error::Invalid);
                    }
                    let tx = pending.remove(&id).ok_or(Error::Invalid)?;
                    let result = if !clean(&v, &guard) {
                        Err(Error::Denied)
                    } else if failed {
                        Err(Error::Stopped)
                    } else {
                        Ok(v["result"].take())
                    };
                    let _ = tx.send(result);
                }
            }
        } else if !read.is_empty() || write.intersects(PollFlags::POLLHUP | PollFlags::POLLERR) {
            return Err(Error::Eof);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn eof_never_turns_a_revoked_prefix_into_a_complete_request()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        // The reader explicitly waits for EOF and parses any remaining
        // unterminated JSON. No signal races with the final read.
        const READER: &str = r#"import json,sys
lines=sys.stdin.buffer.read().splitlines()
accepted=0
for line in lines:
 try:
  if json.loads(line)["method"]=="tools/call": accepted+=1
 except ValueError: pass
print(accepted)"#;
        for size in [512, 1024, 511, 513, 1023, 1025] {
            let encode = |n| {
                frame(
                    json!({"jsonrpc":"2.0","method":"tools/call","id":3,"params":{"name":"run","arguments":"x".repeat(n)}}),
                )
            };
            let bytes = encode(size + 1 - encode(0)?.len())?;
            assert_eq!(bytes.len(), size + 1);
            // Exercise every possible offset after a short prefix write.
            // WouldBlock must retry at the same offset. The final atomic
            // write is all-or-none on our nonblocking pipe.
            for offset in 0..size {
                let end = chunk_end(offset, bytes.len());
                assert!(end > offset && end - offset <= 512);
                assert!(end < size || end == bytes.len());
                assert_eq!(chunk_end(offset, bytes.len()), end);
                if end == bytes.len() {
                    assert!(bytes[offset..end].ends_with(b"}\n"));
                }
            }
            for revoke in [true, false] {
                let mut child = Command::new("/usr/bin/python3")
                    .env_clear()
                    .args(["-I", "-c", READER])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()?;
                let mut input = child.stdin.take().ok_or("pipe")?;
                let mut cursor = 0;
                while cursor < bytes.len() {
                    let end = chunk_end(cursor, bytes.len());
                    if revoke && end == bytes.len() {
                        break;
                    }
                    cursor += input.write(&bytes[cursor..end])?;
                }
                drop(input);
                let out = child.wait_with_output()?;
                assert!(out.status.success());
                assert_eq!(
                    String::from_utf8(out.stdout)?.trim(),
                    if revoke { "0" } else { "1" },
                    "length {size}, prefix {cursor}"
                );
            }
        }
        Ok(())
    }
}
