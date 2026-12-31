//! Black-box QA through the production binary and authenticated sockets.
use super::*;
use std::fs;

// Match the non-composer desktop launcher. No test services, credentials,
// HEX_HOME, or browser override reach the child.
fn desktop(home: &Path) -> Test<Daemon> {
    use std::os::unix::fs::DirBuilderExt;
    let home = home.canonicalize()?;
    let run = home.join(".hexagon/v2/run");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&run)?;
    let bin = Path::new(env!("CARGO_BIN_EXE_hex-daemon"));
    let mut paths = vec![
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect::<Vec<_>>();
    paths.extend(
        [
            ".local/bin",
            ".cargo/bin",
            ".opencode/bin",
            ".volta/bin",
            ".npm-global/bin",
            ".antigravity/antigravity/bin",
        ]
        .map(|p| home.join(p)),
    );
    let mut child = Command::new(bin)
        .arg(&run)
        .current_dir(bin.parent().ok_or("binary")?)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", std::env::join_paths(paths)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child.stdin.take().ok_or("proof")?.write_all(&[42; 32])?;
    Ok(Daemon(child, run.join("daemon.sock")))
}
fn pick(d: &Daemon, path: &Path) -> Test<WorkspaceScope> {
    let mut picker = d.client()?;
    picker.epoch()?;
    let w = picker.bind(path)?;
    let R::BoundWorkspaces { workspaces } = d.client()?.query(Q::ListBoundWorkspaces)? else {
        return Err("registry".into());
    };
    assert!(workspaces.contains(&w));
    Ok(w)
}
fn session(d: &Daemon, workspace: WorkspaceScope) -> Test<SessionId> {
    let bot_id = d.client()?.bots()?.remove(0).bot_id;
    let A::SessionCreated { session } = d.client()?.cmd(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace,
        title: None,
        is_instant: false,
    })?
    else {
        return Err("session".into());
    };
    Ok(session.session_id)
}

fn query_frame(d: &Daemon, query: Q) -> Test<ServerFrame> {
    let mut c = d.client()?;
    let request_id = RequestId::from(uuid::Uuid::now_v7().to_string());
    c.send(&ClientFrame::Query {
        request_id: request_id.clone(),
        query,
    })?;
    let reply: ServerFrame = c.read()?;
    match &reply {
        ServerFrame::QueryResult { request_id: id, .. }
        | ServerFrame::Error {
            request_id: Some(id),
            ..
        } => assert_eq!(id, &request_id),
        _ => return Err("uncorrelated".into()),
    }
    Ok(reply)
}

fn refused(d: &Daemon, q: Q, code: ErrorCode) -> Test {
    let ServerFrame::Error { error, .. } = query_frame(d, q)? else {
        return Err("query accepted".into());
    };
    assert_eq!(error.code, code);
    assert!(!error.retryable);
    Ok(())
}

fn git(path: &Path, args: &[&str]) -> Test<String> {
    let out = Command::new("/usr/bin/git")
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(path)
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .output()?;
    assert!(out.status.success());
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}
pub(super) fn branch(path: &Path) -> Test<String> {
    git(path, &["branch", "--show-current"])
}
fn create_tree(d: &Daemon, scope: &WorkspaceScopeId) -> Test<WorktreeId> {
    let A::WorktreeCreated { worktree } = d.client()?.cmd(C::CreateManagedWorktree {
        workspace_scope_id: scope.clone(),
        branch_name: "qa-review".into(),
        base_ref: None,
        account_scope: None,
    })?
    else {
        return Err("create".into());
    };
    Ok(worktree.worktree_id)
}

fn output(d: &Daemon, id: &PtySessionId) -> Test<Peer> {
    let mut p = d.client()?;
    p.sub(
        "pty",
        StreamTopic::PtyOutput {
            pty_session_id: id.clone(),
        },
        None,
    )?;
    Ok(p)
}
fn pty_event(p: &mut Peer, n: u64) -> Test<E> {
    let StreamPayload::PtyOutput { event } = p.event("pty", n)? else {
        return Err("pty event".into());
    };
    Ok(event)
}

mod browser;
mod pty;
mod v413_cure;
mod workspace;
mod worktrees;
