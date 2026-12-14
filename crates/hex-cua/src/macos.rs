//! Only this module constructs a native adapter. The executable is embedded
//! at build time, never resolved from caller data, PATH, a bundle ID or a PID.
use crate::*;
use hex_core::SecretRedactor;
use std::{
    fs::OpenOptions,
    io::{self, BufRead, BufReader, PipeReader, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlledApp {
    AppKit,
    SwiftUi,
}
impl ControlledApp {
    fn name(self) -> &'static str {
        match self {
            Self::AppKit => "kit",
            Self::SwiftUi => "swift",
        }
    }
}
impl Controller {
    pub fn acquire_macos(
        &self,
        key: RunKey,
        app: ControlledApp,
        redactor: SecretRedactor,
    ) -> Result<CuaLeaseGuard, Denial> {
        self.acquire_from(key, Native::new(app), redactor, Source::OwnedMac)
    }
}

type ReaderThread = thread::JoinHandle<Result<(), Denial>>;
type ReaderFactory = fn(PipeReader, mpsc::SyncSender<String>) -> io::Result<ReaderThread>;
fn start_reader(out: PipeReader, tx: mpsc::SyncSender<String>) -> io::Result<ReaderThread> {
    thread::Builder::new().spawn(move || {
        let mut reader = BufReader::new(out);
        loop {
            let mut line = String::new();
            let n = reader
                .by_ref()
                .take(512)
                .read_line(&mut line)
                .map_err(|_| Denial::Offline)?;
            if n == 0 {
                return Ok(());
            }
            if line.pop() != Some('\n') {
                return Err(Denial::PlatformFault);
            }
            tx.try_send(line).map_err(|_| Denial::Offline)?;
        }
    })
}

fn failure(error: &str) -> Option<Denial> {
    Some(match error {
        "permission" => Denial::Permission,
        "identity" => Denial::Identity,
        "bounds" => Denial::Bounds,
        "offline" => Denial::Offline,
        "unsupported" => Denial::NotImplemented,
        "role" => Denial::UnknownRole,
        "subrole" => Denial::UnknownSubrole,
        "focus" => Denial::UnknownFocus,
        "sensitive" => Denial::Sensitive,
        "disturbed" => Denial::Disturbed,
        "drift" => Denial::Drift,
        "disabled" => Denial::NotSettable,
        "timeout" => Denial::Timeout,
        "cannotComplete" => Denial::CannotComplete,
        "ax" => Denial::AxError,
        _ => return None,
    })
}

fn settle(dispatch: &mut Dispatch<'_>, expected: u64, line: &str) -> Result<(), Denial> {
    let parts: Vec<_> = line.split(' ').collect();
    let [status, sequence, code] = parts.as_slice() else {
        return Err(Denial::Unconfirmed);
    };
    if *sequence != expected.to_string() {
        return Err(Denial::Unconfirmed);
    }
    match *status {
        "sent" => {
            dispatch.settle_native(true)?;
            if *code == "ok" {
                Ok(())
            } else {
                Err(failure(code).unwrap_or(Denial::Unconfirmed))
            }
        }
        "unsent" => {
            let reason = failure(code).ok_or(Denial::Unconfirmed)?;
            dispatch.settle_native(false)?;
            Err(reason)
        }
        _ => Err(Denial::Unconfirmed),
    }
}

struct Helper {
    process: Child,
    lines: mpsc::Receiver<String>,
    reader: Option<ReaderThread>,
    sequence: u64,
    dir: Option<tempfile::TempDir>,
}
impl Helper {
    fn start(app: ControlledApp) -> Result<Self, Denial> {
        #[cfg(test)]
        let base = std::env::var_os("HEX_CUA_FIXTURE_DIR")
            .map(std::path::PathBuf::from)
            .ok_or(Denial::Offline)?;
        #[cfg(not(test))]
        let base = std::env::temp_dir();
        let dir = tempfile::Builder::new()
            .prefix("hex-cua-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(base)
            .map_err(|_| Denial::Offline)?;
        let path = dir.path().join("hex-cua-ax");
        {
            let mut exe = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o700)
                .open(&path)
                .map_err(|_| Denial::Offline)?;
            exe.write_all(include_bytes!(concat!(env!("OUT_DIR"), "/hex-cua-ax")))
                .map_err(|_| Denial::Offline)?;
        }
        let mut command = Command::new(path);
        command
            .args(["controller", app.name()])
            .env_clear()
            .env("TMPDIR", dir.path());
        Self::connect(command, Some(dir), start_reader)
    }
    fn connect(
        mut command: Command,
        dir: Option<tempfile::TempDir>,
        reader: ReaderFactory,
    ) -> Result<Self, Denial> {
        // Nothing that can return Err remains between spawn and transferring
        // ownership to Native. Reader failure before spawn cannot orphan a host.
        let (out, writer) = io::pipe().map_err(|_| Denial::Offline)?;
        let (tx, lines) = mpsc::sync_channel(4);
        let reader = reader(out, tx).map_err(|_| Denial::Offline)?;
        let process = command
            .stdin(Stdio::piped())
            .stdout(writer)
            .stderr(Stdio::null())
            .spawn();
        drop(command); // close the parent's writer, even on a spawn error
        let Ok(process) = process else {
            let _ = reader.join();
            return Err(Denial::Offline);
        };
        Ok(Self {
            process,
            lines,
            dir,
            reader: Some(reader),
            sequence: 0,
        })
    }
    fn send(&mut self, cmd: &str) -> Result<(), Denial> {
        let input = self.process.stdin.as_mut().ok_or(Denial::Offline)?;
        writeln!(input, "{cmd}").map_err(|_| Denial::Offline)
    }
    fn receive(&self) -> Result<String, Denial> {
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(1))
            .map_err(|e| match e {
                mpsc::RecvTimeoutError::Timeout => Denial::Timeout,
                mpsc::RecvTimeoutError::Disconnected => Denial::Offline,
            })?;
        if let Some(error) = line.strip_prefix("error ") {
            return Err(failure(error).unwrap_or(Denial::PlatformFault));
        }
        Ok(line)
    }
    fn rpc(&mut self, cmd: &str) -> Result<String, Denial> {
        self.send(cmd)?;
        self.receive()
    }
    fn close(&mut self) -> Result<Stats, Denial> {
        // EOF also cancels a prepared but not issued write. Never send a
        // control command that could be mistaken for a value or an action.
        drop(self.process.stdin.take());
        let line = self.receive()?;
        let stats = Stats::parse(&line)?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(500) {
            if let Some(status) = self.process.try_wait().map_err(|_| Denial::Offline)? {
                if !status.success() || !stats.closed {
                    return Err(Denial::Offline);
                }
                self.reader
                    .take()
                    .ok_or(Denial::Offline)?
                    .join()
                    .map_err(|_| Denial::Offline)??;
                if self.lines.try_recv().is_ok() {
                    return Err(Denial::PlatformFault);
                }
                if let Some(dir) = self.dir.take() {
                    dir.close().map_err(|_| Denial::Offline)?;
                }
                return Ok(stats);
            }
            thread::sleep(Duration::from_millis(5));
        }
        Err(Denial::Timeout)
    }
}
impl Drop for Helper {
    fn drop(&mut self) {
        if !matches!(self.process.try_wait(), Ok(Some(_))) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
}

fn field<T: std::str::FromStr>(s: &str) -> Result<T, Denial> {
    s.parse().map_err(|_| Denial::PlatformFault)
}
#[derive(Debug, PartialEq, Eq)]
struct Stats {
    closed: bool,
    host_started: bool,
    trusted: bool,
    focus_available: bool,
    front_available: bool,
    cursor_available: bool,
    stable: bool,
    completed: u64,
    samples: u64,
    max_gap_us: u64,
    dispatches: u64,
}
impl Stats {
    fn parse(line: &str) -> Result<Self, Denial> {
        let parts: Vec<_> = line.split(' ').collect();
        let [
            "closed",
            closed,
            started,
            trusted,
            focus,
            front,
            cursor,
            stable,
            samples,
            completed,
            gap,
            count,
        ] = parts.as_slice()
        else {
            return Err(Denial::PlatformFault);
        };
        Ok(Self {
            closed: field(closed)?,
            host_started: field(started)?,
            trusted: field(trusted)?,
            focus_available: field(focus)?,
            front_available: field(front)?,
            cursor_available: field(cursor)?,
            stable: field(stable)?,
            completed: field(completed)?,
            samples: field(samples)?,
            max_gap_us: field(gap)?,
            dispatches: field(count)?,
        })
    }
}
const STAGES: [&str; 9] = [
    "budget",
    "trust",
    "front",
    "cursor",
    "appRef",
    "appOwner",
    "focusRef",
    "focusOwner",
    "pin",
];
#[derive(Debug)]
struct Preflight {
    complete: bool,
    stages: Vec<(&'static str, Option<i32>, u64)>,
}
impl Preflight {
    fn parse(line: &str) -> Result<Self, Denial> {
        let mut parts = line.split(' ');
        if parts.next() != Some("preflight") {
            return Err(Denial::PlatformFault);
        }
        let complete = field(parts.next().ok_or(Denial::PlatformFault)?)?;
        let mut stages = Vec::new();
        for (i, entry) in parts.enumerate() {
            let stage = *STAGES.get(i).ok_or(Denial::PlatformFault)?;
            let fields: Vec<_> = entry.split(',').collect();
            let [name, code, us] = fields.as_slice() else {
                return Err(Denial::PlatformFault);
            };
            if *name != stage {
                return Err(Denial::PlatformFault);
            }
            let ax = match stage {
                "trust" | "front" | "cursor" | "pin" if *code == "-" => None,
                "budget" | "appRef" | "appOwner" | "focusRef" | "focusOwner" => {
                    let raw = field(code)?;
                    if !matches!(raw, 0 | -25214..=-25200) {
                        return Err(Denial::PlatformFault);
                    }
                    Some(raw)
                }
                _ => return Err(Denial::PlatformFault),
            };
            stages.push((stage, ax, field(us)?));
        }
        let trace = Self { complete, stages };
        if trace.stages.is_empty()
            || (complete
                && (trace.stages.len() != STAGES.len()
                    || trace
                        .stages
                        .iter()
                        .any(|(_, c, _)| c.is_some_and(|v| v != 0))))
        {
            return Err(Denial::PlatformFault);
        }
        Ok(trace)
    }
}
#[cfg(test)]
enum ProbeEvent {
    Start(Preflight),
    Effect(Effect),
    End(Stats),
}
struct Native {
    app: ControlledApp,
    helper: Option<Helper>,
    start: fn(ControlledApp) -> Result<Helper, Denial>,
    #[cfg(test)]
    report: Option<mpsc::Sender<ProbeEvent>>,
}
impl Native {
    fn new(app: ControlledApp) -> Self {
        Self {
            app,
            helper: None,
            start: Helper::start,
            #[cfg(test)]
            report: None,
        }
    }
    fn helper(&mut self) -> Result<&mut Helper, Denial> {
        self.helper.as_mut().ok_or(Denial::Offline)
    }
    fn handshake(&mut self) -> Result<(), Denial> {
        let trace = Preflight::parse(&self.helper()?.receive()?)?;
        let complete = trace.complete;
        #[cfg(test)]
        if let Some(tx) = &self.report {
            let _ = tx.send(ProbeEvent::Start(trace));
        }
        if self.helper()?.receive()? != "opened" || !complete {
            return Err(Denial::Offline);
        }
        Ok(())
    }
    fn parse(&self, line: &str) -> Result<Observation, Denial> {
        let parts: Vec<_> = line.split(' ').collect();
        let [
            "observed",
            app,
            role,
            sub,
            pid,
            launch,
            window,
            element,
            front,
            x,
            y,
            focus,
            focused,
            enabled,
            inside,
            owned,
            trusted,
        ] = parts.as_slice()
        else {
            return Err(Denial::PlatformFault);
        };
        if *app != self.app.name() {
            return Err(Denial::Identity);
        }
        let app = match *app {
            "kit" => AppIdentity::OwnedAppKit,
            "swift" => AppIdentity::OwnedSwiftUi,
            _ => return Err(Denial::Identity),
        };
        let (role, subrole) = match (app, *role, *sub) {
            (AppIdentity::OwnedSwiftUi, "AXButton", "HexSwiftActionButton")
            | (AppIdentity::OwnedAppKit, "AXButton", "HexActionButton") => {
                (ControlRole::Button, Subrole::ActionButton)
            }
            (AppIdentity::OwnedAppKit, "AXTextField", "HexPlainText") => {
                (ControlRole::TextField, Subrole::PlainText)
            }
            _ => return Err(Denial::UnknownSubrole),
        };
        // "observed" is the positive attestation emitted only after the Swift
        // side checks exact AX booleans, geometry, trust and CFEqual pins.
        Ok(Observation {
            binding: Binding {
                app,
                pid: field(pid)?,
                launch: field(launch)?,
                window: field(window)?,
                element: field(element)?,
            },
            role: Some(role),
            subrole: Some(subrole),
            focused: Some(field(focused)?),
            system_focus: Some(field(focus)?),
            foreground_pid: field(front)?,
            cursor: Some((field(x)?, field(y)?)),
            authorized: field(owned)?,
            trusted: field(trusted)?,
            in_bounds: field(inside)?,
            enabled: field(enabled)?,
        })
    }
}
impl AxPlatform for Native {
    fn observe(&mut self, role: ControlRole) -> Result<Observation, Denial> {
        let cmd = match (self.app, role) {
            (ControlledApp::AppKit | ControlledApp::SwiftUi, ControlRole::Button) => {
                "observe button"
            }
            (ControlledApp::AppKit, ControlRole::TextField) => "observe field",
            _ => return Err(Denial::Unsupported),
        };
        if self.helper.is_none() {
            self.helper = Some((self.start)(self.app)?);
            self.handshake()?;
        }
        let line = self.helper()?.rpc(cmd)?;
        self.parse(&line)
    }
    fn effect(&mut self, action: &Action) -> Result<Effect, Denial> {
        let result = match action.value() {
            Some(value) => match self.helper()?.rpc(&format!("equal {value}"))?.as_str() {
                "yes" => Ok(Effect::TextMatches(true)),
                "no" => Ok(Effect::TextMatches(false)),
                _ => Err(Denial::Unconfirmed),
            },
            None => {
                let line = self.helper()?.rpc("count")?;
                Ok(Effect::Counter(field(
                    line.strip_prefix("counter ").ok_or(Denial::Unconfirmed)?,
                )?))
            }
        };
        #[cfg(test)]
        if let (Ok(effect), Some(tx)) = (result, &self.report) {
            let _ = tx.send(ProbeEvent::Effect(effect));
        }
        result
    }
    fn act(&mut self, a: &Action, dispatch: &mut Dispatch<'_>) -> Result<(), Denial> {
        let helper = self.helper()?;
        if helper.rpc("prepare")? != "ready" {
            return Err(Denial::Drift);
        }
        let cmd = a
            .value()
            .map_or_else(|| "press".to_owned(), |s| format!("set {s}"));
        helper.sequence = helper.sequence.checked_add(1).ok_or(Denial::Bounds)?;
        let sequence = helper.sequence;
        let request = format!("{sequence} {cmd}");
        dispatch.reserve_native()?;
        let reply = helper.rpc(&request)?;
        settle(dispatch, sequence, &reply)
    }
    fn cleanup(&mut self) -> Result<(), Denial> {
        if let Some(mut h) = self.helper.take() {
            let stats = h.close()?;
            #[cfg(test)]
            if let Some(tx) = self.report.take() {
                let _ = tx.send(ProbeEvent::End(stats));
            }
            #[cfg(not(test))]
            let _ = stats;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
