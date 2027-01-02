use super::*;
use EffortLevel::{High, Low};
use std::fs;

type Check = std::result::Result<(), Box<dyn std::error::Error>>;

fn mock_home() -> std::io::Result<tempfile::TempDir> {
    let home = tempfile::tempdir()?;
    let bin = home.path().join(".local/bin");
    fs::create_dir_all(&bin)?;
    for name in ["codex", "agy"] {
        fs::write(bin.join(name), b"fixture")?;
    }
    Ok(home)
}

fn target() -> Target<'static> {
    Target {
        product: Product::Codex,
        version: "9.8.7",
        binary: hex_core::sha256(b"fixture"),
        model: "demo-1",
    }
}

#[test]
fn codex_command_preserves_fixed_flags_and_stdin() -> Check {
    let dir = mock_home()?;
    let home = dir.path().canonicalize()?;
    let proof = Evidence {
        target: target(),
        levels: &[High],
    };
    let original = [
        "--no-daemon",
        "exec",
        "--ignore-user-config",
        "--ignore-rules",
        "--sandbox",
        "read-only",
        "--skip-git-repo-check",
        "--ephemeral",
        "--json",
    ];
    let plain = Installation::pin_in(Engine::Codex, &home)?;
    let (cmd, _) = plain.command(
        &home,
        &home,
        Some(CodexExecV1),
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    assert!(cmd.get_args().eq(original.into_iter().chain(["-"])));
    let selected = plain.with_selection(target(), Some(High), Some(&proof))?;
    let (cmd, _) = selected.command(
        &home,
        &home,
        Some(CodexExecV1),
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    assert!(cmd.get_args().eq(original.into_iter().chain([
        "--model",
        "demo-1",
        "--config",
        "model_reasoning_effort=\"high\"",
        "-"
    ])));
    assert!(
        selected
            .command(&home, &home, None, SessionPermissionMode::ReadOnlyPlan)
            .is_err()
    );
    let model_only =
        Installation::pin_in(Engine::Codex, &home)?.with_selection(target(), None, Some(&proof))?;
    let (cmd, _) = model_only.command(
        &home,
        &home,
        Some(CodexExecV1),
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    assert!(
        cmd.get_args()
            .eq(original.into_iter().chain(["--model", "demo-1", "-"]))
    );
    fs::rename(&selected.path, home.join("previous"))?;
    fs::write(&selected.path, b"fixture")?;
    assert!(
        selected
            .command(
                &home,
                &home,
                Some(CodexExecV1),
                SessionPermissionMode::ReadOnlyPlan
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn selection_requires_the_installed_codex_and_independent_evidence() -> Check {
    let dir = mock_home()?;
    let home = dir.path().canonicalize()?;
    let codex = || Installation::pin_in(Engine::Codex, &home);
    let proof = Evidence {
        target: target(),
        levels: &[High],
    };
    assert!(codex()?.with_selection(target(), None, None).is_err());
    assert!(
        codex()?
            .with_selection(target(), Some(Low), Some(&proof))
            .is_err()
    );
    for changed in [
        Target {
            product: Product::Gemini,
            ..target()
        },
        Target {
            product: Product::Claude,
            ..target()
        },
        Target {
            version: "09.8.7",
            ..target()
        },
        Target {
            binary: hex_core::sha256(b"other"),
            ..target()
        },
        Target {
            model: "--flag",
            ..target()
        },
    ] {
        let matched = Evidence {
            target: changed,
            levels: &[],
        };
        assert!(
            codex()?
                .with_selection(changed, None, Some(&matched))
                .is_err()
        );
    }
    for changed in [
        Target {
            version: "9.8.8",
            ..target()
        },
        Target {
            model: "demo-2",
            ..target()
        },
    ] {
        assert!(
            codex()?
                .with_selection(changed, None, Some(&proof))
                .is_err()
        );
    }
    let agy = Installation::pin_in(Engine::Agy, &home)?;
    assert!(
        agy.command(&home, &home, None, SessionPermissionMode::ReadOnlyPlan)?
            .0
            .get_args()
            .eq(["acp", "--sandbox", "--log-file", "/dev/null"])
    );
    assert!(agy.with_selection(target(), None, Some(&proof)).is_err());
    let gemini = Target {
        product: Product::Gemini,
        ..target()
    };
    let proof = Evidence {
        target: gemini,
        levels: &[],
    };
    assert!(
        Installation::pin_in(Engine::Agy, &home)?
            .with_selection(gemini, None, Some(&proof))
            .is_err()
    );
    Ok(())
}

#[test]
fn codex_accepts_only_matching_model_and_staged_image_argv() -> Check {
    let home = mock_home()?;
    let base = home.path().canonicalize()?;
    let proof = Evidence {
        target: target(),
        levels: &[],
    };
    let mut codex =
        Installation::pin_in(Engine::Codex, &base)?.with_selection(target(), None, Some(&proof))?;
    let digest = hex_core::sha256(b"fixture");
    let root = base.join("read only");
    let path = crate::attachments::staged(root.clone(), digest, "image/png")?;
    assert!(codex.attach_images("wrong", vec![path.clone()]).is_err());
    codex.attach_images("demo-1", vec![path.clone()])?;
    let (command, _) = codex.command(
        &base,
        &base,
        Some(CodexExecV1),
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let args: Vec<_> = command.get_args().collect();
    assert_eq!(args[args.len() - 3], "--image");
    assert_eq!(
        args[args.len() - 2],
        root.join(format!("{}.png", digest.to_hex()))
    );
    assert_eq!(args[args.len() - 1], "-");
    let mut agy = Installation::pin_in(Engine::Agy, &base)?;
    assert!(agy.attach_images("demo-1", vec![path]).is_err());
    for name in [
        "--config",
        "file:///tmp/1",
        "/a/../b",
        "/a/$(pwd)",
        "/bad\npath",
        "/tmp/x,y",
    ] {
        assert!(crate::attachments::staged(name.into(), digest, "image/jpeg").is_err());
    }
    Ok(())
}

const STREAMS: [(Engine, Product, CliVersion, &str); 2] = [
    (Engine::Claude, Product::Claude, ClaudeStreamV1, "claude"),
    (Engine::Gemini, Product::Gemini, GeminiStreamV1, "gemini"),
];
const SCRIPT: &[u8] = b"#!/bin/sh\nexit 0\n";

fn executable(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, bytes)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[test]
fn stream_installations_require_fixed_paths_modes_and_interpreters() -> Check {
    for (engine, _, wire, name) in STREAMS {
        let dir = mock_home()?;
        let home = dir.path().canonicalize()?;
        let pin = || Installation::pin_in(engine, &home);
        let path = home.join(".local/bin").join(name);
        let other = home.join(name);
        executable(&other, SCRIPT, 0o755)?;
        assert!(pin().is_err());
        std::os::unix::fs::symlink(&other, &path)?;
        assert!(pin().is_err());
        fs::remove_file(&path)?;
        for mode in [0o775, 0o757, 0o644] {
            executable(&path, SCRIPT, mode)?;
            assert!(pin().is_err());
        }
        for bad in ["#!/usr/bin/env node\n", "#!/tmp/node\n", "echo fallback\n"] {
            executable(&path, bad.as_bytes(), 0o755)?;
            assert!(pin().is_err());
        }
        let header = if cfg!(target_os = "macos") {
            b"\xcf\xfa\xed\xfe"
        } else {
            b"\x7fELF"
        };
        let mut binary = [0; 10];
        binary[..4].copy_from_slice(header);
        executable(&path, &binary, 0o755)?;
        assert_eq!(pin()?.path, path);
        executable(&path, SCRIPT, 0o755)?;
        let pinned = pin()?;
        assert_eq!(pinned.path, path);
        fs::rename(&other, &path)?;
        assert!(
            pinned
                .command(
                    &home,
                    &home,
                    Some(wire),
                    SessionPermissionMode::ReadOnlyPlan
                )
                .is_err()
        );
        let pinned = pin()?;
        executable(&path, SCRIPT, 0o775)?;
        assert!(
            pinned
                .command(
                    &home,
                    &home,
                    Some(wire),
                    SessionPermissionMode::ReadOnlyPlan
                )
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn claude_version_link_rejects_wrong_evidence_or_retargeting() -> Check {
    use std::os::unix::fs::symlink;
    let dir = mock_home()?;
    let home = dir.path().canonicalize()?;
    let link = home.join(".local/bin/claude");
    let versions = home.join(".local/share/claude/versions");
    fs::create_dir_all(&versions)?;
    let pin = || Installation::pin_in(Engine::Claude, &home);
    let point_to = |name| -> Check {
        let path = versions.join(name);
        executable(&path, SCRIPT, 0o755)?;
        symlink(path, &link)?;
        Ok(())
    };
    point_to("latest")?;
    assert!(pin().is_err());
    fs::remove_file(&link)?;
    point_to("2.1.248")?;
    let target = Target {
        product: Product::Claude,
        binary: hex_core::sha256(SCRIPT),
        ..target()
    };
    assert!(
        pin()?
            .with_selection(
                target,
                None,
                Some(&Evidence {
                    target,
                    levels: &[]
                })
            )
            .is_err()
    );
    let target = Target {
        version: "2.1.248",
        ..target
    };
    let proof = Evidence {
        target,
        levels: &[],
    };
    let pinned = pin()?.with_selection(target, None, Some(&proof))?;
    let (command, _) = pinned.command(
        &home,
        &home,
        Some(ClaudeStreamV1),
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    assert_eq!(command.get_program(), versions.join(target.version));
    fs::remove_file(&link)?;
    point_to("2.1.249")?;
    assert!(
        pinned
            .command(
                &home,
                &home,
                Some(ClaudeStreamV1),
                SessionPermissionMode::ReadOnlyPlan
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn exact_stream_product_version_digest_model_and_effort_are_required() -> Check {
    for (engine, product, wire, name) in STREAMS {
        let dir = mock_home()?;
        let home = dir.path().canonicalize()?;
        let path = home.join(".local/bin").join(name);
        executable(&path, SCRIPT, 0o755)?;
        let pin = || Installation::pin_in(engine, &home);
        let target = Target {
            product,
            binary: hex_core::sha256(SCRIPT),
            ..target()
        };
        let proof = Evidence {
            target,
            levels: &[High, EffortLevel::Minimal],
        };
        for other in [Product::Claude, Product::Gemini, Product::Codex] {
            if product != other {
                let wrong = Target {
                    product: other,
                    ..target
                };
                let matched = Evidence {
                    target: wrong,
                    levels: &[],
                };
                assert!(pin()?.with_selection(wrong, None, Some(&matched)).is_err());
            }
        }
        assert!(pin()?.with_selection(target, None, None).is_err());
        for wrong in [
            Target {
                version: "9.8.6",
                ..target
            },
            Target {
                model: "wrong",
                ..target
            },
            Target {
                binary: hex_core::sha256(b"different"),
                ..target
            },
        ] {
            assert!(pin()?.with_selection(wrong, None, Some(&proof)).is_err());
            if wrong.binary != target.binary {
                let forged = Evidence {
                    target: wrong,
                    ..proof
                };
                assert!(pin()?.with_selection(wrong, None, Some(&forged)).is_err());
            }
        }
        for level in [Low, EffortLevel::Minimal] {
            assert!(
                pin()?
                    .with_selection(target, Some(level), Some(&proof))
                    .is_err()
            );
        }
        let high = pin()?.with_selection(target, Some(High), Some(&proof));
        if product == Product::Gemini {
            assert!(high.is_err());
        } else {
            assert_eq!(high?.selection, ["--model", "demo-1", "--effort", "high"]);
        }
        let mut selected = pin()?.with_selection(target, None, Some(&proof))?;
        assert_eq!(selected.selection, ["--model", "demo-1"]);
        assert_eq!(
            selected.attach_images("demo-1", vec![home.join("test.png")]),
            Err(AgentError::UnsupportedAttachment)
        );
        assert!(selected.draft_source().is_err());
        for cli in [
            None,
            Some(CodexExecV1),
            Some(ClaudeStreamV1),
            Some(GeminiStreamV1),
        ] {
            if cli != Some(wire) {
                assert!(
                    selected
                        .command(&home, &home, cli, SessionPermissionMode::ReadOnlyPlan)
                        .is_err()
                );
            }
        }
        let before = pin()?;
        let moved = home.join("original");
        fs::rename(&path, &moved)?;
        std::os::unix::fs::symlink(&moved, &path)?;
        assert!(before.with_selection(target, None, Some(&proof)).is_err());
        assert!(
            selected
                .command(
                    &home,
                    &home,
                    Some(wire),
                    SessionPermissionMode::ReadOnlyPlan
                )
                .is_err()
        );
    }
    Ok(())
}

struct RecordingHost {
    binding: session::NativeBinding,
    redactor: SecretRedactor,
    reads: std::sync::Mutex<Vec<String>>,
    deltas: std::sync::Mutex<Vec<String>>,
    gate_file: Option<PathBuf>,
    gate_after: usize,
    cancel_on_tail: Option<TurnCancel>,
    acknowledged: AtomicBool,
}

impl RecordingHost {
    fn dummy() -> std::io::Result<(tempfile::TempDir, Self)> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("ws");
        let private_home = dir.path().join("priv");
        fs::create_dir_all(&root)?;
        fs::create_dir_all(&private_home)?;
        let root = root.canonicalize()?;
        let private_home = private_home.canonicalize()?;
        let meta = root.metadata()?;
        let binding = session::NativeBinding {
            linked_roots: vec![],
            account_home_override: None,
            subject: hex_core::BotId::from_uuid(hex_core::UuidV7::from_parts(1, 0, [1; 8])),
            session: hex_core::SessionId::from_uuid(hex_core::UuidV7::from_parts(2, 0, [2; 8])),
            generation: 1,
            root,
            identity: (meta.dev(), meta.ino()),
            private_home,
            protocol: session::NativeProtocol::CodexAppServer,
            binary: hex_core::sha256(b"dummy"),
            requested: SessionPermissionMode::ReadOnlyPlan,
            ancestor: SessionPermissionMode::ReadOnlyPlan,
            organization: SessionPermissionMode::ReadOnlyPlan,
            capability: SessionPermissionMode::ReadOnlyPlan,
            workspace_bound: true,
            expires: std::time::Instant::now() + Duration::from_secs(60),
            ade: None,
        };
        Ok((
            dir,
            Self {
                binding,
                redactor: SecretRedactor::new(),
                reads: Default::default(),
                deltas: std::sync::Mutex::new(Vec::new()),
                gate_file: None,
                gate_after: 0,
                cancel_on_tail: None,
                acknowledged: AtomicBool::default(),
            },
        ))
    }

    fn chunks(&self) -> Vec<String> {
        self.deltas.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl session::NativeHost for RecordingHost {
    fn binding(&self) -> Result<session::NativeBinding> {
        Ok(self.binding.clone())
    }

    fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }

    fn register(&self, _: &session::NativeBinding, _: &TurnCancel) -> Result<()> {
        Ok(())
    }

    fn launch(&self, _: &session::NativeBinding, mut cmd: Command) -> Result<std::process::Child> {
        cmd.spawn().map_err(|_| Unavailable)
    }

    fn resume(&self, _: &session::NativeBinding, _: &str) -> Result<()> {
        Ok(())
    }

    fn begin_turn(
        &self,
        _: &session::NativeBinding,
        _: u64,
        _: hex_core::ContentDigest,
    ) -> Result<()> {
        Ok(())
    }

    fn on_telemetry(&self, event: NativeTelemetryEvent) {
        if let NativeTelemetryEvent::ReadTool { key, .. } = &event {
            self.reads
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(key.clone());
        }
        if matches!(
            event,
            NativeTelemetryEvent::SteerSettled(_, SteerDisposition::Injected)
        ) && self
            .cancel_on_tail
            .as_ref()
            .is_some_and(|token| !token.is_cancelled())
        {
            self.acknowledged.store(true, Ordering::Release);
        }
    }

    fn on_delta(&self, delta: &str) -> Result<()> {
        if let Some(token) = &self.cancel_on_tail {
            assert_eq!(delta, "heldtail");
            token.cancel();
            return Err(Stale);
        }
        let count = {
            let mut guard = self.deltas.lock().map_err(|_| Stale)?;
            guard.push(delta.to_owned());
            guard.len()
        };
        if let Some(gate) = &self.gate_file
            && count >= self.gate_after
            && !gate.exists()
        {
            let _ = fs::write(gate, b"go");
        }
        Ok(())
    }

    fn quiesce(&self, _: &session::NativeBinding, _: u64) -> Result<()> {
        Ok(())
    }

    fn classify(&self, _: &Value) -> Result<(hex_core::ToolRiskClass, bool)> {
        Ok((hex_core::ToolRiskClass::ReadOnlyProbe, false))
    }

    async fn review(
        &self,
        _: &session::NativeCall,
        _: &Value,
    ) -> Result<Option<session::NativeReceipt>> {
        Ok(None)
    }

    fn consume(&self, _: session::NativeReceipt) -> Result<()> {
        Ok(())
    }

    fn finish(&self, _: &session::NativeBinding, _: Option<GroupExit>, _: bool) {}
}

#[tokio::test]
async fn d65_streaming_emits_deltas_before_turn_completed_with_cjk_and_d64_breaks() -> Check {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let home = dir.path().canonicalize()?;
    let bin = home.join(".local/bin");
    let root = home.join("ws");
    let private_home = home.join("priv");
    for path in [&home, &home.join(".local"), &bin, &root, &private_home] {
        fs::create_dir_all(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let gate = private_home.join("release_complete");
    let script = format!(
        r#"#!/bin/sh
set -eu
read -r _init
echo '{{"id":1,"result":{{}}}}'
read -r _inited
read -r _thread
echo '{{"id":2,"result":{{"approvalsReviewer":"user","approvalPolicy":"on-request","sandbox":{{"type":"readOnly","networkAccess":false}},"thread":{{"id":"th-d65"}}}}}}'
read -r _turn
echo '{{"id":3,"result":{{"turn":{{"id":"tu-d65"}}}}}}'
for status in completed failed cancelled declined; do
  echo '{{"method":"item/completed","params":{{"threadId":"th-d65","turnId":"tu-d65","item":{{"id":"'"$status"'","type":"commandExecution","status":"'"$status"'","commandActions":[{{"type":"listFiles","path":"orbit-atlas"}}]}}}}}}'
done
echo '{{"method":"error","params":{{"threadId":"th-d65","turnId":"tu-d65","willRetry":true}}}}'
echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-d65","turnId":"tu-d65","itemId":"m1","delta":"Hello world "}}}}'
echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-d65","turnId":"tu-d65","itemId":"m1","delta":"你好"}}}}'
echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-d65","turnId":"tu-d65","itemId":"m1","delta":"世界"}}}}'
echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-d65","turnId":"tu-d65","itemId":"m2","delta":"完成"}}}}'
i=0
while [ ! -f "{}" ] && [ "$i" -lt 400 ]; do
  /bin/sleep 0.01
  i=$((i + 1))
done
if [ ! -f "{}" ]; then
  exit 91
fi
echo '{{"method":"turn/completed","params":{{"threadId":"th-d65","turn":{{"id":"tu-d65","status":"completed"}}}}}}'
read -r _eof || true
"#,
        gate.display(),
        gate.display()
    );
    let codex_path = bin.join("codex");
    fs::write(&codex_path, script.as_bytes())?;
    fs::set_permissions(&codex_path, fs::Permissions::from_mode(0o700))?;
    let digest = hex_core::sha256(script.as_bytes());
    let install =
        Installation::from_verified_path_with_home("codex", home, codex_path, digest, None)?;
    let meta = root.metadata()?;
    let host = RecordingHost {
        binding: session::NativeBinding {
            linked_roots: vec![],
            account_home_override: None,
            subject: hex_core::BotId::from_uuid(hex_core::UuidV7::from_parts(3, 0, [3; 8])),
            session: hex_core::SessionId::from_uuid(hex_core::UuidV7::from_parts(4, 0, [4; 8])),
            generation: 1,
            root,
            identity: (meta.dev(), meta.ino()),
            private_home,
            protocol: session::NativeProtocol::CodexAppServer,
            binary: digest,
            requested: SessionPermissionMode::ReadOnlyPlan,
            ancestor: SessionPermissionMode::ReadOnlyPlan,
            organization: SessionPermissionMode::ReadOnlyPlan,
            capability: SessionPermissionMode::ReadOnlyPlan,
            workspace_bound: true,
            expires: std::time::Instant::now() + Duration::from_secs(30),
            ade: None,
        },
        redactor: SecretRedactor::new(),
        reads: Default::default(),
        deltas: std::sync::Mutex::new(Vec::new()),
        gate_file: Some(gate.clone()),
        gate_after: 3,
        cancel_on_tail: None,
        acknowledged: AtomicBool::default(),
    };
    let (tx, rx) = session::native_mailbox();
    let (turn, _steer, done) = session::NativeTurn::prepare("stream test".into());
    tx.send(turn).await?;
    drop(tx);
    let cancel = TurnCancel::default();
    install.serve(&host, None, rx, cancel).await?;
    let reply = done.await?;
    // INV-V417-SEC1-06: a refusal never ran, so it cannot produce a ReadChip.
    assert_eq!(
        *host.reads.lock().unwrap_or_else(|e| e.into_inner()),
        ["completed", "failed", "cancelled"]
    );
    let chunks = host.chunks();
    assert!(
        gate.exists(),
        "host must receive >= 3 on_delta callbacks before turn/completed"
    );
    assert!(
        chunks.len() >= 3,
        "expected >= 3 live chunks, got {chunks:?}"
    );
    assert_eq!(chunks.concat(), reply.text);
    assert_eq!(reply.text, "Hello world 你好世界\n\n完成");
    Ok(())
}

#[test]
fn d65_stream_sanitizer_strips_cross_chunk_ansi_csi_and_osc() -> Check {
    let (_dir, host) = RecordingHost::dummy()?;
    let mut sanitizer = stream::StreamSanitizer::default();
    let parts = [
        "\x1b",
        "[31mhello ",
        "\x1b]0;window-title",
        "\x07world ",
        "\x1b]0;st-title\x1b",
        "\\ok",
    ];
    for part in parts {
        sanitizer.push(part, host.redactor(), &host)?;
    }
    let full = sanitizer.finish(host.redactor(), &host)?;
    let chunks = host.chunks();
    assert_eq!(chunks.concat(), full);
    assert_eq!(full, "hello world ok");
    assert_eq!(full, stream::sanitize(&parts.concat(), host.redactor()));
    assert!(chunks.iter().all(|c| !c.contains('\x1b')));
    Ok(())
}

#[test]
fn d65_stream_sanitizer_blocks_cross_chunk_secret_leak_and_cross_boundary_bearer() -> Check {
    let (_dir, host) = RecordingHost::dummy()?;
    let mut sanitizer = stream::StreamSanitizer::default();
    let mut rejected = false;
    for part in [
        "prefix ",
        "sk-proj-",
        "1234567890abcdefghijklmnop",
        " suffix",
    ] {
        match sanitizer.push(part, host.redactor(), &host) {
            Ok(()) => {}
            Err(AgentError::Denied) => {
                rejected = true;
                break;
            }
            Err(other) => return Err(other.into()),
        }
    }
    assert!(rejected, "split sk-proj- secret must be rejected");
    assert!(sanitizer.is_poisoned() && sanitizer.redaction_rejected());
    assert_eq!(
        sanitizer.push(" after", host.redactor(), &host),
        Err(AgentError::Denied)
    );
    assert_eq!(
        sanitizer.finish(host.redactor(), &host),
        Err(AgentError::Denied)
    );
    let chunks = host.chunks();
    for chunk in &chunks {
        assert!(!chunk.contains("sk-proj-"), "leaked prefix: {chunk:?}");
        assert!(
            !chunk.contains("1234567890"),
            "leaked secret payload: {chunk:?}"
        );
    }

    // Cross-boundary multi-token secret ("Bearer " + token) must fail closed before emission.
    let (_dir2, host2) = RecordingHost::dummy()?;
    let mut sanitizer2 = stream::StreamSanitizer::default();
    sanitizer2.push("Bearer ", host2.redactor(), &host2)?;
    let err = sanitizer2.push("abcdefgh1234 ", host2.redactor(), &host2);
    assert_eq!(err, Err(AgentError::Denied));
    assert!(sanitizer2.is_poisoned() && sanitizer2.redaction_rejected());
    assert_eq!(
        sanitizer2.finish(host2.redactor(), &host2),
        Err(AgentError::Denied)
    );
    assert!(
        host2.chunks().iter().all(|c| !c.contains("abcdefgh1234")),
        "secret token must never be emitted before fail-closed check"
    );
    Ok(())
}

#[test]
fn d65_stream_sanitizer_rejects_overflow_over_64kib_fail_closed() -> Check {
    let (_dir, host) = RecordingHost::dummy()?;
    let mut sanitizer = stream::StreamSanitizer::default();
    let block = "a".repeat(16_384);
    // D70 R5 raised MAX_TEXT from 64 KiB to 256 KiB (16 * 16_384).
    for _ in 0..16 {
        sanitizer.push(&block, host.redactor(), &host)?;
    }
    assert_eq!(
        sanitizer.push("x", host.redactor(), &host),
        Err(AgentError::TooLarge)
    );
    Ok(())
}

#[test]
fn d70_stream_sanitizer_allows_benign_code_and_html_over_64kib() -> Check {
    let (_dir, host) = RecordingHost::dummy()?;
    let mut sanitizer = stream::StreamSanitizer::default();
    // Benign code with `token = '...'` and `session: '...'` split across chunks must NOT fail or wipe.
    for part in [
        "const token = ",
        "'abc12345';\n",
        "const cfg = { session: ",
        "'local-demo', theme: 'dark' };\n",
    ] {
        sanitizer.push(part, host.redactor(), &host)?;
    }
    // Stream > 64 KiB of benign SVG/HTML cleanly under the 256 KiB cap.
    let svg_chunk =
        "<rect x=\"0\" y=\"0\" width=\"10\" height=\"10\" fill=\"#223344\"/>\n".repeat(256);
    for _ in 0..6 {
        sanitizer.push(&svg_chunk, host.redactor(), &host)?;
    }
    let full = sanitizer.finish(host.redactor(), &host)?;
    assert!(full.len() > 65_536);
    assert!(host.redactor().inspect(&full).is_ok());
    assert!(full.contains("const token = [REDACTED]"));
    assert!(full.contains("session: [REDACTED]"));
    assert_eq!(host.chunks().concat(), full);
    Ok(())
}

struct AcpUnitPort {
    verifier: hex_core::PlatformHandleVerifier,
    redactor: SecretRedactor,
    workspace: String,
    claimed: Option<TurnDispatch>,
    queue: std::collections::VecDeque<Outbound>,
}

impl ResourcePort for AcpUnitPort {
    fn attachments(&mut self, _: &TurnDispatch, _: &str) -> Result<AuthorizedAttachments> {
        Ok(Default::default())
    }
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> Result<String> {
        Err(Denied)
    }
}

impl AgentHostPort for AcpUnitPort {
    fn verifier(&self) -> &hex_core::PlatformHandleVerifier {
        &self.verifier
    }
    fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> hex_core::LogicalTime {
        hex_core::LogicalTime::new(1)
    }
    fn workspace(&self, _: &hex_core::RunRef) -> Result<String> {
        Ok(self.workspace.clone())
    }
    fn claim_start(&mut self, s: &OpenSpec) -> Result<()> {
        self.claimed = Some(s.fence.clone());
        Ok(())
    }
    fn current(&self, f: &TurnDispatch) -> bool {
        self.claimed.as_ref().is_none_or(|b| b == f)
    }
    fn send(
        &mut self,
        _: &hex_core::RunRef,
        _: &TurnDispatch,
        _: Option<&hex_core::SecretHandle>,
        io: Outbound,
    ) -> Result<()> {
        self.queue.push_back(io);
        Ok(())
    }
    fn emit(&mut self, _: Event) -> Result<()> {
        Ok(())
    }
}

struct AcpTestHost {
    fault: Option<&'static str>,
    driver_error: std::sync::OnceLock<AgentError>,
    diagnostics: std::sync::Mutex<Vec<(u64, &'static str)>>,
    revoke_during_quiesce: Option<TurnCancel>,
    revoked_output: std::sync::atomic::AtomicBool,
    binding: session::NativeBinding,
    redactor: SecretRedactor,
    deltas: std::sync::Mutex<Vec<String>>,
    decisions: std::sync::Mutex<std::collections::VecDeque<bool>>,
    acp_open_state: std::sync::Mutex<Option<(OpenSpec, AcpUnitPort)>>,
}

impl AcpTestHost {
    fn new(
        script: &str,
        decisions: Vec<bool>,
    ) -> std::result::Result<(tempfile::TempDir, Installation, Self), Box<dyn std::error::Error>>
    {
        use std::os::unix::fs::PermissionsExt;
        struct FixedEntropy([u8; 32]);
        impl hex_core::Entropy for FixedEntropy {
            fn fill_bytes(&mut self, dest: &mut [u8]) {
                dest.copy_from_slice(&self.0);
            }
        }
        let dir = tempfile::tempdir()?;
        let home = dir.path().canonicalize()?;
        let bin = home.join(".local/bin");
        let root = home.join("ws");
        let private_home = home.join("priv");
        for path in [&home, &home.join(".local"), &bin, &root, &private_home] {
            fs::create_dir_all(path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        let agy_path = bin.join("agy");
        let program = format!("#!/bin/sh\nset -eu\n{script}\n");
        fs::write(&agy_path, program.as_bytes())?;
        fs::set_permissions(&agy_path, fs::Permissions::from_mode(0o700))?;
        let digest = hex_core::sha256(program.as_bytes());
        let install =
            Installation::from_verified_path_with_home("agy", home, agy_path, digest, None)?;
        let meta = root.metadata()?;
        let uid = |n: u16| hex_core::UuidV7::from_parts(72, n, [7; 8]);
        let session_id = hex_core::SessionId::from_uuid(uid(1));
        let bot_id = hex_core::BotId::from_uuid(uid(2));
        let turn_id = hex_core::TurnId::from_uuid(uid(3));
        let epoch = hex_core::ExecutionEpoch::initial();
        let (issuer, verifier) =
            hex_core::PlatformHandlePair::bootstrap(&mut FixedEntropy([72; 32]));
        let host_id = hex_core::ExecutionHostId::local_host();
        let run_ref = issuer.mint_run_ref(uid(7), host_id.clone());
        let fence = TurnDispatch {
            token: hex_core::FencingToken::new(session_id, bot_id, turn_id, epoch),
            slot: 0,
            backend_id: hex_core::BackendId::from_uuid(uid(4)),
            attempt: hex_core::AttemptId::from_uuid(uid(9)),
            request: hex_core::RequestId::from_uuid(uid(10)),
            membership_revision: hex_core::MemberVersion::initial(),
        };
        let prompt = hex_core::HandoffCapsule::build(hex_core::HandoffCapsuleInput {
            capsule_id: hex_core::CapsuleId::from_uuid(uid(11)),
            session_id,
            group_id: None,
            bot_id,
            turn_id,
            source_epoch: epoch,
            high_watermark: hex_core::Seq::ZERO,
            policy_revision: hex_core::Revision::initial(),
            goal: "acp test".into(),
            constraints: vec![],
            reply_slot: "m".into(),
            workspace_snapshot: hex_core::WorkspaceSnapshot {
                scope: hex_core::WorkspaceScope::Unbound,
                git_branch: None,
                git_head: None,
                dirty_files: vec![],
            },
            decisions: vec![],
            completed_tool_receipts: vec![],
            pending_effects: vec![],
            timeline_digest: String::new(),
            identity_header: hex_core::CapsuleIdentityHeader {
                bot_id,
                soul_rev: hex_core::SoulRev::initial(),
                soul_markdown: String::new(),
                memory_snippets: vec![],
            },
            payload_bytes: vec![],
        });
        let mut backend = hex_core::AgentBackend::new(
            fence.backend_id,
            host_id,
            "local",
            hex_core::BackendTransport::Acp,
            hex_core::CapabilityMask::all(),
            hex_core::ExecutionMode::Opaque,
            4096,
        );
        backend.installation = hex_core::InstallationAxis::Available;
        backend.auth = Auth::Authenticated;
        backend.session_ready = Ready::Ready;
        let spec = OpenSpec {
            fence,
            run: run_ref,
            credential_ref: None,
            deadline_ms: u64::MAX,
            backend,
            prompt,
        };
        let port = AcpUnitPort {
            verifier,
            redactor: SecretRedactor::new(),
            workspace: root.to_string_lossy().into_owned(),
            claimed: None,
            queue: Default::default(),
        };
        let binding = session::NativeBinding {
            linked_roots: vec![],
            account_home_override: None,
            subject: bot_id,
            session: session_id,
            generation: 1,
            root,
            identity: (meta.dev(), meta.ino()),
            private_home,
            protocol: session::NativeProtocol::AgyAcp,
            binary: digest,
            requested: SessionPermissionMode::ControlledApproval,
            ancestor: SessionPermissionMode::FullAutonomy,
            organization: SessionPermissionMode::FullAutonomy,
            capability: SessionPermissionMode::FullAutonomy,
            workspace_bound: true,
            expires: std::time::Instant::now() + Duration::from_secs(30),
            ade: None,
        };
        Ok((
            dir,
            install,
            Self {
                binding,
                driver_error: Default::default(),
                fault: None,
                diagnostics: Default::default(),
                revoke_during_quiesce: None,
                revoked_output: std::sync::atomic::AtomicBool::new(false),
                redactor: SecretRedactor::new(),
                deltas: std::sync::Mutex::new(Vec::new()),
                decisions: std::sync::Mutex::new(decisions.into()),
                acp_open_state: std::sync::Mutex::new(Some((spec, port))),
            },
        ))
    }

    fn chunks(&self) -> Vec<String> {
        self.deltas.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl session::NativeHost for AcpTestHost {
    fn on_driver_error(&self, err: AgentError) {
        let _ = self.driver_error.set(err);
    }
    fn direct_revocation(&self) -> Option<&TurnCancel> {
        self.revoke_during_quiesce.as_ref()
    }
    fn on_acp_diagnostic(&self, turn: u64, cause: session::AcpDiagnostic) {
        if let Ok(mut codes) = self.diagnostics.lock() {
            codes.push((turn, cause.token()));
        }
    }
    fn revoke_output(&self) {
        self.revoked_output.store(true, Ordering::Release);
    }
    fn binding(&self) -> Result<session::NativeBinding> {
        Ok(self.binding.clone())
    }
    fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }
    fn register(&self, _: &session::NativeBinding, _: &TurnCancel) -> Result<()> {
        Ok(())
    }
    fn launch(&self, _: &session::NativeBinding, mut cmd: Command) -> Result<std::process::Child> {
        cmd.spawn().map_err(|_| Unavailable)
    }
    fn open_acp(&self, backend: AcpBackend) -> Result<(Session, Outbound)> {
        let (spec, mut port) = self
            .acp_open_state
            .lock()
            .map_err(|_| Denied)?
            .take()
            .ok_or(Denied)?;
        let session = backend.open(spec, &mut port)?;
        Ok((session, port.queue.pop_front().ok_or(Denied)?))
    }
    fn resume(&self, _: &session::NativeBinding, _: &str) -> Result<()> {
        Ok(())
    }
    fn begin_turn(
        &self,
        _: &session::NativeBinding,
        _: u64,
        _: hex_core::ContentDigest,
    ) -> Result<()> {
        Ok(())
    }
    fn on_delta(&self, delta: &str) -> Result<()> {
        if self.fault == Some("output") {
            return Err(Denied);
        }
        self.deltas
            .lock()
            .map_err(|_| Stale)?
            .push(delta.to_owned());
        Ok(())
    }
    fn quiesce(&self, _: &session::NativeBinding, _: u64) -> Result<()> {
        if self.fault == Some("quiesce") {
            return Err(Denied);
        }
        if let Some(token) = &self.revoke_during_quiesce {
            token.cancel();
        }
        Ok(())
    }
    fn classify(&self, req: &Value) -> Result<(hex_core::ToolRiskClass, bool)> {
        if req["toolCall"]["kind"] == "read" {
            return Ok((hex_core::ToolRiskClass::ReadOnlyProbe, false));
        }
        Ok((hex_core::ToolRiskClass::CommandExec, false))
    }
    async fn review(
        &self,
        call: &session::NativeCall,
        _: &Value,
    ) -> Result<Option<session::NativeReceipt>> {
        if self.fault == Some("wait_for_peer_exit") {
            return std::future::pending().await;
        }
        if self.fault == Some("review") {
            return Err(AgentError::Conflict);
        }
        let allow = self
            .decisions
            .lock()
            .map_err(|_| Denied)?
            .pop_front()
            .unwrap_or(false);
        if allow {
            Ok(Some(session::NativeReceipt {
                call: call.clone(),
                expires: if self.fault == Some("expired") {
                    std::time::Instant::now()
                } else {
                    call.binding.expires
                },
                authority: session::NativeAuthority::Human,
            }))
        } else {
            Ok(None)
        }
    }
    fn consume(&self, _: session::NativeReceipt) -> Result<()> {
        if self.fault == Some("commit") {
            return Err(Stale);
        }
        Ok(())
    }
    fn finish(&self, _: &session::NativeBinding, _: Option<GroupExit>, _: bool) {}
}

async fn serve_acp_turn(
    install: Installation,
    host: &AcpTestHost,
) -> std::result::Result<(Result<()>, Option<session::NativeReply>), Box<dyn std::error::Error>> {
    let (tx, rx) = session::native_mailbox();
    let (turn, _steer, done) = session::NativeTurn::prepare("acp test".into());
    tx.send(turn).await?;
    drop(tx);
    let res = install.serve(host, None, rx, TurnCancel::default()).await;
    Ok((res, done.await.ok()))
}

async fn run_acp_turn(
    script: &str,
    decisions: Vec<bool>,
) -> std::result::Result<
    (Result<()>, Option<session::NativeReply>, Vec<String>),
    Box<dyn std::error::Error>,
> {
    let (_dir, install, host) = AcpTestHost::new(script, decisions)?;
    let (res, reply) = serve_acp_turn(install, &host).await?;
    Ok((res, reply, host.chunks()))
}

const ACP_HANDSHAKE: &str = r#"
read -r _init
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
read -r _new
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"agy-u1","modes":{"currentModeId":"default","availableModes":[{"id":"default"}]}}}'
read -r _prompt
"#;

#[tokio::test]
async fn inv_v48_sec6_02_settlement_is_per_turn_and_never_fakes_output() -> Check {
    for stop in ["max_tokens", "max_turn_requests"] {
        let script = format!(
            r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"{stop}"}}}}'
"#
        );
        let (result, reply, text) = run_acp_turn(&script, vec![]).await?;
        assert!(result.is_err() && reply.is_none() && text.is_empty());
    }
    for (tail, expected) in [
        ("", "acp_eof"),
        ("printf '{'", "acp_transport_unavailable"),
        ("echo '{'", "acp_invalid_frame"),
    ] {
        let script = format!(
            r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-u1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"prefix"}}}}}}}}'
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"max_tokens"}}}}'
read -r _next
{tail}
"#
        );
        let (_dir, install, host) = AcpTestHost::new(&script, vec![])?;
        let (tx, rx) = session::native_mailbox();
        let (a, _, first) = session::NativeTurn::prepare("first".into());
        let (b, _, second) = session::NativeTurn::prepare("second".into());
        tx.send(a).await?;
        tx.send(b).await?;
        drop(tx);
        assert!(
            install
                .serve(&host, None, rx, TurnCancel::default())
                .await
                .is_err()
        );
        assert_eq!(first.await?.text, "prefix");
        assert!(second.await.is_err());
        assert_eq!(
            host.diagnostics.lock().map_err(|_| "poison")?.as_slice(),
            &[(1, "acp_stop:max_tokens"), (2, expected)]
        );
    }
    Ok(())
}

#[tokio::test]
async fn inv_v48_sec6_02_quiesce_revocation_wins_over_successful_truncation() -> Check {
    let script = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-u1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"partial"}}}}}}}}'
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"max_tokens"}}}}'
read -r _eof || true
"#
    );
    let (_dir, install, mut host) = AcpTestHost::new(&script, vec![])?;
    host.revoke_during_quiesce = Some(TurnCancel::default());
    let (tx, rx) = session::native_mailbox();
    let (turn, _, reply) = session::NativeTurn::prepare("quiesce".into());
    tx.send(turn).await?;
    drop(tx);
    assert!(
        install
            .serve(&host, None, rx, TurnCancel::default())
            .await
            .is_err()
    );
    assert!(reply.await.is_err());
    assert_eq!(host.driver_error.get(), Some(&Denied));
    assert_eq!(
        host.diagnostics.lock().map_err(|_| "poison")?.as_slice(),
        &[(1, "acp_denied:binding")]
    );
    Ok(())
}

