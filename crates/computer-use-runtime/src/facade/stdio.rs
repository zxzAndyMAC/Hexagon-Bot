//! Observe loss of either anonymous pipe even while a synthetic adapter is
//! preparing an enqueue or the peer has stopped reading a large image.
use super::{ActionAbi, Dispatch, Facade, Host, HostEvents, Session, TargetProbe};
use crate::Carrier;
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::{fcntl_getfl, fcntl_setfl, fstat, FileType, OFlags};
use std::{
    io::{self, BufReader, Read, Write},
    os::fd::{AsFd, OwnedFd},
    sync::Arc,
};

struct Pipes {
    input: OwnedFd,
    output: OwnedFd,
    shutdown: std::io::PipeReader,
    wake: std::sync::Mutex<Option<std::io::PipeWriter>>,
}
impl Pipes {
    fn close(&self) {
        self.wake.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
    fn ready(
        &self,
        input: PollFlags,
        output: PollFlags,
        timeout: Option<&Timespec>,
    ) -> io::Result<bool> {
        // W29/C05: Darwin poll ignores hangup entirely for an empty
        // interest mask. Watch the inactive one-way endpoint in its unused
        // direction so peer closure wakes us without a writable-pipe spin.
        let input = if input.is_empty() {
            PollFlags::OUT
        } else {
            input
        };
        let output = if output.is_empty() {
            PollFlags::IN
        } else {
            output
        };
        let mut fds = [
            PollFd::new(&self.input, input),
            PollFd::new(&self.output, output),
            PollFd::new(&self.shutdown, PollFlags::IN),
        ];
        loop {
            match poll(&mut fds, timeout) {
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
                Ok(_) => break,
            }
        }
        Ok(!fds.iter().any(|fd| {
            fd.revents()
                .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
        }))
    }
    fn live(&self) -> bool {
        self.ready(
            PollFlags::empty(),
            PollFlags::empty(),
            Some(&Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            }),
        )
        .unwrap_or(false)
    }
}
struct Reader(Arc<Pipes>);
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.0.ready(PollFlags::IN, PollFlags::empty(), None)? {
            return Ok(0);
        }
        Ok(rustix::io::read(&self.0.input, buf)?)
    }
}
struct Writer(Arc<Pipes>, OFlags);
impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            if !self.0.ready(PollFlags::empty(), PollFlags::OUT, None)? {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            match rustix::io::write(&self.0.output, buf) {
                Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => continue,
                other => return Ok(other?),
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        let _ = fcntl_setfl(&self.0.output, self.1);
    }
}
type Frame = (computer_use_contract::Accepted, Option<Arc<super::Rpc>>);
fn pump(pipes: Arc<Pipes>, send: std::sync::mpsc::SyncSender<io::Result<Frame>>) {
    use computer_use_contract::{RequestReader, Signal};
    use std::sync::{
        atomic::{AtomicU8, Ordering},
        Weak,
    };
    let mut tracked: Vec<Weak<super::Rpc>> = Vec::new();
    let mut receiver = RequestReader::facade(BufReader::new(Reader(pipes.clone())));
    loop {
        let frame = match receiver.receive() {
            Ok(Some(frame)) => frame,
            Ok(None) => return,
            Err(e) => {
                if send.try_send(Err(e)).is_err() {
                    pipes.close();
                }
                return;
            }
        };
        tracked.retain(|weak| weak.strong_count() > 0);
        let mut current = None;
        let signal = frame.signal();
        match signal {
            Some(Signal::Request { id, session }) => {
                let rpc = Arc::new(super::Rpc {
                    id: id.clone(),
                    session: session.clone(),
                    state: AtomicU8::new(0),
                });
                tracked.push(Arc::downgrade(&rpc));
                current = Some(rpc);
            }
            Some(signal) => {
                // Mark only earlier, still-open calls on these same pipes.
                // Admission has already rejected malformed, duplicate and over-budget stops.
                for rpc in tracked.iter().filter_map(Weak::upgrade) {
                    let matches = match signal {
                        Signal::CancelRequest(id) => rpc.id == *id,
                        Signal::StopSession(session) => rpc.session == *session,
                        Signal::Request { .. } => unreachable!(),
                    };
                    if matches {
                        let _ =
                            rpc.state
                                .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst);
                    }
                }
                if matches!(signal, Signal::CancelRequest(_)) {
                    continue;
                }
            }
            None => {}
        }
        // C05: blocking this reader behind ordinary frames used to hide the
        // cancel behind them. On capacity exhaustion revoke the carrier and
        // wake both pipe waits; previously issued work remains uncertain.
        if send.try_send(Ok((frame, current))).is_err() {
            pipes.close();
            return;
        }
    }
}

