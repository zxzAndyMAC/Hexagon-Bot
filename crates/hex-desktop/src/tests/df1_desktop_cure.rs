#![forbid(unsafe_code)]
use super::*;

#[tokio::test]
async fn inv_df1_05_approval_live_branch_and_receipt_parity() -> Test {
    let m = mock()?;
    let id = WorkspaceScopeId::new(format!("git-{}", "9".repeat(64)));
    let hash = Sha256Hex::new("9".repeat(64));
    let cmd = CommandRequest::CreateGitCommit {
        workspace_scope_id: id.clone(),
        message: "subject".into(),
        amend: false,
        skip_hooks: false,
        hook_approval_receipt_id: None,
    };
    let expected = approval::digest(&("CreateGitCommitHooks", &id, &hash, &None::<String>))
        .map_err(|e| format!("{e:?}"))?;
    let oid = "abcdef00123456789abcdef00123456789abcdef";
    let server = async {
        let mut socket = m.accept(true).await?;
        for (branch, head) in [
            (Some("main"), None),
            (Some("main"), Some(oid)),
            (Some("feat/weekly-chart"), Some(oid)),
            (None, Some(oid)),
        ] {
            let ClientFrame::Query {
                request_id,
                query: QueryRequest::ListBoundWorkspaces,
            } = read(&mut socket).await?
            else {
                return Err("missing binding query".into());
            };
            send(
                &mut socket,
                &ServerFrame::QueryResult {
                    request_id,
                    result: QueryResponse::BoundWorkspaces {
                        workspaces: vec![WorkspaceScope::GitRepo {
                            scope_id: id.clone(),
                            common_dir_hash: hash.clone(),
                            display_name: "fixture".into(),
                            branch: None,
                            dirty_count: 0,
                        }],
                    },
                },
            )
            .await?;
            let ClientFrame::Query {
                request_id,
                query: QueryRequest::GetGitWorkingStatus { workspace_scope_id },
            } = read(&mut socket).await?
            else {
                return Err("missing live branch query".into());
            };
            assert_eq!(workspace_scope_id, id);
            let status = serde_json::from_value(serde_json::json!({
                "workspace_scope_id":id, "branch":branch,"head_oid":head
            }))?;
            send(
                &mut socket,
                &ServerFrame::QueryResult {
                    request_id,
                    result: QueryResponse::GitWorkingStatus { status },
                },
            )
            .await?;
        }
        Test::Ok(())
    };
    let client = async {
        for label in [
            "main (unborn)",
            "main",
            "feat/weekly-chart",
            "detached @ abcdef0",
        ] {
            let (text, resource) = approval::git_review(&m.peer, &cmd)
                .await
                .map_err(|e| format!("{e:?}"))?;
            assert!(text.contains(&format!("fixture ({label})")));
            assert_eq!(resource, expected);
        }
        Test::Ok(())
    };
    tokio::try_join!(server, client)?;
    Ok(())
}

#[tokio::test]
async fn inv_df1_06_trash_busy_maps_to_conflict_not_untrusted() -> Test {
    let m = mock()?;
    let target: files::Target = serde_json::from_value(serde_json::json!({
        "sessionId":uuid::Uuid::now_v7().to_string(),"scopeId":format!("dir-{}","f".repeat(64)),"relPath":"old.txt"
    }))?;
    let server = async {
        let mut io = m.accept(true).await?;
        for msg in ["Wait for the bot to pause.", "/private/sensitive-path"] {
            let size = io.read_u32().await?;
            let mut data = vec![0; size as usize];
            io.read_exact(&mut data).await?;
            assert!(
                serde_json::from_slice::<serde_json::Value>(&data)?
                    .get("PrepareWorkspaceTrash")
                    .is_some()
            );
            send(&mut io, &serde_json::json!({"Conflict":msg})).await?;
        }
        Test::Ok(())
    };
    let client = async {
        for expected in ["pause", "retry"] {
            let err = files::prepare_trash(&m.peer, &target)
                .await
                .err()
                .ok_or("trash was prepared")?;
            assert_eq!(err.code, ErrorCode::Conflict);
            assert!(err.message.contains(expected) && !err.message.contains("Untrusted"));
        }
        Test::Ok(())
    };
    tokio::try_join!(server, client)?;
    Ok(())
}

#[test]
fn inv_df1_07_nsalert_multiline_paths() -> Test {
    for count in [2, 8, 12] {
        let paths: Vec<_> = (0..count.min(8))
            .map(|n| format!("public/图表-{n}.js"))
            .collect();
        let mut label = paths.join(", ");
        if count > 8 {
            label.push_str(" (+4 more)");
        }
        let target = format!("{label} [{}/1]", "a".repeat(64));
        let details = approval::review::tool_review_details(
            native::text::Language::En,
            "native_write",
            &target,
            None,
            ToolApprovalResolution::ApprovedOnce,
            None,
        )
        .map_err(|e| format!("{e:?}"))?;
        assert!(details.contains(&paths.join("\n• ")));
        assert_eq!(details.contains("(+4 more)"), count > 8);
        assert!(details.len() < 4096 && !details.contains(&"a".repeat(64)));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn inv_df1_09_idle_main_events_zero_url_and_low_cpu() -> Test {
    use crate::media::picker;
    // RUSAGE_SELF includes sibling tests. Run this measurement alone in the same test binary.
    const PROBE: &str = "HEX_DF1_IDLE_PROBE";
    if std::env::var_os(PROBE).is_none() {
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "tests::df1_desktop_cure::inv_df1_09_idle_main_events_zero_url_and_low_cpu",
                "--nocapture",
            ])
            .env(PROBE, "1")
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let m = mock()?;
    let host = Host::new(m.peer.run.clone(), PathBuf::new());
    let input = host.test_child(m.peer.clone()).await?;
    let generation = host.peer_generation();
    let mut accessed = 0;
    for _ in 0..1000 {
        assert!(!picker::pending_drop(generation, || accessed += 1));
    }
    assert_eq!(accessed, 0);
    assert_eq!(host::IDLE_REAP_INTERVAL, Duration::from_secs(1));
    let cpu = picker::cpu_micros();
    let mut wakes = 0;
    let poll = || {
        wakes += 1;
        wake_monitor::native_state()
    };
    tokio::select! {
        _ = host.supervise()=>return Err("unexpected disconnect".into()),
        _ = wake_monitor::observe_wakes(&host,poll,|_|{})=>return Err("unexpected stop".into()),
        _ = tokio::time::sleep(Duration::from_secs(2))=>(),
    }
    let elapsed = picker::cpu_micros().checked_sub(cpu).ok_or("CPU counter")?;
    use std::io::Write;
    writeln!(
        std::io::stderr(),
        "DF1 idle CPU {elapsed} µs, observer polls {wakes}"
    )?;
    assert!(cpu > 0 && elapsed < 20_000);
    assert!((3..=4).contains(&wakes));
    assert_eq!(generation, host.peer_generation());
    host.begin_close();
    drop(input);
    Ok(())
}
