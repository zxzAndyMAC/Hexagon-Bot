//! P1-6A (`INV-P1BC-11`) daemon integration tests:
//! - OpenCode real probe/discovery/guide/routing unlock (`InstallRequired` -> `AuthRequired` -> `Ready`)
//! - Devin honest `UnsupportedUpstream` projection (never false-green `Ready`, blocks PTY login & symlink escape)

use hex_daemon::{
    auth::AppKey,
    platform::{Agent, devin_diagnostic_guidance, login_hint, probe},
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::{
    AgentBackendStatus, BackendDispatchReadiness, BackendExecutionReadiness, BackendUiPrimaryState,
    ClientFrame, CommandRequest as C, CommandResponse as A, ErrorCode, GuideAction,
    InstallationState, ProtocolState, QueryRequest as Q, QueryResponse as R, ServerFrame,
};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [71; 32];

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

fn write_exec(path: &Path, body: &str) -> Test {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

struct Daemon {
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Daemon {
    fn start(home: &Path) -> Test<Self> {
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let services = HostServices::default().with_home_dir(home.to_owned());
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        Ok(Self {
            sock,
            handle: Some(handle),
        })
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn command(&self, command: C) -> Test<ServerFrame> {
        let mut c = self.client()?;
        Ok(c.ping(ClientFrame::Command {
            request_id: Uuid::now_v7().to_string().into(),
            command,
        })?)
    }

    fn query(&self, query: Q) -> Test<R> {
        let mut c = self.client()?;
        match c.ping(ClientFrame::Query {
            request_id: Uuid::now_v7().to_string().into(),
            query,
        })? {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            other => Err(format!("unexpected query frame: {other:?}").into()),
        }
    }

    fn probe_all(&self) -> Test<Vec<AgentBackendStatus>> {
        match self.command(C::ProbeAllBackends {
            include_login_shell_path: false,
        })? {
            ServerFrame::CommandAck {
                result: A::BackendsProbed { backends, .. },
                ..
            } => Ok(backends),
            other => Err(format!("unexpected probe frame: {other:?}").into()),
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn make_home(tmp: &TempDir) -> Test<PathBuf> {
    let root = tmp.path().canonicalize()?;
    let home = private_dir(&root, "home")?;
    private_dir(&home, ".local")?;
    private_dir(&home, ".local/bin")?;
    private_dir(&home, ".hexagon")?;
    private_dir(&home, ".hexagon/v2")?;
    private_dir(&home, ".hexagon/v2/run")?;
    Ok(home)
}

fn find_backend<'a>(list: &'a [AgentBackendStatus], name: &str) -> Test<&'a AgentBackendStatus> {
    list.iter()
        .find(|b| b.display_name == name)
        .ok_or_else(|| format!("missing backend {name}").into())
}

#[test]
fn opencode_readiness_unlock_and_devin_honest_unsupported_upstream() -> Test {
    assert_eq!(login_hint(Agent::OpenCode), "opencode acp --login");
    assert!(devin_diagnostic_guidance().contains("wss://api.devin.ai/acp/live"));

    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let home = make_home(&tmp)?;
    let daemon = Daemon::start(&home)?;

    // 1. Neither OpenCode nor Devin installed -> InstallRequired for both.
    let initial = daemon.probe_all()?;
    let oc0 = find_backend(&initial, "opencode")?;
    let dv0 = find_backend(&initial, "devin")?;
    assert!(matches!(
        oc0.orthogonal.installation,
        InstallationState::Missing
    ));
    assert_eq!(
        oc0.execution_readiness,
        Some(BackendExecutionReadiness::InstallRequired)
    );
    assert!(matches!(
        dv0.orthogonal.installation,
        InstallationState::Missing
    ));
    assert_eq!(
        dv0.execution_readiness,
        Some(BackendExecutionReadiness::InstallRequired)
    );

    // 2. Install signed-out OpenCode + verified versioned Devin symlink.
    let oc_bin = home.join(".local/bin/opencode");
    let auth_marker = home.join("opencode-authed");
    write_exec(
        &oc_bin,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"opencode 0.9.1\"; exit 0; fi\nif [ \"$1\" = \"auth\" ] && [ \"$2\" = \"list\" ]; then\n  if [ -f \"{}\" ]; then echo \"openai (authenticated)\"; exit 0; else echo \"0 credentials\"; exit 1; fi\nfi\nexit 0\n",
            auth_marker.display()
        ),
    )?;
    let dv_ver = private_dir(&home, ".local/share")?;
    let dv_dir = private_dir(&dv_ver, "devin")?;
    let dv_cli = private_dir(&dv_dir, "cli")?;
    let dv_vers = private_dir(&dv_cli, "_versions")?;
    let dv_v = private_dir(&dv_vers, "0.5.0")?;
    let dv_bin_dir = private_dir(&dv_v, "bin")?;
    let dv_target = dv_bin_dir.join("devin");
    write_exec(&dv_target, "#!/bin/sh\necho devin 0.5.0\n")?;
    symlink(&dv_target, home.join(".local/bin/devin"))?;

    probe::invalidate_cache();
    let probed = daemon.probe_all()?;
    let oc1 = find_backend(&probed, "opencode")?;
    let dv1 = find_backend(&probed, "devin")?;

    assert!(matches!(
        oc1.orthogonal.installation,
        InstallationState::Available { .. }
    ));
    assert_eq!(
        oc1.execution_readiness,
        Some(BackendExecutionReadiness::AuthRequired {
            login_hint: "opencode acp --login".into(),
        })
    );

    // Devin MUST NEVER show false green Ready!
    assert!(matches!(
        dv1.orthogonal.installation,
        InstallationState::Available { .. }
    ));
    assert!(matches!(
        dv1.orthogonal.protocol,
        ProtocolState::Incompatible { .. }
    ));
    assert_ne!(dv1.ui_status.primary, BackendUiPrimaryState::Ready);
    assert_eq!(
        dv1.dispatch_readiness,
        Some(BackendDispatchReadiness::NotInstalled)
    );
    assert_eq!(
        dv1.execution_readiness,
        Some(BackendExecutionReadiness::UnsupportedUpstream {
            reason: "Shared devin daemon isolation unverified".into(),
        })
    );

    // Devin PTY login guide MUST fail closed with Unsupported.
    let guide_resp = daemon.command(C::GuideBackend {
        backend_id: dv1.backend_id.clone(),
        action: GuideAction::StartPtyLogin,
    })?;
    assert!(
        matches!(
            guide_resp,
            ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Unsupported
        ),
        "expected Unsupported for Devin StartPtyLogin, got {guide_resp:?}"
    );

    // 3. Authenticate OpenCode -> Ready + ReadyDirect (unlocked in providers.rs & direct_launch.rs).
    fs::write(&auth_marker, "ok")?;
    probe::invalidate_cache();
    let authed = daemon.probe_all()?;
    let oc2 = find_backend(&authed, "opencode")?;
    assert_eq!(oc2.orthogonal.protocol, ProtocolState::Acp);
    assert_eq!(oc2.ui_status.primary, BackendUiPrimaryState::Ready);
    assert_eq!(
        oc2.execution_readiness,
        Some(BackendExecutionReadiness::Ready)
    );
    assert_eq!(
        oc2.dispatch_readiness,
        Some(BackendDispatchReadiness::ReadyDirect)
    );

    // ListBackends agrees with ProbeAllBackends.
    let R::BackendList { backends } = daemon.query(Q::ListBackends { kind_filter: None })? else {
        return Err("expected BackendList".into());
    };
    let dv_list = find_backend(&backends, "devin")?;
    assert_eq!(
        dv_list.execution_readiness,
        Some(BackendExecutionReadiness::UnsupportedUpstream {
            reason: "Shared devin daemon isolation unverified".into(),
        })
    );

    // 4. Symlink escape on Devin MUST fail closed (Blocked, never Ready).
    let escaped = home.join("escaped-devin");
    write_exec(&escaped, "#!/bin/sh\necho hijacked\n")?;
    fs::remove_file(home.join(".local/bin/devin"))?;
    symlink(&escaped, home.join(".local/bin/devin"))?;
    probe::invalidate_cache();
    let tampered = daemon.probe_all()?;
    let dv_bad = find_backend(&tampered, "devin")?;
    assert!(matches!(
        dv_bad.orthogonal.installation,
        InstallationState::Blocked { .. }
    ));
    assert_ne!(dv_bad.ui_status.primary, BackendUiPrimaryState::Ready);
    assert_eq!(
        dv_bad.execution_readiness,
        Some(BackendExecutionReadiness::UnsupportedUpstream {
            reason: "Shared devin daemon isolation unverified".into(),
        })
    );

    Ok(())
}