/// Only a local authenticated embedder may choose Restored. No MCP field selects it.
#[derive(Clone, Copy)]
pub enum BindingMode {
    New,
    Restored,
}
fn local_pipe(fd: std::os::fd::BorrowedFd<'_>, access: OFlags) -> io::Result<bool> {
    let stat = fstat(fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Fifo
        || fcntl_getfl(fd)? & OFlags::RWMODE != access
    {
        return Ok(false);
    }
    // A named FIFO can be opened by a different process after authentication.
    // Darwin's pipe descriptors have no filesystem device or link. Linux
    // anonymous pipes belong to pipefs (linux/magic.h, PIPEFS_MAGIC).
    #[cfg(target_os = "macos")]
    {
        Ok(stat.st_dev == 0 && stat.st_nlink == 0)
    }
    #[cfg(target_os = "linux")]
    {
        Ok(rustix::fs::fstatfs(fd)?.f_type == 0x50495045)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Ok(false)
    }
}
/// The caller owns the supervised session and these two process-local pipes.
/// Each carrier gets one unexported controller. On EOF or write failure the
/// same C01 server notifies this binding and returns control to its supervisor.
pub fn serve_session<B: ActionAbi<Request = Dispatch>, P: TargetProbe, E: HostEvents>(
    input: impl AsFd,
    output: impl AsFd,
    session: Arc<Session<B, P>>,
    host: Arc<Host>,
    events: E,
    mode: BindingMode,
) -> io::Result<()> {
    // C05 accepts one-way local stdio. A file, terminal or socket must
    // never become a controller simply because its owner passed a descriptor.
    for (fd, access) in [
        (input.as_fd(), OFlags::RDONLY),
        (output.as_fd(), OFlags::WRONLY),
    ] {
        if !local_pipe(fd, access)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected local stdio pipes",
            ));
        }
    }
    let (shutdown, wake) = std::io::pipe()?;
    let pipes = Arc::new(Pipes {
        shutdown,
        wake: std::sync::Mutex::new(Some(wake)),
        input: input.as_fd().try_clone_to_owned()?,
        output: output.as_fd().try_clone_to_owned()?,
    });
    let old = fcntl_getfl(&pipes.output)?;
    fcntl_setfl(&pipes.output, old | OFlags::NONBLOCK)?;
    let writer = Writer(pipes.clone(), old);
    let context = Arc::new(super::RpcWindow::default());
    let guard = Arc::downgrade(&pipes);
    let rpc = Arc::downgrade(&context);
    let mut facade = Facade::new(
        session,
        host,
        events,
        // Old controller and operation handles can outlive these streams.
        // Their authority check must never keep the pipe endpoints open.
        Carrier(Arc::new(move || {
            guard.upgrade().is_some_and(|pipes| pipes.live())
                && rpc.upgrade().is_some_and(|window| !window.cancelled())
        })),
        context.clone(),
    );
    if matches!(mode, BindingMode::Restored) {
        let c = facade
            .session
            .restore(&facade.host)
            .map_err(|_| io::Error::other("Host restoration refused"))?;
        facade
            .bind(c)
            .map_err(|_| io::Error::other("Carrier binding refused"))?;
    }
    let (send, receive) = std::sync::mpsc::sync_channel(8);
    std::thread::scope(|scope| {
        let input_pipes = pipes.clone();
        let reader = scope.spawn(move || pump(input_pipes, send));
        let result = computer_use_contract::serve_facade_frames(
            || {
                let Ok(frame) = receive.recv() else {
                    return Ok(None);
                };
                let (accepted, request) = frame?;
                *context
                    .current
                    .lock()
                    .map_err(|_| io::Error::other("request state unavailable"))? = request;
                Ok(Some(accepted))
            },
            writer,
            &mut facade,
        );
        drop(receive);
        pipes.close();
        reader
            .join()
            .map_err(|_| io::Error::other("stdio reader stopped"))?;
        result
    })
}
