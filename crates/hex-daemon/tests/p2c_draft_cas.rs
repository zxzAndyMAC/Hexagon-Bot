#![forbid(unsafe_code)]
use hex_daemon::{
    auth::AppKey,
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::*;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    thread,
    time::{Duration, Instant},
};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn concurrent_writers_cannot_clobber_nonempty_content() -> Test {
    let home = tempfile::tempdir_in("/private/tmp")?;
    let run = home.path().join(".hexagon/v2/run");
    for path in [
        home.path().to_path_buf(),
        home.path().join(".hexagon"),
        home.path().join(".hexagon/v2"),
        run.clone(),
    ] {
        fs::create_dir_all(&path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let sock = run.join("daemon.sock");
    let services = HostServices::default().with_home_dir(home.path().to_owned());
    let key = [42; 32];
    let handle = thread::spawn(move || serve_host(&run, key, services));
    let start = Instant::now();
    let mut one = loop {
        match Client::connect(&sock, &AppKey::new(key)) {
            Ok(c) => break c,
            Err(_) if start.elapsed() < Duration::from_secs(10) => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    };
    let mut two = Client::connect(&sock, &AppKey::new(key))?;
    let id = || RequestId::new(uuid::Uuid::now_v7().to_string());
    let ServerFrame::QueryResult {
        result: QueryResponse::BotList { bots },
        ..
    } = one.ping(ClientFrame::Query {
        request_id: id(),
        query: QueryRequest::ListBots,
    })?
    else {
        return Err("bots".into());
    };
    let target = SessionTarget::DirectBot {
        bot_id: bots[0].bot_id.clone(),
    };
    let cmd = |command| ClientFrame::Command {
        request_id: id(),
        command,
    };
    let ServerFrame::CommandAck {
        result: CommandResponse::SessionCreated { session, .. },
        ..
    } = one.ping(cmd(CommandRequest::CreateSession {
        target,
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("session".into());
    };
    let save = |text: &str, base| {
        cmd(CommandRequest::SaveSessionDraft {
            queued_messages: vec![],
            session_id: session.session_id.clone(),
            text: text.into(),
            attachment_tokens: vec![],
            retained_attachment_ids: vec![],
            stashed_text: None,
            base_revision: Some(SafeU64::from_u32(base)),
            window_id: Some(text.into()),
        })
    };
    for (c, text, base) in [(&mut one, "a", 91), (&mut two, "b", 1)] {
        let r = c.ping(save(text, base))?;
        assert!(
            matches!(&r,ServerFrame::CommandAck{result:CommandResponse::SessionDraftSaved{revision,..},..} if revision.get()==if text=="a"{1}else{2}),
            "{r:?}"
        );
    }
    let r = one.ping(save("a", 1))?;
    assert!(
        matches!(r,ServerFrame::CommandAck{result:CommandResponse::SessionDraftConflict{conflict},..} if conflict.server_revision.get()==2 && conflict.server_text=="b")
    );
    drop(two);
    one.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "daemon exit")??;
    Ok(())
}