#[tokio::test]
async fn d72_1a_acp_reject_once_cancelled_and_refusal_settle_cleanly() -> Check {
    // 1. reject_once + stopReason: "cancelled" with empty text -> neutral fallback emitted.
    let script_cancelled = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"execute","toolCallId":"tc1","rawInput":{{"cmd":"http.server"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
read -r resp
case "$resp" in *'"optionId":"reject"'*) ;; *) exit 91;; esac
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"cancelled"}}}}'
read -r _eof || true
"#
    );
    let (res, reply, chunks) = run_acp_turn(&script_cancelled, vec![false]).await?;
    assert_eq!(res, Ok(()));
    let reply = reply.ok_or("expected reply on clean cancelled reject")?;
    assert_eq!(reply.text, "Requested action was rejected.");
    assert_eq!(chunks.concat(), "Requested action was rejected.");

    // 2. reject_once + stopReason: "refusal" with prior text -> existing text preserved.
    let script_refusal = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-u1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Created index.html."}}}}}}}}'
echo '{{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"execute","toolCallId":"tc2","rawInput":{{"cmd":"http.server"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
read -r resp
case "$resp" in *'"optionId":"reject"'*) ;; *) exit 91;; esac
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"refusal"}}}}'
read -r _eof || true
"#
    );
    let (res, reply, chunks) = run_acp_turn(&script_refusal, vec![false]).await?;
    assert_eq!(res, Ok(()));
    let reply = reply.ok_or("expected reply on clean refusal reject")?;
    assert_eq!(reply.text, "Created index.html.");
    assert_eq!(chunks.concat(), "Created index.html.");
    Ok(())
}

