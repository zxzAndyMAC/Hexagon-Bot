#![forbid(unsafe_code)]
//! Built-in Hexagon `hex` CLI (`--version`, `doctor`, `open`, and peer-UID read-only
//! `cli.sock` queries: `status`, `sessions`, `usage`, `upgrade-status`).

use std::{
    env, fs,
    io::{Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::Duration,
};

use hex_protocol::{
    ClientFrame, QueryRequest as Q, QueryResponse as R, RequestId, ServerFrame,
    UsageAttributionDimension, UsageWindow,
};
use nix::unistd::{getegid, geteuid, getpeereid};
use serde_json::json;

const MAX_FRAME: usize = 64 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(3);
const VERSION: &str = match option_env!("HEX_APP_VERSION") {
    Some(version) => version,
    None => "4.11.0",
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            let _ = writeln!(std::io::stderr().lock(), "hex: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        return print_help();
    };
    let rest = &args[1..];
    match cmd {
        "--version" | "-V" | "version" => out(format_args!("hex {VERSION}")),
        "--help" | "-h" | "help" => print_help(),
        "doctor" => cmd_doctor(has_flag(rest, "--json")),
        "open" => cmd_open(rest),
        "status" => cmd_status(has_flag(rest, "--json")),
        "sessions" => cmd_sessions(rest),
        "usage" => cmd_usage(rest),
        "upgrade-status" => cmd_upgrade_status(has_flag(rest, "--json")),
        other => Err(format!("unknown subcommand '{other}'; run 'hex --help'")),
    }
}

fn out(args: std::fmt::Arguments<'_>) -> Result<(), String> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{args}").map_err(|e| e.to_string())
}

fn print_help() -> Result<(), String> {
    out(format_args!(
        "hex {VERSION}\nUSAGE:\n  hex --version | version\n  hex doctor [--json]\n  \
         hex open [path]\n  hex status [--json]\n  hex sessions [--json] [--limit N]\n  \
         hex usage [--window 1h|24h|7d|30d] [--json]\n  hex upgrade-status [--json]"
    ))
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn flag_val<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].as_str())
}

fn print_json(val: &impl serde::Serialize) -> Result<(), String> {
    let body = serde_json::to_string_pretty(val).map_err(|e| e.to_string())?;
    out(format_args!("{body}"))
}

fn resolve_dirs() -> Result<(PathBuf, PathBuf), String> {
    if let Some(run_dir) = env::var_os("HEX_RUN_DIR").filter(|v| !v.is_empty()) {
        let run = PathBuf::from(run_dir);
        return Ok((run.parent().unwrap_or(&run).to_path_buf(), run));
    }
    if let Some(hex_home) = env::var_os("HEX_HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(hex_home);
        let sub_run = base.join("run");
        if sub_run.is_dir() {
            return Ok((base, sub_run));
        }
        if base.join("cli.sock").exists() || base.join("daemon.lock").exists() {
            return Ok((base.parent().unwrap_or(&base).to_path_buf(), base));
        }
        return Ok((base, sub_run));
    }
    let home = env::var_os("HOME").ok_or_else(|| "HOME is not set".to_owned())?;
    let data = PathBuf::from(home).join(".hexagon").join("v2");
    Ok((data.clone(), data.join("run")))
}

fn connect_cli(run_dir: &Path) -> Result<UnixStream, String> {
    let sock = run_dir.join("cli.sock");
    let meta = sock
        .symlink_metadata()
        .map_err(|_| format!("daemon cli.sock unavailable at {}", sock.display()))?;
    if !meta.file_type().is_socket() || meta.uid() != geteuid().as_raw() {
        return Err("cli.sock ownership or socket type check failed".into());
    }
    let stream = UnixStream::connect(&sock).map_err(|e| format!("connect cli.sock failed: {e}"))?;
    let (uid, gid) = getpeereid(&stream).map_err(|_| "peer credential check failed".to_owned())?;
    if uid != geteuid() || gid != getegid() {
        return Err("cli.sock peer UID/GID mismatch".into());
    }
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|e| e.to_string())?;
    Ok(stream)
}

