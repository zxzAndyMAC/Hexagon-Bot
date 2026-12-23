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
            .eq([
                "acp",
                "--sandbox",
                "--disable-telemetry",
                "--log-file",
                "/dev/null"
            ])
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
    deltas: std::sync::Mutex<Vec<String>>,
    gate_file: Option<PathBuf>,
    gate_after: usize,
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
                deltas: std::sync::Mutex::new(Vec::new()),
                gate_file: None,
                gate_after: 0,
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

    fn on_delta(&self, delta: &str) -> Result<()> {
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
echo '{{"id":2,"result":{{"thread":{{"id":"th-d65"}}}}}}'
read -r _turn
echo '{{"id":3,"result":{{"turn":{{"id":"tu-d65"}}}}}}'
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
        deltas: std::sync::Mutex::new(Vec::new()),
        gate_file: Some(gate.clone()),
        gate_after: 3,
    };
    let (tx, rx) = session::native_mailbox();
    let (turn, _steer, done) = session::NativeTurn::prepare("stream test".into());
    tx.send(turn).await?;
    drop(tx);
    let cancel = TurnCancel::default();
    install.serve(&host, None, rx, cancel).await?;
    let reply = done.await?;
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
    for part in [
        "prefix ",
        "sk-proj-",
        "1234567890abcdefghijklmnop",
        " suffix",
    ] {
        sanitizer.push(part, host.redactor(), &host)?;
    }
    let full = sanitizer.finish(host.redactor(), &host)?;
    let chunks = host.chunks();
    assert_eq!(chunks.concat(), full);
    assert!(full.contains("[REDACTED]"));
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
    assert!(full.contains("const token = 'abc12345';"));
    assert!(full.contains("session: 'local-demo'"));
    assert_eq!(host.chunks().concat(), full);
    Ok(())
}