#[tokio::test]
async fn d72_1a_acp_reject_once_jsonrpc_error_settles_cleanly() -> Check {
    let script = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"execute","toolCallId":"tc1","rawInput":{{"cmd":"http.server"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
read -r resp
case "$resp" in *'"optionId":"reject"'*) ;; *) exit 91;; esac
echo '{{"jsonrpc":"2.0","id":3,"error":{{"code":-32000,"message":"tool rejected by user"}}}}'
read -r _eof || true
"#
    );
    let (res, reply, chunks) = run_acp_turn(&script, vec![false]).await?;
    assert_eq!(res, Ok(()));
    let reply = reply.ok_or("expected reply on clean jsonrpc error reject")?;
    assert_eq!(reply.text, "Requested action was rejected.");
    assert_eq!(chunks.concat(), "Requested action was rejected.");
    Ok(())
}

#[tokio::test]
async fn d72_1a_acp_reject_then_approve_resets_flag_and_fails_closed() -> Check {
    for terminal in [
        r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"step 3 failed"}}"#,
    ] {
        let script = format!(
            r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"execute","toolCallId":"tc1","rawInput":{{"cmd":"deny-me"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
read -r r1
case "$r1" in *'"optionId":"reject"'*) ;; *) exit 91;; esac
echo '{{"jsonrpc":"2.0","id":"p2","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"edit","toolCallId":"tc2","rawInput":{{"path":"a.txt"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
read -r r2
case "$r2" in *'"optionId":"allow"'*) ;; *) exit 92;; esac
echo '{terminal}'
read -r _eof || true
"#
        );
        let (res, reply, _) = run_acp_turn(&script, vec![false, true]).await?;
        assert_eq!(
            res,
            Err(AgentError::UnknownWrite),
            "subsequent approved tool must reset rejected_tool and fail closed: {terminal}"
        );
        assert!(reply.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn d72_1a_acp_without_rejection_still_fails_closed() -> Check {
    // INV-V410-SEC2-03 / SEC4-01: the provider's stop alone is not a local cancel.
    assert_eq!(
        session::AcpDiagnostic::terminal_failure(Stop::Cancelled, true),
        (Stale, session::AcpDiagnostic::StopCancelled)
    );
    for (terminal, cause) in [
        (
            r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}"#,
            Some((Unavailable, "acp_stop:cancelled")),
        ),
        (
            r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"refusal"}}"#,
            Some((Denied, "acp_stop:refusal")),
        ),
        (
            r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"max_tokens"}}"#,
            Some((AgentError::TooLarge, "acp_stop:max_tokens_empty")),
        ),
        (
            r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"max_turn_requests"}}"#,
            Some((Unavailable, "acp_stop:max_turn_requests_empty")),
        ),
        (
            r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"unprompted error"}}"#,
            None,
        ),
    ] {
        let script = format!(
            r#"{ACP_HANDSHAKE}
echo '{terminal}'
read -r _eof || true
"#
        );
        let (_dir, install, host) = AcpTestHost::new(&script, vec![])?;
        let (res, reply) = serve_acp_turn(install, &host).await?;
        if let Some((expected, diagnostic)) = cause {
            assert_eq!(host.driver_error.get(), Some(&expected), "{terminal}");
            assert_eq!(
                host.diagnostics.lock().map_err(|_| "poison")?.as_slice(),
                &[(1, diagnostic)]
            );
        }
        assert_eq!(
            res,
            Err(AgentError::UnknownWrite),
            "terminal without prior reject_once must still fail closed: {terminal}"
        );
        assert!(reply.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn inv_v410_sec5_01_id_and_tail_diagnostics() -> Check {
    for (fault, cause) in [
        ("id", "acp_denied:session_id"),
        ("output", "acp_denied:output"),
    ] {
        let script = format!(
            r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-u1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"tail"}}}}}}}}'
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
read -r _eof || true
"#
        );
        let (_dir, install, mut host) = AcpTestHost::new(&script, vec![])?;
        if fault == "id" {
            host.redactor.register_canary("agy-u1");
        }
        host.fault = Some(fault);
        let (res, reply) = serve_acp_turn(install, &host).await?;
        assert!(res.is_err() && reply.is_none());
        assert_eq!(host.driver_error.get(), Some(&Denied));
        assert_eq!(
            host.diagnostics.lock().map_err(|_| "poison")?.as_slice(),
            &[(1, cause)]
        );
    }
    Ok(())
}

