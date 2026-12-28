//! D77 Demo v3.7.13 desktop bridge unit tests (`INV-D68-01`, `INV-SHELL`).
use super::*;
use std::{
    ffi::OsString,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> std::io::Result<Self> {
        let dir = PathBuf::from(format!(
            "/private/tmp/hx-d77-{tag}-{}",
            uuid::Uuid::now_v7()
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn desktop_for(m: &Mock) -> Desktop {
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    Desktop::new(host, Shortcut::default())
}

fn send_message_cmd(sid: &SessionId, tokens: Vec<AttachmentToken>) -> CommandRequest {
    CommandRequest::SendMessage {
        retire_queued_item_id: None,
        session_id: sid.clone(),
        text: "hello".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: tokens,
        reply_target: None,
        diff_annotations: vec![],
    }
}

fn draft_attachment(
    name: &str,
    kind: AttachmentKind,
    missing: bool,
    resend_token: Option<AttachmentToken>,
) -> SessionDraftAttachment {
    SessionDraftAttachment {
        attachment_id: "a".repeat(64),
        asset_kind: kind,
        display_name: name.into(),
        mime_type: "text/plain".into(),
        byte_len: 128u32.into(),
        width: None,
        height: None,
        preview_hash: None,
        folder_file_count: None,
        folder_truncated: false,
        missing,
        resend_token,
    }
}

fn draft_query_result(
    request_id: &str,
    sid: &SessionId,
    attachments: Vec<SessionDraftAttachment>,
) -> ServerFrame {
    ServerFrame::QueryResult {
        request_id: request_id.into(),
        result: QueryResponse::SessionDraft {
            draft: Some(SessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "draft body".into(),
                stashed_text: None,
                attachments,
                updated_at_ms: 1000u32.into(),
                revision: SafeU64::ZERO,
                writer_window_id: String::new(),
            }),
        },
    }
}

fn wait_pid_reaped(pid: &str) -> Test {
    let until = Instant::now() + Duration::from_secs(2);
    while Command::new("/bin/kill")
        .env_clear()
        .args(["-0", pid.trim()])
        .stderr(Stdio::null())
        .status()?
        .success()
    {
        if Instant::now() >= until {
            return Err(format!("shell descendant {pid} still alive after retire").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Group 1: SessionDraft resend_token registration & idempotent renewal
// ---------------------------------------------------------------------------

#[test]
fn draft_resend_token_registers_claims_once_and_renews_idempotently() -> Test {
    let book = media::Tokens::default();
    let sid = SessionId::new(uuid::Uuid::now_v7().to_string());
    let tok = AttachmentToken::new("draft_resend_tok-01");

    // Repeated GetSessionDraft registration for same (page, sid, kind) is idempotent
    // and never exhausts the 256-slot cap.
    for _ in 0..300 {
        book.register_draft_token(
            7,
            &sid,
            AttachmentKind::Document,
            &tok,
            Duration::from_secs(3600),
        )
        .map_err(|e| format!("idempotent renewal failed: {e:?}"))?;
    }

    // 255 additional distinct tokens still fit (proving renewal reused 1 slot, not 300).
    for i in 0..255 {
        let extra = AttachmentToken::new(format!("extra_slot_{i}"));
        book.register_draft_token(
            7,
            &sid,
            AttachmentKind::Document,
            &extra,
            Duration::from_secs(1800),
        )
        .map_err(|e| format!("slot {i} failed: {e:?}"))?;
    }

    // Renewing an existing unused token still succeeds even at 256/256 capacity.
    book.register_draft_token(
        7,
        &sid,
        AttachmentKind::Document,
        &tok,
        Duration::from_secs(1800),
    )
    .map_err(|e| format!("renewal at cap failed: {e:?}"))?;

    // A 257th distinct token is cleanly rejected.
    let overflow = AttachmentToken::new("overflow_slot_257");
    let err = book
        .register_draft_token(
            7,
            &sid,
            AttachmentKind::Document,
            &overflow,
            Duration::from_secs(1800),
        )
        .err()
        .ok_or("expected 257th slot rejection")?;
    assert_eq!(err.code, ErrorCode::Unauthorized);

    // Claiming on matching (page, session_id) succeeds exactly once.
    let cmd = send_message_cmd(&sid, vec![tok.clone()]);
    let claimed = book
        .claim(7, &cmd)
        .map_err(|e| format!("first claim failed: {e:?}"))?;
    assert!(claimed.is_some());

    // Re-claiming the same token fails (single-use).
    let replay_err = book
        .claim(7, &cmd)
        .err()
        .ok_or("expected replay claim rejection")?;
    assert_eq!(replay_err.code, ErrorCode::ValidationFailed);
    assert!(
        !replay_err
            .message
            .contains("Untrusted daemon endpoint or proof")
    );
    assert_eq!(
        replay_err.message,
        "Attachment unavailable. Please attach it again."
    );

    // Re-registering an already-used token is rejected (anti-replay).
    let rereg_err = book
        .register_draft_token(
            7,
            &sid,
            AttachmentKind::Document,
            &tok,
            Duration::from_secs(1800),
        )
        .err()
        .ok_or("expected used-token re-registration rejection")?;
    assert_eq!(rereg_err.code, ErrorCode::ValidationFailed);
    assert!(
        !rereg_err
            .message
            .contains("Untrusted daemon endpoint or proof")
    );
    assert_eq!(
        rereg_err.message,
        "Attachment unavailable. Please attach it again."
    );
    Ok(())
}

#[tokio::test]
async fn get_session_draft_roundtrip_registers_token_for_single_use_send() -> Test {
    let m = mock()?;
    let d = desktop_for(&m);
    let page = d.page();
    let sid = SessionId::new(uuid::Uuid::now_v7().to_string());
    let tok = AttachmentToken::new("tok_draft_roundtrip_01");

    let get_frame = ClientFrame::Query {
        request_id: "q_draft".into(),
        query: QueryRequest::GetSessionDraft {
            session_id: sid.clone(),
        },
    };
    let reply_frame = draft_query_result(
        "q_draft",
        &sid,
        vec![draft_attachment(
            "notes.txt",
            AttachmentKind::Document,
            false,
            Some(tok.clone()),
        )],
    );

    let (res, server) = tokio::join!(
        d.request_on(Instant::now(), page, Lane::Query, get_frame),
        async {
            let mut io = m.accept(true).await?;
            let req = read(&mut io).await?;
            assert!(matches!(
                req,
                ClientFrame::Query {
                    query: QueryRequest::GetSessionDraft { ref session_id },
                    ..
                } if session_id == &sid
            ));
            send(&mut io, &reply_frame).await?;
            Test::Ok(io)
        }
    );
    let _held_q = server?;
    let query_reply = res.map_err(|e| format!("GetSessionDraft failed: {e:?}"))?;

    // Mirrors hex_query post-admitted_request registration hook.
    register_session_draft_tokens(&d, page, &query_reply);

    // SendMessage with the registered resend_token succeeds on the same page & session.
    let send_frame = ClientFrame::Command {
        request_id: "c_send_1".into(),
        command: send_message_cmd(&sid, vec![tok.clone()]),
    };
    let (send_res, send_server) = tokio::join!(
        d.request_on(Instant::now(), page, Lane::Command, send_frame),
        async {
            let mut io = m.accept(true).await?;
            let req = read(&mut io).await?;
            assert!(matches!(
                req,
                ClientFrame::Command {
                    command: CommandRequest::SendMessage {
                        ref session_id,
                        ref attachment_tokens,
                        ..
                    },
                    ..
                } if session_id == &sid && attachment_tokens == std::slice::from_ref(&tok)
            ));
            send(
                &mut io,
                &ServerFrame::CommandAck {
                    request_id: "c_send_1".into(),
                    result: CommandResponse::MessageAccepted {
                        session_id: sid.clone(),
                        user_entry_seq: 1u32.into(),
                        dispatched_turn_ids: vec![],
                    },
                },
            )
            .await?;
            Test::Ok(io)
        }
    );
    let _held_c = send_server?;
    assert!(send_res.is_ok());

    // Second SendMessage replaying the same token is blocked locally before touching UDS.
    let replay_frame = ClientFrame::Command {
        request_id: "c_send_2".into(),
        command: send_message_cmd(&sid, vec![tok]),
    };
    let replay_err = d
        .request_on(Instant::now(), page, Lane::Command, replay_frame)
        .await
        .err()
        .ok_or("expected replay SendMessage failure")?;
    assert_eq!(replay_err.code, ErrorCode::ValidationFailed);
    assert!(
        !replay_err
            .message
            .contains("Untrusted daemon endpoint or proof")
    );
    assert_eq!(
        replay_err.message,
        "Attachment unavailable. Please attach it again."
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Group 2: Negative controls for resend_token registration & claiming
// ---------------------------------------------------------------------------

#[test]
fn draft_resend_token_negative_controls_enforced() -> Test {
    let book = media::Tokens::default();
    let sid_a = SessionId::new(uuid::Uuid::now_v7().to_string());
    let sid_b = SessionId::new(uuid::Uuid::now_v7().to_string());
    let tok = AttachmentToken::new("tok_scoped_a");

    // Invalid token strings rejected (empty, > 256 B, disallowed characters).
    let over_256 = "a".repeat(257);
    for bad in [
        "",
        "tok with space",
        "tok/slash",
        "tok.dot",
        "tok\nnewline",
        "tok:colon",
        over_256.as_str(),
    ] {
        let err = book
            .register_draft_token(
                1,
                &sid_a,
                AttachmentKind::Document,
                &AttachmentToken::new(bad),
                Duration::from_secs(600),
            )
            .err()
            .ok_or_else(|| format!("expected invalid token rejection for {bad:?}"))?;
        assert_eq!(err.code, ErrorCode::Unauthorized);
    }

    // Exact 256-byte valid token is accepted.
    let exact_256 = AttachmentToken::new("Z".repeat(256));
    assert!(
        book.register_draft_token(
            1,
            &sid_a,
            AttachmentKind::Document,
            &exact_256,
            Duration::from_secs(600),
        )
        .is_ok()
    );

    // Register valid token for (page=1, sid_a, Document).
    book.register_draft_token(
        1,
        &sid_a,
        AttachmentKind::Document,
        &tok,
        Duration::from_secs(600),
    )
    .map_err(|e| format!("register failed: {e:?}"))?;

    // Cross-page collision during registration rejected.
    assert!(
        book.register_draft_token(
            2,
            &sid_a,
            AttachmentKind::Document,
            &tok,
            Duration::from_secs(600),
        )
        .is_err()
    );
    // Cross-session collision during registration rejected.
    assert!(
        book.register_draft_token(
            1,
            &sid_b,
            AttachmentKind::Document,
            &tok,
            Duration::from_secs(600),
        )
        .is_err()
    );
    // Cross-kind collision during registration rejected.
    assert!(
        book.register_draft_token(
            1,
            &sid_a,
            AttachmentKind::Image,
            &tok,
            Duration::from_secs(600),
        )
        .is_err()
    );

    // Cross-page claim rejected.
    assert!(
        book.claim(2, &send_message_cmd(&sid_a, vec![tok.clone()]))
            .is_err()
    );
    // Cross-session claim rejected.
    assert!(
        book.claim(1, &send_message_cmd(&sid_b, vec![tok.clone()]))
            .is_err()
    );
    // Cross-purpose (UploadAvatar) claim rejected because draft token is session-bound.
    assert!(
        book.claim(
            1,
            &CommandRequest::UploadAvatar {
                target: AvatarTarget::Bot {
                    bot_id: "bot".into(),
                },
                attachment_token: tok.clone(),
                crop: None,
            },
        )
        .is_err()
    );
    // Unregistered forged token rejected.
    assert!(
        book.claim(
            1,
            &send_message_cmd(
                &sid_a,
                vec![AttachmentToken::new("forged_never_registered")]
            ),
        )
        .is_err()
    );

    // Original grant remains intact after rejected attacks and claims cleanly once.
    assert!(book.claim(1, &send_message_cmd(&sid_a, vec![tok])).is_ok());
    Ok(())
}

#[tokio::test]
async fn register_session_draft_tokens_skips_missing_and_stale_page() -> Test {
    let m = mock()?;
    let d = desktop_for(&m);
    let page = d.page();
    let sid = SessionId::new(uuid::Uuid::now_v7().to_string());
    let missing_tok = AttachmentToken::new("tok_missing_must_not_register");
    let live_tok = AttachmentToken::new("tok_live_must_register");

    let frame = draft_query_result(
        "q_missing",
        &sid,
        vec![
            draft_attachment(
                "gone.txt",
                AttachmentKind::Document,
                true,
                Some(missing_tok.clone()),
            ),
            draft_attachment(
                "ok.txt",
                AttachmentKind::Document,
                false,
                Some(live_tok.clone()),
            ),
        ],
    );

    register_session_draft_tokens(&d, page, &frame);

    // Attachment with missing == true MUST NOT be registered.
    assert!(
        m.peer
            .tokens
            .claim(page, &send_message_cmd(&sid, vec![missing_tok]))
            .is_err()
    );
    // Live attachment token is registered and single-use.
    assert!(
        m.peer
            .tokens
            .claim(page, &send_message_cmd(&sid, vec![live_tok.clone()]))
            .is_ok()
    );
    assert!(
        m.peer
            .tokens
            .claim(page, &send_message_cmd(&sid, vec![live_tok]))
            .is_err()
    );

    // Stale page (after navigation) MUST NOT register tokens.
    let stale_tok = AttachmentToken::new("tok_stale_page");
    let stale_frame = draft_query_result(
        "q_stale",
        &sid,
        vec![draft_attachment(
            "stale.txt",
            AttachmentKind::Document,
            false,
            Some(stale_tok.clone()),
        )],
    );
    d.navigate();
    register_session_draft_tokens(&d, page, &stale_frame);
    assert!(
        m.peer
            .tokens
            .claim(page, &send_message_cmd(&sid, vec![stale_tok.clone()]))
            .is_err()
    );
    assert!(
        m.peer
            .tokens
            .claim(d.page(), &send_message_cmd(&sid, vec![stale_tok]))
            .is_err()
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Group 3: media.rs non-PDF text document 128 KiB boundary (D77 v1.1)
// ---------------------------------------------------------------------------

#[test]
fn non_pdf_text_document_enforces_exact_128_kib_boundary() -> Test {
    assert_eq!(media::COMPOSER_TEXT_DOCUMENT_BYTES, 131_072);
    let dir = TempDirGuard::new("media-limit")?;

    for name in [
        "note.txt",
        "index.html",
        "readme.md",
        "data.json",
        "rows.csv",
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, vec![b'a'; 131_072])?;
        assert!(
            media::Source::file(&path, AttachmentPurpose::ComposerAttachment).is_ok(),
            "{name} at exact 131_072 B must succeed"
        );
        std::fs::write(&path, vec![b'a'; 131_073])?;
        assert!(
            matches!(
                media::Source::file(&path, AttachmentPurpose::ComposerAttachment),
                Err(media::batch::Reason::TooLarge)
            ),
            "{name} at 131_073 B must be rejected as TooLarge"
        );
    }

    // PDF documents keep the existing 10 MiB ceiling (131_073 B PDF is allowed).
    let pdf = dir.path().join("spec.pdf");
    let mut pdf_bytes = vec![b'p'; 131_073];
    pdf_bytes[..5].copy_from_slice(b"%PDF-");
    std::fs::write(&pdf, pdf_bytes)?;
    assert!(media::Source::file(&pdf, AttachmentPurpose::ComposerAttachment).is_ok());
    Ok(())
}

// ---------------------------------------------------------------------------
// Group 4: shell_env.rs two-phase probe, process-group reaping & trusted()
// ---------------------------------------------------------------------------

#[test]
fn shell_env_two_phase_probe_deterministic_semantics() -> Test {
    assert_eq!(shell_env::LIMIT, Duration::from_millis(4500));
    assert_eq!(shell_env::PHASE1_LIMIT, Duration::from_millis(1000));
    assert_eq!(shell_env::PHASE2_LIMIT, Duration::from_millis(3000));

    let dir = TempDirGuard::new("shell-det")?;
    let home = dir.path();
    let trusted_dirs: Vec<PathBuf> = [
        "/usr/local/bin",
        "/usr/local",
        "/opt/homebrew",
        "/opt/homebrew/bin",
    ]
    .into_iter()
    .map(PathBuf::from)
    .filter(|p| shell_env::trusted(p, home))
    .collect();
    let first_trusted = trusted_dirs
        .first()
        .ok_or("expected at least one trusted macOS system prefix")?;

    let base: OsString = "/usr/bin:/bin".into();
    let frame_for = |p: &Path| format!("\0HEX_PATH\0{}\0", p.display()).into_bytes();

    // Case A: Fast Phase 1 (-lc) succeeds + slow Phase 2 (-ilc) times out -> Status::Loaded
    // preserving Phase 1's trusted path.
    let mut seen_args: Vec<[String; 2]> = Vec::new();
    let mut seen_budgets: Vec<Duration> = Vec::new();
    let (merged, status) = shell_env::probe_two_phase_with(
        base.clone(),
        home,
        Instant::now() + Duration::from_millis(4450),
        |args, budget| {
            seen_args.push([args[0].to_owned(), args[1].to_owned()]);
            seen_budgets.push(budget);
            if args[0] == "-lc" {
                shell_env::PhaseOutcome::Output(frame_for(first_trusted))
            } else {
                shell_env::PhaseOutcome::Timeout
            }
        },
    );
    assert_eq!(status, shell_env::Status::Loaded);
    assert_eq!(seen_args.len(), 2);
    assert_eq!(seen_args[0][0], "-lc");
    assert_eq!(seen_args[1][0], "-ilc");
    assert!(seen_budgets[0] <= shell_env::PHASE1_LIMIT);
    assert!(seen_budgets[1] <= shell_env::PHASE2_LIMIT);
    let dirs: Vec<PathBuf> = std::env::split_paths(&merged).collect();
    assert!(dirs.contains(first_trusted));

    // Case B: Both phases succeed -> Status::Loaded with trusted entries from both phases.
    if let Some(second_trusted) = trusted_dirs.get(1) {
        let (both, both_status) = shell_env::probe_two_phase_with(
            base.clone(),
            home,
            Instant::now() + Duration::from_millis(4450),
            |args, _| {
                if args[0] == "-lc" {
                    shell_env::PhaseOutcome::Output(frame_for(first_trusted))
                } else {
                    shell_env::PhaseOutcome::Output(frame_for(second_trusted))
                }
            },
        );
        assert_eq!(both_status, shell_env::Status::Loaded);
        let both_dirs: Vec<PathBuf> = std::env::split_paths(&both).collect();
        assert!(both_dirs.contains(first_trusted));
        assert!(both_dirs.contains(second_trusted));
    }

    // Case C: Phase 1 succeeds + Phase 2 fails or yields invalid output -> Status::Loaded.
    for p2 in [
        shell_env::PhaseOutcome::Failed,
        shell_env::PhaseOutcome::Output(b"corrupt-no-marker".to_vec()),
    ] {
        let mut p2 = Some(p2);
        let (out, st) = shell_env::probe_two_phase_with(
            base.clone(),
            home,
            Instant::now() + Duration::from_millis(4450),
            |args, _| {
                if args[0] == "-lc" {
                    shell_env::PhaseOutcome::Output(frame_for(first_trusted))
                } else {
                    p2.take().unwrap_or(shell_env::PhaseOutcome::Failed)
                }
            },
        );
        assert_eq!(st, shell_env::Status::Loaded);
        let out_dirs: Vec<PathBuf> = std::env::split_paths(&out).collect();
        assert!(out_dirs.contains(first_trusted));
    }

    // Case D: Both phases time out -> Status::Timeout and base unchanged.
    let (timed_out, to_status) = shell_env::probe_two_phase_with(
        base.clone(),
        home,
        Instant::now() + Duration::from_millis(4450),
        |_, _| shell_env::PhaseOutcome::Timeout,
    );
    assert_eq!(to_status, shell_env::Status::Timeout);
    assert_eq!(timed_out, base);

    // Case E: Both phases fail (non-timeout) -> Status::ProbeFailed.
    let (failed, fail_status) = shell_env::probe_two_phase_with(
        base.clone(),
        home,
        Instant::now() + Duration::from_millis(4450),
        |_, _| shell_env::PhaseOutcome::Failed,
    );
    assert_eq!(fail_status, shell_env::Status::ProbeFailed);
    assert_eq!(failed, base);
    Ok(())
}

#[test]
fn shell_env_real_two_phase_probe_reaps_process_groups_on_timeout() -> Test {
    let dir = TempDirGuard::new("shell-reap")?;
    let home = dir.path();
    let trusted_dir = [
        "/usr/local/bin",
        "/usr/local",
        "/opt/homebrew",
        "/opt/homebrew/bin",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| shell_env::trusted(p, home))
    .ok_or("expected trusted macOS prefix")?;

    // Fake shell: fast -lc emits trusted_dir; slow -ilc spawns a background child and hangs.
    let fast_p1_slow_p2 = home.join("fake-shell-p1-ok");
    let script_p1_ok = format!(
        concat!(
            "if [ \"$1\" = \"-lc\" ]; then\n",
            "  printf '\\000HEX_PATH\\000{}\\000'\n",
            "  exit 0\n",
            "fi\n",
            "/bin/sleep 15 &\n",
            "echo $! >\"$HOME/p2.pid\"\n",
            "exec /bin/sleep 15\n",
        ),
        trusted_dir.display()
    );
    install_shell_fixture(&fast_p1_slow_p2, &script_p1_ok)?;

    let base: OsString = "/usr/bin:/bin".into();
    let (path_ok, status_ok) = shell_env::probe_two_phase_with(
        base.clone(),
        home,
        Instant::now() + Duration::from_millis(2500),
        |args, limit| {
            shell_env::run_phase(
                &fast_p1_slow_p2,
                home,
                limit.min(Duration::from_millis(900)),
                args,
            )
        },
    );
    assert_eq!(status_ok, shell_env::Status::Loaded);
    let dirs_ok: Vec<PathBuf> = std::env::split_paths(&path_ok).collect();
    assert!(dirs_ok.contains(&trusted_dir));
    let p2_pid = std::fs::read_to_string(home.join("p2.pid"))?;
    wait_pid_reaped(&p2_pid)?;

    // Fake shell where BOTH phases spawn background children and time out.
    let both_slow = home.join("fake-shell-both-timeout");
    install_shell_fixture(
        &both_slow,
        "/bin/sleep 15 &\necho $! >\"$HOME/child$1.pid\"\nexec /bin/sleep 15\n",
    )?;

    let (path_to, status_to) = shell_env::probe_two_phase_with(
        base.clone(),
        home,
        Instant::now() + Duration::from_millis(2500),
        |args, limit| {
            shell_env::run_phase(
                &both_slow,
                home,
                limit.min(Duration::from_millis(800)),
                args,
            )
        },
    );
    assert_eq!(status_to, shell_env::Status::Timeout);
    assert_eq!(path_to, base);
    let c1 = std::fs::read_to_string(home.join("child-lc.pid"))?;
    let c2 = std::fs::read_to_string(home.join("child-ilc.pid"))?;
    wait_pid_reaped(&c1)?;
    wait_pid_reaped(&c2)?;
    Ok(())
}

#[test]
fn shell_env_trusted_rejects_writable_symlink_and_untrusted_dirs() -> Test {
    let dir = TempDirGuard::new("shell-trust")?;
    let home = dir.path();

    let world_writable = home.join("world-777");
    std::fs::create_dir_all(&world_writable)?;
    std::fs::set_permissions(&world_writable, std::fs::Permissions::from_mode(0o777))?;
    assert!(!shell_env::trusted(&world_writable, home));

    let group_writable = home.join("group-775");
    std::fs::create_dir_all(&group_writable)?;
    std::fs::set_permissions(&group_writable, std::fs::Permissions::from_mode(0o775))?;
    assert!(!shell_env::trusted(&group_writable, home));

    let link = home.join("sym-local-bin");
    symlink("/usr/local/bin", &link)?;
    assert!(!shell_env::trusted(&link, home));

    assert!(!shell_env::trusted(Path::new("/tmp"), home));
    assert!(!shell_env::trusted(Path::new("/etc"), home));
    assert!(!shell_env::trusted(Path::new("relative/bin"), home));

    // merge() drops all untrusted/writable directories and keeps only trusted entries.
    let base: OsString = "/usr/bin:/bin".into();
    let payload = format!(
        "\0HEX_PATH\0{}:{}:{}:/tmp:/etc:/usr/local/bin\0",
        world_writable.display(),
        group_writable.display(),
        link.display()
    );
    let merged = shell_env::merge(base, home, payload.as_bytes()).ok_or("valid frame")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&merged).collect();
    assert!(!dirs.contains(&world_writable));
    assert!(!dirs.contains(&group_writable));
    assert!(!dirs.contains(&link));
    assert!(!dirs.contains(&PathBuf::from("/tmp")));
    assert!(!dirs.contains(&PathBuf::from("/etc")));
    assert_eq!(
        dirs.contains(&PathBuf::from("/usr/local/bin")),
        shell_env::trusted(Path::new("/usr/local/bin"), home)
    );
    Ok(())
}