fn rpc(stream: &mut UnixStream, frame: &ClientFrame) -> Result<ServerFrame, String> {
    let payload = serde_json::to_vec(frame).map_err(|e| format!("encode error: {e}"))?;
    if payload.is_empty() || payload.len() > MAX_FRAME {
        return Err("request frame exceeds 64 KiB limit".into());
    }
    let len = (payload.len() as u32).to_be_bytes();
    stream
        .write_all(&len)
        .and_then(|()| stream.write_all(&payload))
        .map_err(|e| e.to_string())?;
    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    let size = u32::from_be_bytes(hdr) as usize;
    if !(1..=MAX_FRAME).contains(&size) {
        return Err("invalid response frame size".into());
    }
    let mut buf = vec![0u8; size];
    stream.read_exact(&mut buf).map_err(|e| e.to_string())?;
    serde_json::from_slice(&buf).map_err(|e| format!("decode error: {e}"))
}

fn query(stream: &mut UnixStream, id: &str, q: Q) -> Result<R, String> {
    match rpc(
        stream,
        &ClientFrame::Query {
            request_id: RequestId::new(id),
            query: q,
        },
    )? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        ServerFrame::Error { error, .. } => Err(format!("{:?}: {}", error.code, error.message)),
        _ => Err("unexpected frame from cli.sock".into()),
    }
}