#[tokio::test]
async fn inv_v410_sec4_06_cancel_and_revocation_together_are_stale() -> Check {
    let script = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
read -r _eof || true
"#
    );
    let (_dir, install, mut host) = AcpTestHost::new(&script, vec![])?;
    let cancel = TurnCancel::default();
    host.revoke_during_quiesce = Some(cancel.clone());
    let (tx, rx) = session::native_mailbox();
    let (turn, _, reply) = session::NativeTurn::prepare("cancel".into());
    tx.send(turn).await?;
    drop(tx);
    assert_eq!(
        install.serve(&host, None, rx, cancel).await,
        Err(AgentError::UnknownWrite)
    );
    assert!(reply.await.is_err());
    assert_eq!(host.driver_error.get(), Some(&Stale));
    Ok(())
}

#[tokio::test]
async fn inv_v410_sec4_04_sec5_01_host_error_diagnostics() -> Check {
    for (stage, error, cause) in [
        ("review", AgentError::Conflict, "acp_host_review"),
        ("expired", Stale, "acp_host_commit"),
        ("commit", Stale, "acp_host_commit"),
        ("quiesce", Denied, "acp_denied:quiesce"),
    ] {
        let script = format!(
            r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":"p","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"read","toolCallId":"read","rawInput":{{"path":"a.txt"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}}]}}}}'
