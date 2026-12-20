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