fn cmd_doctor(as_json: bool) -> Result<(), String> {
    let (data_dir, run_dir) = resolve_dirs()?;
    let run_mode = run_dir.symlink_metadata().ok().map(|m| m.mode() & 0o777);
    let lock_ok = run_dir.join("daemon.lock").symlink_metadata().is_ok();
    let daemon_sock = run_dir
        .join("daemon.sock")
        .symlink_metadata()
        .ok()
        .is_some_and(|m| m.file_type().is_socket());
    let cli_sock = run_dir
        .join("cli.sock")
        .symlink_metadata()
        .ok()
        .is_some_and(|m| m.file_type().is_socket() && (m.mode() & 0o777) == 0o600);
    let phase = fs::read(run_dir.join("upgrade-state.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["phase"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "none".into());
    let on_path =
        env::var_os("PATH").is_some_and(|p| env::split_paths(&p).any(|d| d.join("hex").is_file()));
    let report = json!({
        "version": VERSION, "data_dir_exists": data_dir.is_dir(), "run_dir_exists": run_dir.is_dir(),
        "run_dir_mode_octal": run_mode.map(|m| format!("{m:04o}")),
        "daemon_lock_present": lock_ok, "daemon_sock_present": daemon_sock,
        "cli_sock_ready": cli_sock, "upgrade_state_phase": phase, "hex_on_path": on_path,
    });
    if as_json {
        return print_json(&report);
    }
    out(format_args!(
        "hex doctor ({VERSION})\n  run dir mode : {}\n  daemon.lock  : {}\n  \
         daemon.sock  : {}\n  cli.sock     : {}\n  upgrade state: {phase}\n  hex on PATH  : {}",
        run_mode.map_or_else(|| "missing".into(), |m| format!("{m:04o}")),
        if lock_ok { "present" } else { "absent" },
        if daemon_sock { "present" } else { "absent" },
        if cli_sock { "ready (0600)" } else { "absent" },
        if on_path { "yes" } else { "no" },
    ))
}

fn bundled_app(exe: &Path) -> Option<&Path> {
    let bin = exe.parent()?;
    if !exe.is_absolute() || !bin.ends_with("Contents/MacOS") || !bin.join("hex-daemon").is_file() {
        return None;
    }
    bin.ancestors()
        .nth(2)
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
}

fn cmd_open(args: &[String]) -> Result<(), String> {
    let raw = args.first().map_or(".", String::as_str);
    if raw.contains('\0') {
        return Err("path contains NUL byte".into());
    }
    let canonical = fs::canonicalize(raw).map_err(|e| format!("cannot resolve '{raw}': {e}"))?;
    let exe = env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|_| "cannot locate hex")?;
    let app = bundled_app(&exe);
    let status = Command::new("/usr/bin/open")
        .arg("-a")
        .arg(app.unwrap_or(Path::new("Hexagon")))
        .arg(&canonical)
        .status()
        .map_err(|e| format!("failed to launch Hexagon: {e}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| "open -a Hexagon failed".into())
}

fn cmd_status(as_json: bool) -> Result<(), String> {
    let (_, run_dir) = resolve_dirs()?;
    let mut s = connect_cli(&run_dir)?;
    let pong = rpc(&mut s, &ClientFrame::Ping { seq: 1 })?;
    let R::ProtocolInfo { info, .. } = query(&mut s, "cli-proto", Q::ProtocolInfo)? else {
        return Err("unexpected ProtocolInfo response".into());
    };
    let R::UpgradeStatus { status } = query(&mut s, "cli-upg", Q::GetUpgradeStatus)? else {
        return Err("unexpected UpgradeStatus response".into());
    };
    let R::QuotaWindows { windows, .. } =
        query(&mut s, "cli-q", Q::GetQuotaWindows { backend_id: None })?
    else {
        return Err("unexpected QuotaWindows response".into());
    };
    if as_json {
        return print_json(&json!({
            "cli_version": VERSION, "protocol_version": info.protocol_version,
            "daemon_epoch": info.daemon_instance_epoch, "pong": matches!(pong, ServerFrame::Pong { .. }),
            "upgrade": status, "quota_windows": windows.len(),
        }));
    }
    out(format_args!(
        "Hexagon daemon online (protocol v{}, epoch {}, version {}, quota windows: {})",
        info.protocol_version,
        info.daemon_instance_epoch,
        status.current_version,
        windows.len()
    ))
}

fn cmd_sessions(args: &[String]) -> Result<(), String> {
    let as_json = has_flag(args, "--json");
    let limit = flag_val(args, "--limit")
        .map(|s| s.parse::<u32>().map_err(|_| "invalid --limit".to_owned()))
        .transpose()?;
    let (_, run_dir) = resolve_dirs()?;
    let mut s = connect_cli(&run_dir)?;
    let R::SessionList { sessions } = query(
        &mut s,
        "cli-sessions",
        Q::ListSessions {
            search: None,
            limit,
            include_archived: false,
        },
    )?
    else {
        return Err("unexpected SessionList response".into());
    };
    if as_json {
        return print_json(&sessions);
    }
    if sessions.is_empty() {
        out(format_args!("No active sessions."))?;
    } else {
        for sess in sessions {
            out(format_args!("{}  {}", sess.session_id, sess.title))?;
        }
    }
    Ok(())
}

fn cmd_usage(args: &[String]) -> Result<(), String> {
    let as_json = has_flag(args, "--json");
    let window = match flag_val(args, "--window").unwrap_or("24h") {
        "1h" => UsageWindow::OneHour,
        "24h" => UsageWindow::TwentyFourHours,
        "7d" => UsageWindow::SevenDays,
        "30d" => UsageWindow::ThirtyDays,
        other => {
            return Err(format!(
                "invalid --window '{other}' (expected 1h|24h|7d|30d)"
            ));
        }
    };
    let (_, run_dir) = resolve_dirs()?;
    let mut s = connect_cli(&run_dir)?;
    let R::UsageReport { report } = query(
        &mut s,
        "cli-usage",
        Q::GetUsageReport {
            window,
            dimension: UsageAttributionDimension::BackendModel,
        },
    )?
    else {
        return Err("unexpected UsageReport response".into());
    };
    if as_json {
        return print_json(&report);
    }
    out(format_args!(
        "Usage ({:?}): in={} out={} cache_read={} est_usd=${:.4}",
        report.window,
        report.kpi.total_input_tokens,
        report.kpi.total_output_tokens,
        report.kpi.total_cache_read_tokens,
        report.kpi.estimated_cost_usd
    ))
}

fn cmd_upgrade_status(as_json: bool) -> Result<(), String> {
    let (_, run_dir) = resolve_dirs()?;
    let mut s = connect_cli(&run_dir)?;
    let R::UpgradeStatus { status } = query(&mut s, "cli-upg", Q::GetUpgradeStatus)? else {
        return Err("unexpected UpgradeStatus response".into());
    };
    if as_json {
        return print_json(&status);
    }
    out(format_args!(
        "Upgrade status: version={} phase={:?}",
        status.current_version, status.phase
    ))
}

#[test]
fn inv_v46_open_uses_sibling_daemon_bundle() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let app = tmp.path().join("Hexagon Demo.app");
    let bin = app.join("Contents/MacOS");
    fs::create_dir_all(&bin)?;
    let cli = bin.join("hex");
    assert_eq!(bundled_app(&cli), None);
    fs::write(bin.join("hex-daemon"), b"fixture")?;
    assert_eq!(bundled_app(&cli), Some(app.as_path()));
    assert_eq!(bundled_app(Path::new("Contents/MacOS/hex")), None);
    Ok(())
}