read -r _answer
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
read -r _eof || true
"#
        );
        let (_dir, install, mut host) = AcpTestHost::new(&script, vec![true])?;
        host.fault = Some(stage);
        let (res, reply) = serve_acp_turn(install, &host).await?;
        assert_eq!(res, Err(AgentError::UnknownWrite));
        assert!(reply.is_none());
        assert_eq!(host.driver_error.get(), Some(&error), "{stage}");
        assert_eq!(
            host.diagnostics.lock().map_err(|_| "poison")?.as_slice(),
            &[(1, cause)]
        );
    }
    Ok(())
}

#[tokio::test]
async fn inv_v410_sec4_03_reject_then_read_keeps_rejection() -> Check {
    let script = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"edit","toolCallId":"edit","rawInput":{{"path":"a.txt"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}}}}'
read -r r1
case "$r1" in *'"optionId":"reject"'*) ;; *) exit 91;; esac
echo '{{"jsonrpc":"2.0","id":"p2","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"read","toolCallId":"read","rawInput":{{"path":"a.txt"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}}]}}}}'
read -r r2
case "$r2" in *'"optionId":"allow"'*) ;; *) exit 92;; esac
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"cancelled"}}}}'
read -r _eof || true
"#
    );
    let (res, reply, _) = run_acp_turn(&script, vec![false, true]).await?;
    assert_eq!(res, Ok(()));
    assert_eq!(
        reply.ok_or("no settlement")?.text,
        "Requested action was rejected."
    );
    Ok(())
}

