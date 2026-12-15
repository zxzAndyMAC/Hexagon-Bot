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
    let cmd = plain.command(&home, &home, false)?;
    assert!(cmd.get_args().eq(original.into_iter().chain(["-"])));
    let selected = plain.with_selection(target(), Some(High), Some(&proof))?;
    let cmd = selected.command(&home, &home, false)?;
    assert!(cmd.get_args().eq(original.into_iter().chain([
        "--model",
        "demo-1",
        "--config",
        "model_reasoning_effort=\"high\"",
        "-"
    ])));
    assert!(selected.command(&home, &home, true).is_err());
    let model_only =
        Installation::pin_in(Engine::Codex, &home)?.with_selection(target(), None, Some(&proof))?;
    let cmd = model_only.command(&home, &home, false)?;
    assert!(
        cmd.get_args()
            .eq(original.into_iter().chain(["--model", "demo-1", "-"]))
    );
    fs::rename(&selected.path, home.join("previous"))?;
    fs::write(&selected.path, b"fixture")?;
    assert!(selected.command(&home, &home, false).is_err());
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
    assert!(agy.command(&home, &home, true)?.get_args().eq([
        "acp",
        "--sandbox",
        "--disable-telemetry",
        "--log-file",
        "/dev/null"
    ]));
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
    let command = codex.command(&base, &base, false)?;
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
