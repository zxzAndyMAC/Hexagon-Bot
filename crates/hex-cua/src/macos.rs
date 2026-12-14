//! Only this module constructs a native adapter. The executable is embedded
//! at build time, never resolved from caller data, PATH, a bundle ID or a PID.
use crate::*;
use hex_core::SecretRedactor;
use std::{
    fs::OpenOptions,
    io::{BufRead, BufReader, Read, Write},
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

struct Helper {
    process: Child,
    lines: mpsc::Receiver<String>,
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
        let process = Command::new(path)
            .args(["controller", app.name()])
            .env_clear()
            .env("TMPDIR", dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Denial::Offline)?;
        let (tx, lines) = mpsc::sync_channel(4);
        let mut helper = Self {
            process,
            lines,
            dir: Some(dir),
        };
        let out = helper.process.stdout.take().ok_or(Denial::Offline)?;
        thread::Builder::new()
            .spawn(move || {
                let mut reader = BufReader::new(out);
                loop {
                    let mut line = String::new();
                    if reader.by_ref().take(512).read_line(&mut line).is_err()
                        || !line.ends_with('\n')
                    {
                        break;
                    }
                    line.pop();
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| Denial::Offline)?;
        Ok(helper)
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
            return Err(match error {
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
                "ax" => Denial::AxError,
                _ => Denial::PlatformFault,
            });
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
                self.dir
                    .take()
                    .ok_or(Denial::Offline)?
                    .close()
                    .map_err(|_| Denial::Offline)?;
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
struct Native {
    app: ControlledApp,
    helper: Option<Helper>,
    #[cfg(test)]
    report: Option<mpsc::Sender<Stats>>,
}
impl Native {
    fn new(app: ControlledApp) -> Self {
        Self {
            app,
            helper: None,
            #[cfg(test)]
            report: None,
        }
    }
    fn helper(&mut self) -> Result<&mut Helper, Denial> {
        self.helper.as_mut().ok_or(Denial::Offline)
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
        let (role, subrole) = match (*role, *sub) {
            ("AXButton", "HexActionButton") => (ControlRole::Button, Subrole::ActionButton),
            ("AXTextField", "HexPlainText") => (ControlRole::TextField, Subrole::PlainText),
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
            self.helper = Some(Helper::start(self.app)?);
            if self.helper()?.receive()? != "opened" {
                return Err(Denial::Offline);
            }
        }
        let line = self.helper()?.rpc(cmd)?;
        self.parse(&line)
    }
    fn effect(&mut self, action: &Action) -> Result<Effect, Denial> {
        match action.value() {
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
        }
    }
    fn act(&mut self, a: &Action, dispatch: &mut Dispatch<'_>) -> Result<(), Denial> {
        let helper = self.helper()?;
        if helper.rpc("prepare")? != "ready" {
            return Err(Denial::Drift);
        }
        let cmd = a
            .value()
            .map_or_else(|| "press".to_owned(), |s| format!("set {s}"));
        dispatch.issue()?;
        if helper.rpc(&cmd)? != "sent" {
            return Err(Denial::Unconfirmed);
        }
        Ok(())
    }
    fn cleanup(&mut self) -> Result<(), Denial> {
        if let Some(mut h) = self.helper.take() {
            let stats = h.close()?;
            #[cfg(test)]
            if let Some(tx) = self.report.take() {
                let _ = tx.send(stats);
            }
            #[cfg(not(test))]
            let _ = stats;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{id, key};

    #[test]
    fn malformed_or_unpinned_metadata_is_never_filled_in() -> Result<(), Denial> {
        let p = Native::new(ControlledApp::AppKit);
        let line =
            "observed kit AXButton HexActionButton 1 2 3 4 5 6 7 8 false true true true true";
        let action = Action::press(ControlRole::Button);
        p.parse(line)?.check(&action)?;
        for invalid in [
            line.replace("kit", "swift"),
            line.replace("AXButton", "AXUnknown"),
            line.replace("HexActionButton", "AXUnknown"),
            line.replace("false", "?"),
            line.replace("false", "true"),
            line.replace(" true", " false"),
            format!("{line} extra"),
            line.replace("false ", ""),
        ] {
            assert!(p.parse(&invalid).and_then(|o| o.check(&action)).is_err());
        }
        Ok(())
    }

    #[test]
    fn native_adapter_blocks_unlisted_actions_without_launch() -> Result<(), Denial> {
        let c = Controller::testing(Duration::from_secs(1), Duration::from_secs(2));
        let guard = c.acquire_macos(key(), ControlledApp::SwiftUi, SecretRedactor::new())?;
        for role in [
            ControlRole::Password,
            ControlRole::Terminal,
            ControlRole::Editor,
            ControlRole::SystemCredentials,
            ControlRole::Unknown,
        ] {
            assert_eq!(
                guard.execute(id(1), Action::press(role)),
                StepResult::Rejected(Denial::Unsupported)
            );
        }
        let mut p = Native::new(ControlledApp::SwiftUi);
        assert!(matches!(
            p.observe(ControlRole::TextField),
            Err(Denial::Unsupported)
        ));
        assert!(p.helper.is_none());
        assert_eq!(
            guard.stop().wait(Duration::from_secs(3))?.outcome,
            StopOutcome::Stopped
        );
        Ok(())
    }

    fn record(line: String) -> Result<(), Denial> {
        SecretRedactor::new()
            .inspect(&line)
            .map_err(|_| Denial::Sensitive)?;
        writeln!(std::io::stdout().lock(), "{line}").map_err(|_| Denial::Offline)
    }

    /// One pass. A safe refusal is an observation, never an acceptance.
    #[test]
    #[ignore = "explicit opt-in, local nonactivating synthetic children only"]
    fn real_macos() -> Result<(), Denial> {
        if std::env::var("HEX_CUA_NATIVE").as_deref() != Ok("owned-offscreen-only") {
            return Err(Denial::Permission);
        }
        let c = Controller::default();
        let mut ordinal = 0;
        for app in [ControlledApp::AppKit, ControlledApp::SwiftUi] {
            let mut p = Native::new(app);
            let (tx, rx) = mpsc::channel();
            p.report = Some(tx);
            let guard = c.acquire_from(key(), p, SecretRedactor::new(), Source::OwnedMac)?;
            assert_eq!(c.snapshot().source, Some(Source::OwnedMac));
            let mut verified = 0;
            let mut denied = 0;
            for action in [
                Action::press(ControlRole::Unknown),
                Action::write(ControlRole::Password, "fixture"),
                Action::press(ControlRole::Editor),
                Action::press(ControlRole::Terminal),
                Action::press(ControlRole::SystemCredentials),
            ] {
                assert_eq!(
                    guard.execute(id(ordinal), action),
                    StepResult::Rejected(Denial::Unsupported)
                );
                denied += 1;
            }
            let mut halt = false;
            let mut unknown = false;
            let mut actions = vec![Action::press(ControlRole::Button)];
            if app == ControlledApp::AppKit {
                actions.push(Action::write(ControlRole::TextField, "synthetic sample"));
            }
            for action in actions {
                ordinal += 1;
                let kind = action.kind;
                let start = Instant::now();
                let result = guard.execute(id(ordinal), action);
                let elapsed = start.elapsed().as_micros();
                record(format!(
                    "app={app:?} attempt={ordinal} kind={kind:?} result={result:?} elapsed_us={elapsed}"
                ))?;
                match result {
                    StepResult::Verified => verified += 1,
                    StepResult::Rejected(_) => {
                        halt = true;
                        break;
                    }
                    StepResult::OutcomeUnknown(_) => {
                        halt = true;
                        unknown = true;
                        break;
                    }
                }
            }
            let stop = guard.stop();
            let accept = stop.accepted.outcome;
            let _ = stop.wait(Duration::from_secs(3))?;
            let phase = c.snapshot().phase;
            record(format!(
                "app={app:?} denied={denied} verified={verified} stop={accept:?} phase={phase:?}"
            ))?;
            let stats = rx
                .recv_timeout(Duration::from_secs(1))
                .map_err(|_| Denial::Offline)?;
            record(format!("{stats:?}"))?;
            assert_eq!(phase, Phase::Stopped);
            assert!(stats.closed);
            if !unknown {
                assert_eq!(stats.dispatches, verified)
            }
            if verified > 0 && !halt {
                assert!(
                    stats.host_started
                        && stats.trusted
                        && stats.focus_available
                        && stats.stable
                        && stats.completed >= 3
                );
            }
            if halt {
                break;
            }
        }
        Ok(())
    }
}