#[tokio::test]
async fn d74_4a_acp_reject_once_end_turn_empty_text_settles_cleanly() -> Check {
    // Positive: reject_once + stopReason: "end_turn" with empty text -> neutral fallback emitted.
    let script_empty = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"execute","toolCallId":"tc1","rawInput":{{"cmd":"open index.html"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
read -r resp
case "$resp" in *'"optionId":"reject"'*) ;; *) exit 91;; esac
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
read -r _eof || true
"#
    );
    let (res, reply, chunks) = run_acp_turn(&script_empty, vec![false]).await?;
    assert_eq!(res, Ok(()));
    let reply = reply.ok_or("expected reply on clean end_turn reject")?;
    assert_eq!(reply.text, "Requested action was rejected.");
    assert_eq!(chunks.concat(), "Requested action was rejected.");

    // Non-empty text with reject_once + end_turn preserves original text unchanged.
    let script_with_text = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-u1","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Wrote index.html."}}}}}}}}'
echo '{{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"execute","toolCallId":"tc2","rawInput":{{"cmd":"open index.html"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
read -r resp
case "$resp" in *'"optionId":"reject"'*) ;; *) exit 91;; esac
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
read -r _eof || true
"#
    );
    let (res, reply, chunks) = run_acp_turn(&script_with_text, vec![false]).await?;
    assert_eq!(res, Ok(()));
    let reply = reply.ok_or("expected reply on non-empty end_turn reject")?;
    assert_eq!(reply.text, "Wrote index.html.");
    assert_eq!(chunks.concat(), "Wrote index.html.");
    Ok(())
}

#[tokio::test]
async fn d74_4a_acp_unrejected_or_reapproved_end_turn_empty_text_does_not_fabricate() -> Check {
    // Negative 1: NO reject_once + stopReason: "end_turn" with empty text -> must stay empty.
    let script_no_reject = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
read -r _eof || true
"#
    );
    let (res, reply, chunks) = run_acp_turn(&script_no_reject, vec![]).await?;
    assert_eq!(res, Ok(()));
    let reply = reply.ok_or("expected empty reply from acp_turn")?;
    assert!(
        reply.text.trim().is_empty(),
        "un-rejected empty end_turn must not fabricate fallback text: {:?}",
        reply.text
    );
    assert!(chunks.concat().trim().is_empty());

    // Negative 2: reject_once -> subsequent tool approved -> stopReason: "end_turn" with empty text.
    let script_reapproved = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"execute","toolCallId":"tc1","rawInput":{{"cmd":"deny-me"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
read -r r1
case "$r1" in *'"optionId":"reject"'*) ;; *) exit 91;; esac
echo '{{"jsonrpc":"2.0","id":"p2","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"edit","toolCallId":"tc2","rawInput":{{"path":"a.txt"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
read -r r2
case "$r2" in *'"optionId":"allow"'*) ;; *) exit 92;; esac
echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
read -r _eof || true
"#
    );
    let (res, reply, chunks) = run_acp_turn(&script_reapproved, vec![false, true]).await?;
    assert_eq!(res, Ok(()));
    let reply = reply.ok_or("expected empty reply from re-approved acp_turn")?;
    assert!(
        reply.text.trim().is_empty(),
        "reject -> approve must reset rejected_tool and not fabricate fallback text: {:?}",
        reply.text
    );
    assert!(chunks.concat().trim().is_empty());
    Ok(())
}

#[test]
fn linked_root_permissions_and_account_homes() -> Check {
    use hex_core::ToolRiskClass;
    use std::os::unix::fs::DirBuilderExt;
    let (dir, host) = RecordingHost::dummy()?;
    let mut b = host.binding;
    let parent = dir.path().canonicalize()?;
    for (alias, read_only) in [("lib", true), ("app", false)] {
        let root = parent.join(alias);
        fs::create_dir(&root)?;
        let m = root.metadata()?;
        b.linked_roots.push(session::LinkedNativeRoot {
            root,
            identity: (m.dev(), m.ino()),
            alias: alias.into(),
            read_only,
        });
    }
    let original = b.protocol;
    for (protocol, flag) in [
        (session::NativeProtocol::ClaudeStream, "--add-dir"),
        (session::NativeProtocol::AgyAcp, "--add-dir"),
        (session::NativeProtocol::GeminiAcp, "--include-directories"),
    ] {
        b.protocol = protocol;
        let mut cmd = Command::new("fixture");
        b.add_dirs(&mut cmd);
        let args = cmd.get_args().collect::<Vec<_>>();
        assert_eq!(args.len(), 4);
        for (pair, r) in args.as_chunks::<2>().0.iter().zip(&b.linked_roots) {
            assert_eq!(pair[0], flag);
            assert_eq!(pair[1], r.root);
        }
    }
    b.protocol = original;
    let mut cmd = Command::new("fixture");
    for (r, expected) in b.linked_roots.iter().zip([false, true]) {
        assert_eq!(
            b.may_mutate(ToolRiskClass::WorkspaceWrite, r.root.join("new").to_str()),
            expected
        );
    }
    let mode = SessionPermissionMode::WorkspaceAuto;
    (b.requested, b.ancestor, b.organization, b.capability) = (mode, mode, mode, mode);
    let policy = b.codex_sandbox();
    assert_eq!(
        policy["writableRoots"],
        serde_json::json!([b.root, b.linked_roots[1].root])
    );
    for (protocol, var) in [
        (session::NativeProtocol::CodexAppServer, "CODEX_HOME"),
        (session::NativeProtocol::ClaudeStream, "CLAUDE_CONFIG_DIR"),
    ] {
        let home = parent.join(var);
        fs::DirBuilder::new().mode(0o700).create(&home)?;
        b.protocol = protocol;
        b.account_home_override = Some(home.clone());
        b.account_env(&mut cmd)?;
        assert!(
            cmd.get_envs()
                .any(|(key, value)| key == var && value == Some(home.as_os_str()))
        );
    }
    b.account_home_override = Some(b.root.clone());
    assert!(b.account_env(&mut cmd).is_err());
    Ok(())
}

#[test]
fn config_without_model_is_not_a_model_id() {
    let effort = r#"model_reasoning_effort="max""#;
    for (selection, expected) in [
        (vec!["--config", effort], vec!["--config", effort]),
        (
            vec!["--model", "fixture", "--config", effort],
            vec!["--config", r#"model="fixture""#, "--config", effort],
        ),
    ] {
        let mut command = Command::new("codex");
        codex_app_server::configure(
            &mut command,
            &selection.into_iter().map(str::to_owned).collect::<Vec<_>>(),
        );
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(
            &args[..9],
            &[
                "app-server",
                "--listen",
                "stdio://",
                "--disable",
                "plugins",
                "--disable",
                "apps",
                "--disable",
                "unbounded_connection_retries"
            ]
        );
        assert_eq!(
            &args[9..11],
            &["--disable", "default_mode_request_user_input"]
        );
        assert_eq!(&args[11..], expected.as_slice());
    }
}

#[test]
fn v44_explicit_mode_echo_cannot_contradict_plan() {
    use serde_json::json;
    for res in [
        json!(null),
        json!({"currentModeId":"default"}),
        json!({"modeId":null}),
        json!({"modes":{"currentModeId":"auto"}}),
    ] {
        assert!(!gemini::valid_mode_ack(&res, "plan"));
    }
    for res in [json!({}), json!({"currentModeId":"plan"})] {
        assert!(gemini::valid_mode_ack(&res, "plan"));
    }
}

impl crate::RuntimeHost for AcpUnitPort {
    fn timestamp(&self) -> hex_core::TimestampMs {
        hex_core::TimestampMs::ZERO
    }
    fn commit(
        &mut self,
        _: &hex_core::SwitchoverState,
        _: &[hex_core::DomainEffect],
        _: Option<&Event>,
    ) -> Result<()> {
        Ok(())
    }
}

#[test]
fn v44_driver_and_backend_cannot_override_route_mode() -> Check {
    use hex_core as c;
    for mode in [c::ExecutionMode::Opaque, c::ExecutionMode::HostMediated] {
        let (_dir, _install, host) = AcpTestHost::new("exit 1", vec![])?;
        let (spec, mut port) = host
            .acp_open_state
            .into_inner()
            .map_err(|_| Denied)?
            .ok_or(Denied)?;
        let uid = |n| c::UuidV7::from_parts(72, n, [7; 8]);
        let slot = c::FallbackSlot {
            backend_id: spec.backend.id,
            model_id: "fixture".into(),
            pool_id: c::PoolId::new("test"),
            effort: None,
            permission_profile: None,
            context_window_tokens: 4096,
            allowed_data_egress: c::DataEgressScope::Unrestricted,
            capabilities: c::CapabilityMask::all(),
        };
        let chain = c::FallbackChain::new(
            c::FallbackChainId::from_uuid(uid(22)),
            c::Revision::initial(),
            vec![slot],
            c::SwitchoverPolicy::default(),
        );
        let token = &spec.fence.token;
        let state = c::SwitchoverState::new(
            token.session_id,
            token.bot_id,
            token.turn_id,
            token.epoch,
            chain,
            mode,
        );
        let mut lane = crate::TurnRuntime::new(state);
        lane.control(&mut port, c::DecisionInput::Start)?;
        let account = crate::Attribution {
            record_id: c::UsageRecordId::from_uuid(uid(23)),
            account: None,
            workspace: None,
            domain: "generation".into(),
            billing: c::BillingMode::UnknownPricing,
        };
        // The actual driver is host-mediated and the backend is opaque. Neither can set the expectation.
        assert!(matches!(
            lane.open(
                &mut port,
                &crate::FakeAgentBackend::quota_429(1),
                spec,
                account
            ),
            Err(Denied)
        ));
        assert!(port.claimed.is_none() && port.queue.is_empty());
    }
    Ok(())
}

#[test]
fn v44_only_availability_errors_enable_switching() {
    use codex_app_server::service_error;
    use serde_json::json;
    for code in [
        "badRequest",
        "inferenceHookDenied",
        "sandboxError",
        "bioPolicy",
        "other",
        "future",
    ] {
        assert_eq!(service_error(&json!({"codexErrorInfo":code})), Denied);
    }
    assert_eq!(
        service_error(&json!({"codexErrorInfo":"modelNotFound"})),
        Unavailable
    );
    assert_eq!(
        service_error(&json!({"codexErrorInfo":"rateLimitExceeded"})),
        AgentError::Budget
    );
    assert_eq!(
        service_error(&json!({"codexErrorInfo":"unauthorized"})),
        AgentError::AuthExpired
    );
    for status in [401, 403, 429, 503] {
        for error in [json!({"httpStatusCode":status}), json!({"code":status})] {
            assert_eq!(service_error(&error) == Unavailable, status == 503);
            assert_eq!(
                service_error(&error) == AgentError::AuthExpired,
                status == 401
            );
        }
        let err = service_error(
            &json!({"codexErrorInfo":{"httpConnectionFailed":{"httpStatusCode":status}}}),
        );
        assert_eq!(err == Unavailable, status == 503);
        assert_eq!(err == AgentError::AuthExpired, status == 401);
    }
}

#[test]
fn inv_v412_sec1_07_codex_instructions_guide_static_reads() -> Check {
    let (_base, host) = RecordingHost::dummy()?;
    let dir = tempfile::tempdir()?;
    let ro = dir.path().canonicalize()?;
    let mut binding = host.binding()?;
    binding.workspace_bound = true;
    binding.linked_roots = vec![LinkedNativeRoot {
        alias: "atlas".into(),
        root: ro.clone(),
        identity: (1, 2),
        read_only: true,
    }];
    let mut params = serde_json::json!({});
    binding.codex_instructions(&mut params, Some("SYS"));
    let text = params["developerInstructions"]
        .as_str()
        .ok_or(AgentError::InvalidFrame)?;
    assert!(text.contains(&ro.display().to_string()));
    assert!(text.contains("\"read_only\":true"));
    assert!(text.contains("do not use python3 -c, node -e, or globs to read files"));
    assert!(text.contains("Never write read_only roots"));
    Ok(())
}

#[test]
fn inv_v412_sec2_03_stream_sanitizer_redacts_sha_and_benign_assignments_for_host() -> Check {
    let (_dir, host) = RecordingHost::dummy()?;
    let mut sanitizer = stream::StreamSanitizer::default();
    let sha1 = "0123456789abcdef0123456789abcdef01234567";
    let sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    assert!(host.redactor().inspect(sha1).is_err());
    assert!(host.redactor().inspect(sha256).is_err());
    assert!(host.redactor().inspect_workspace_source(sha1).is_ok());
    assert!(host.redactor().inspect_workspace_source(sha256).is_ok());
    for part in [
        &format!("Created blue.txt and red.txt at commit {sha1} (digest {sha256}). "),
        "Workspace session: local-demo and pwd: /work/demo complete.\n",
    ] {
        sanitizer.push(part, host.redactor(), &host)?;
    }
    let full = sanitizer.finish(host.redactor(), &host)?;
    assert!(
        host.redactor().inspect(&full).is_ok(),
        "sanitized output must pass Host::project strict redactor.inspect: {full:?}"
    );
    assert!(full.contains("Created blue.txt and red.txt"));
    assert!(full.contains("[REDACTED]"));
    assert!(!full.contains(sha1));
    assert!(!full.contains(sha256));
    assert!(!full.contains("local-demo"));
    assert!(!full.contains("/work/demo"));
    Ok(())
}

#[test]
fn inv_v412_sec2_08_acp_diagnostic_tokens_are_distinct() {
    assert_eq!(
        AcpDiagnostic::HostStreamRedaction.token(),
        "acp_host_stream:redaction"
    );
    assert_eq!(AcpDiagnostic::HostSettled.token(), "acp_host_settled");
    assert_eq!(AcpDiagnostic::DeniedOpen.token(), "acp_denied:open");
    assert_eq!(
        AcpDiagnostic::DeniedToolResult.token(),
        "acp_denied:tool_result"
    );
}

#[tokio::test]
async fn inv_v413_sec2_hard_secret_and_canary_reject_before_benign_redaction() -> Check {
    // 1. Single-chunk, trailing-flush-chunk, and cross-chunk split hard secrets & canaries
    // MUST fail closed BEFORE benign redaction and poison the sanitizer.
    for parts in [
        vec!["leak sk-ant-api03-1234567890abcdefghijklmnop done "],
        vec!["trailing canary-v413-secret-marker"],
        vec!["prefix ", "canary-v413-", "secret-marker", " tail"],
        vec!["-----BEGIN ", "PRIVATE ", "KEY-----"],
        vec!["prefix ", "ghp_1234567890", "abcdefghijklmnop"],
        vec!["token ", "AKIAIOSFODNN7EXAMPLE"],
    ] {
        let (_dir, mut host) = RecordingHost::dummy()?;
        host.redactor.register_canary("canary-v413-secret-marker");
        let mut sanitizer = stream::StreamSanitizer::default();
        let mut rejected = false;
        for part in &parts {
            if let Err(err) = sanitizer.push(part, host.redactor(), &host) {
                assert_eq!(err, AgentError::Denied, "parts={parts:?}");
                rejected = true;
                break;
            }
        }
        if !rejected {
            let fin = sanitizer.finish(host.redactor(), &host);
            assert_eq!(fin, Err(AgentError::Denied), "parts={parts:?}");
        }
        assert!(
            sanitizer.is_poisoned() && sanitizer.redaction_rejected(),
            "sanitizer must stay poisoned after secret hit: {parts:?}"
        );
        assert_eq!(
            sanitizer.finish(host.redactor(), &host),
            Err(AgentError::Denied)
        );
    }

    // 2. End-to-end ACP turn with hard secret/canary split across chunks MUST reject,
    // revoke output, NEVER complete normally, and emit `acp_host_stream:redaction`.
    for (label, chunks) in [
        (
            "single",
            vec!["secret sk-ant-api03-1234567890abcdefghijklmnop "],
        ),
        ("trailing", vec!["ok prefix ", "canary-v413-secret-marker"]),
        ("split", vec!["ok ", "canary-v413-", "secret-marker"]),
    ] {
        let updates: String = chunks
            .iter()
            .map(|c| {
                format!(
                    "echo '{{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"agy-u1\",\"update\":{{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{{\"type\":\"text\",\"text\":\"{c}\"}}}}}}}}'\n"
                )
            })
            .collect();
        let script = format!(
            r#"{ACP_HANDSHAKE}
{updates}echo '{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}'
read -r _eof || true
"#
        );
        let (_dir, install, mut host) = AcpTestHost::new(&script, vec![])?;
        host.redactor.register_canary("canary-v413-secret-marker");
        let (res, reply) = serve_acp_turn(install, &host).await?;
        assert!(res.is_err(), "{label} must reject turn");
        assert!(reply.is_none(), "{label} must never complete normally");
        assert_eq!(host.driver_error.get(), Some(&Denied), "{label}");
        assert!(
            host.revoked_output.load(Ordering::Acquire),
            "{label} must revoke output buffer"
        );
        assert_eq!(
            host.diagnostics.lock().map_err(|_| "poison")?.as_slice(),
            &[(1, "acp_host_stream:redaction")],
            "{label} must report unified acp_host_stream:redaction diagnostic"
        );
    }
    Ok(())
}

#[test]
fn v414_stream_paths_and_seams() -> Check {
    let (_dir, host) = RecordingHost::dummy()?;
    for n in 1..=30 {
        let mut s = stream::StreamSanitizer::default();
        let text = format!(
            "[red.txt](file:///Volumes/HexagonBuildCache/dogfood-projects/v413-acoustics-lab/colors413/red.txt) {}\n\n/Volumes/HexagonBuildCache/dogfood-projects/v413-acoustics-lab/colors413/blue.txt {}",
            "海风吹过".repeat(8),
            "summary ".repeat(76)
        );
        for part in text.chars().collect::<Vec<_>>().chunks(n) {
            s.push(&part.iter().collect::<String>(), host.redactor(), &host)?;
        }
        assert_eq!(s.finish(host.redactor(), &host)?, text);
    }
    Ok(())
}

#[test]
fn v414_glob_depth() {
    for d in [serde_json::json!(3), Value::Null] {
        assert!(
            NativeBinding::permission_reads(
                &serde_json::json!({"fileSystem":{"read":["/tmp"],"globScanMaxDepth":d}})
            )
            .is_some()
        );
    }
    for frame in [
        serde_json::json!({"fileSystem":{"globScanMaxDepth":-1}}),
        serde_json::json!({"fileSystem":{"globScanMaxDepth":1,"write":["/tmp"]}}),
        serde_json::json!({"network":{"enabled":true}}),
    ] {
        assert!(NativeBinding::permission_reads(&frame).is_none());
    }
}

#[tokio::test]
async fn v414_acp_all_chunk_sizes() -> Check {
    let text = "[red.txt](file:///Volumes/HexagonBuildCache/dogfood-projects/v413-acoustics-lab/colors413/red.txt) 海风吹过红蓝两份文档，测试分块长链接与正文之间的边界。\n\n/Volumes/HexagonBuildCache/dogfood-projects/v413-acoustics-lab/colors413/blue.txt 正文继续，两个文件都已完整写入，接下来可以逐一核对。";
    for n in 1..=30 {
        let mut script = ACP_HANDSHAKE.to_owned();
        for part in text.chars().collect::<Vec<_>>().chunks(n) {
            let frame = serde_json::json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-u1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":part.iter().collect::<String>()}}}});
            script.push_str(&format!("printf '%s\\n' '{frame}'\n"));
        }
        script.push_str("echo '{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"stopReason\":\"end_turn\"}}'\nread -r _eof || true\n");
        let (res, reply, _) = run_acp_turn(&script, vec![]).await?;
        res?;
        assert_eq!(reply.ok_or(Denied)?.text, text);
    }
    Ok(())
}

#[test]
fn v414_canary_after_raw_tail_collection() -> Check {
    let (_dir, mut host) = RecordingHost::dummy()?;
    let marker = "canary-v413-secret-marker";
    host.redactor.register_canary(marker);
    for index in 1..marker.len() {
        let mut s = stream::StreamSanitizer::default();
        let text = format!(
            "file:///Volumes/{}red.txt {}{}",
            "example/".repeat(35),
            "body ".repeat(58),
            &marker[..index]
        );
        s.push(&text, host.redactor(), &host)?;
        assert_eq!(
            s.push(&marker[index..], host.redactor(), &host),
            Err(Denied)
        );
        assert!(s.redaction_rejected());
    }
    Ok(())
}

#[test]
fn v414_incremental_identifier_and_hard_entropy() -> Check {
    let (_dir, host) = RecordingHost::dummy()?;
    for value in [
        "Hexagon-v2.0.1-darwin-arm64.tar.gz",
        "a1B2c3D4-5e6F-4123-9abc-DEf012345678",
        "Volumes/HexagonBuildCache/dogfood-projects/v413-acoustics-lab/colors413/red.txt",
    ] {
        for i in 1..value.len() {
            let mut s = stream::StreamSanitizer::default();
            s.push(&format!("prefix {}", &value[..i]), host.redactor(), &host)?;
            s.push(&value[i..], host.redactor(), &host)?;
            assert_eq!(s.finish(host.redactor(), &host)?, format!("prefix {value}"));
        }
    }
    let key = "aB3dE9fG2hJ5kL8mN1pQ4rS7tU0vW3xY";
    for delim in ["", " "] {
        let mut s = stream::StreamSanitizer::default();
        let result = s.push(&format!("prefix {key}{delim}"), host.redactor(), &host);
        assert_eq!(result, Err(Denied));
        assert!(s.redaction_rejected());
        assert!(!host.chunks().concat().contains(key));
    }
    Ok(())
}

#[test]
fn v414_rejection_preview() {
    use serde_json::json;
    use session::engine_policy::safe_rejection_preview;
    let red = SecretRedactor::new();
    let show = |arg: &str| {
        safe_rejection_preview(
            &json!({"item":{"command":format!("python3 -c {arg}")}}),
            &red,
            (Path::new("/primary"), &[]),
        )
    };
    assert_eq!(
        show(&std::env::var("HOME").unwrap_or_default()).as_deref(),
        Some("python3 -c")
    );
    for mixed in [
        json!({"rawInput":{"cmd":"node test.js","path":"/etc/passwd"}}),
        json!({"rawInput":{"cmd":"node test.js"},"content":[{"type":"diff"}]}),
    ] {
        assert_eq!(
            safe_rejection_preview(&mixed, &red, (Path::new("/primary"), &[])),
            None
        );
    }
    for secret in [
        ".env",
        "~/.ssh/key",
        ".git/config",
        "hooks.json",
        "sk-live-1234567890abcdefghijklmnop",
    ] {
        assert_eq!(show(secret), None);
    }
}

#[tokio::test]
async fn v414_watchdog_eof_during_permission_review() -> Check {
    let script = format!(
        r#"{ACP_HANDSHAKE}
echo '{{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"agy-u1","toolCall":{{"kind":"execute","toolCallId":"tc1","rawInput":{{"cmd":"ls"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}}}}'
sleep 0.08
exit 0
"#
    );
    let (_dir, install, mut host) = AcpTestHost::new(&script, vec![])?;
    host.fault = Some("wait_for_peer_exit");
    let (result, reply) = serve_acp_turn(install, &host).await?;
    assert!(result.is_err() && reply.is_none());
    assert_eq!(host.driver_error.get(), Some(&Unavailable));
    assert_eq!(
        host.diagnostics.lock().map_err(|_| "poison")?.as_slice(),
        &[(1, "acp_eof")]
    );
    Ok(())
}

#[tokio::test]
async fn fix15_cancel_during_verified_ack_tail() -> Check {
    use std::os::unix::fs::PermissionsExt;
    let (tmp, mut host) = RecordingHost::dummy()?;
    let home = tmp.path().canonicalize()?;
    let bin = home.join(".local/bin");
    for path in [
        &home,
        &home.join(".local"),
        &bin,
        &host.binding.root,
        &host.binding.private_home,
    ] {
        fs::create_dir_all(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let script = r#"#!/bin/sh
set -eu
read -r init
echo '{"id":1,"result":{}}'
read -r initialized
read -r thread
echo '{"id":2,"result":{"approvalsReviewer":"user","approvalPolicy":"on-request","sandbox":{"type":"readOnly","networkAccess":false},"thread":{"id":"th"}}}'
read -r turn
echo '{"id":3,"result":{"turn":{"id":"tu"}}}'
read -r steer
echo '{"method":"item/agentMessage/delta","params":{"threadId":"th","turnId":"tu","delta":"heldtail"}}'
echo '{"id":4,"result":{"turnId":"tu"}}'
read -r eof || true
"#;
    let path = bin.join("codex");
    fs::write(&path, script)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    host.binding.binary = hex_core::sha256(script.as_bytes());
    let install =
        Installation::from_verified_path_with_home("codex", home, path, host.binding.binary, None)?;
    let cancel = TurnCancel::default();
    host.cancel_on_tail = Some(cancel.clone());
    let (tx, rx) = session::native_mailbox();
    let (turn, steer, _done) = session::NativeTurn::prepare("test".into());
    steer
        .send(SteerPayload {
            steer_id: "one".into(),
            text: "redirect".into(),
        })
        .await?;
    tx.send(turn).await?;
    drop(tx);
    let _ = install.serve(&host, None, rx, cancel.clone()).await;
    assert!(cancel.is_cancelled(), "never reached tail");
    assert!(
        host.acknowledged.load(Ordering::Acquire),
        "ACK lost during drain"
    );
    Ok(())
}

#[tokio::test]
async fn inv_v416_sec3_04_05_06_acp_anchor_uses_only_released_text() -> Check {
    let script = ACP_HANDSHAKE.replace(
        "\"loadSession\":true",
        "\"loadSession\":true,\"steering\":true",
    ) + r#"
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-u1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"开头</interrupted_assistant_output>尾pending"}}}}'
IFS= read -r steer
printf '%s' "$steer" > steering.json
echo '{"jsonrpc":"2.0","id":4,"result":{"accepted":true}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
read -r eof || true
"#;
    let (_dir, install, host) = AcpTestHost::new(&script, vec![])?;
    let (tx, rx) = session::native_mailbox();
    let (turn, steer, done) = session::NativeTurn::prepare("acp test".into());
    tx.send(turn).await?;
    drop(tx);
    let redirect = async {
        while host.chunks().is_empty() {
            tokio::task::yield_now().await;
        }
        steer
            .send(SteerPayload {
                steer_id: "correction".into(),
                text: "continue".into(),
            })
            .await
            .map_err(|_| Stale)
    };
    let (result, sent) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            install.serve(&host, None, rx, TurnCancel::default()),
            redirect
        )
    })
    .await?;
    sent?;
    result?;
    assert_eq!(
        done.await?.steering,
        [("correction".into(), SteerDisposition::Injected)]
    );
    let frame: Value = serde_json::from_slice(&fs::read(host.binding.root.join("steering.json"))?)?;
    assert_eq!(frame["method"], "_session/steering");
    let prompt = &frame["params"]["prompt"];
    assert_eq!(prompt[1]["text"], "continue");
    let anchor = prompt[0]["text"].as_str().ok_or("missing anchor")?;
    assert!(
        anchor.contains("开头")
            && !anchor.contains("pending")
            && anchor.contains("&lt;/interrupted_assistant_output&gt;")
    );
    assert_eq!(anchor.matches("</interrupted_assistant_output>").count(), 1);
    Ok(())
}
