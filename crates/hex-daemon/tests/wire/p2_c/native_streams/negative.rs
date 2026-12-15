//! Fail-closed negative regressions for ClaudeStreamV1 and GeminiStreamV1 native wiring.
use super::*;

#[derive(serde::Serialize, serde::Deserialize)]
struct NegativeSpec {
    agent: Agent,
    case: String,
}

fn image_token(peer: &mut Peer, id: &SessionId) -> Test<AttachmentToken> {
    let encoded = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEUlEQVR4nGP4z8AAQTD6PwMAPtUF+6guL00AAAAASUVORK5CYII=";
    let bytes = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 3, 0, 0, 0, 2, 8, 2,
        0, 0, 0, 18, 22, 241, 77, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 65,
        48, 250, 63, 3, 0, 62, 213, 5, 251, 168, 46, 47, 77, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
        96, 130,
    ];
    stage(peer, id, "image", "image/png", &bytes, encoded)
}

#[test]
fn stream_negative_entry() -> Test {
    let Ok(home_raw) = std::env::var("HEX_STREAM_WIRE_NEG") else {
        return Ok(());
    };
    let home = PathBuf::from(home_raw).canonicalize()?;
    let spec: NegativeSpec = serde_json::from_reader(std::io::stdin())?;
    let id = uuid::Uuid::now_v7();
    let gate = AuthGate::new([13; 32]);
    let challenge = gate.challenge()?;
    let app_proof = AppKey::new([13; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &app_proof)?;
    let permit = gate.issue(&session, id, Op::Run, Duration::from_secs(10))?;
    let product = match spec.agent {
        Agent::Claude => Product::Claude,
        Agent::Gemini => Product::Gemini,
        _ => return Err("unexpected agent".into()),
    };
    let root = home.join(".hexagon/v2/run");
    let dummy_pin: hex_daemon::platform::Pin = serde_json::from_value(json!({
        "fingerprint": vec![1u8; 32],
        "agent": spec.agent,
        "profile": id.to_string(),
        "adapter": 1u32,
    }))?;
    if spec.case == "missing" {
        let target = Target {
            product,
            version: "2.1.248",
            binary: hex_core::sha256(b"missing"),
            model: "native-model",
        };
        let evidence = Evidence {
            target,
            levels: &[],
        };
        let profile = NativeProfile {
            id,
            agent: spec.agent,
            pin: dummy_pin,
            approved_version: "2.1.248".into(),
            probe: Arc::new(|| Err(hex_daemon::Error::Denied)),
        };
        assert!(matches!(
            serve_native_host(
                &root,
                [42; 32],
                &gate,
                &session,
                permit,
                (profile, Some(&evidence)),
                HostServices::default()
            ),
            Err(hex_daemon::Error::Rpc(ErrorCode::BackendUnavailable))
        ));
        return Ok(());
    }
    let inspected = hex_daemon::platform::inspect(
        spec.agent,
        &home,
        std::ffi::OsStr::new(""),
        id.try_into()?,
        1,
        None,
    )?
    .selected()?;
    let pin = inspected.pin();
    let real_hash = hex_core::sha256(&fs::read(inspected.path())?);
    let profile_version = if spec.case == "symlink-version-drift" {
        "2.1.249"
    } else {
        "2.1.248"
    };
    let profile = NativeProfile {
        id,
        agent: spec.agent,
        pin,
        approved_version: profile_version.into(),
        probe: Arc::new(|| Err(hex_daemon::Error::Denied)),
    };
    let result = match spec.case.as_str() {
        "missing-proof" => serve_native_host(
            &root,
            [42; 32],
            &gate,
            &session,
            permit,
            (profile, None),
            HostServices::default(),
        ),
        "tampered-sha" => {
            let evidence = Evidence {
                target: Target {
                    product,
                    version: "2.1.248",
                    binary: hex_core::sha256(b"tampered"),
                    model: "native-model",
                },
                levels: &[],
            };
            serve_native_host(
                &root,
                [42; 32],
                &gate,
                &session,
                permit,
                (profile, Some(&evidence)),
                HostServices::default(),
            )
        }
        "version-drift" => {
            let evidence = Evidence {
                target: Target {
                    product,
                    version: "2.1.249",
                    binary: real_hash,
                    model: "native-model",
                },
                levels: &[],
            };
            serve_native_host(
                &root,
                [42; 32],
                &gate,
                &session,
                permit,
                (profile, Some(&evidence)),
                HostServices::default(),
            )
        }
        "symlink-version-drift" => {
            let evidence = Evidence {
                target: Target {
                    product: Product::Claude,
                    version: "2.1.249",
                    binary: real_hash,
                    model: "native-model",
                },
                levels: &[],
            };
            serve_native_host(
                &root,
                [42; 32],
                &gate,
                &session,
                permit,
                (profile, Some(&evidence)),
                HostServices::default(),
            )
        }
        "cross-product-peer" | "cross-product-codex" => {
            let wrong = if spec.case == "cross-product-codex" {
                Product::Codex
            } else if spec.agent == Agent::Claude {
                Product::Gemini
            } else {
                Product::Claude
            };
            let evidence = Evidence {
                target: Target {
                    product: wrong,
                    version: "2.1.248",
                    binary: real_hash,
                    model: "native-model",
                },
                levels: &[],
            };
            serve_native_host(
                &root,
                [42; 32],
                &gate,
                &session,
                permit,
                (profile, Some(&evidence)),
                HostServices::default(),
            )
        }
        other => return Err(format!("unknown case {other}").into()),
    };
    assert!(matches!(result, Err(hex_daemon::Error::Denied)));
    assert!(!home.join("started").exists());
    Ok(())
}

fn run_negative_case(home: &Path, decoy: Option<&Path>, agent: Agent, case: &str) -> Test {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args([
        "--exact",
        "p2_c::native_streams::negative::stream_negative_entry",
    ])
    .env_clear()
    .env("HOME", home)
    .env("HEX_STREAM_WIRE_NEG", home)
    .env("TMPDIR", std::env::temp_dir())
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    if let Some(decoy) = decoy {
        cmd.env("PATH", decoy);
    }
    let mut child = cmd.spawn()?;
    child
        .stdin
        .take()
        .ok_or("stdin")?
        .write_all(&serde_json::to_vec(&NegativeSpec {
            agent,
            case: case.into(),
        })?)?;
    let out = child.wait_with_output()?;
    assert!(
        out.status.success(),
        "negative case {case} failed for {}: {}\n{}",
        agent.binary(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!home.join("started").exists());
    Ok(())
}

#[test]
fn claude_and_gemini_reject_missing_binary_tampering_version_and_product_drift() -> Test {
    let fixture = fixture_binary()?;
    for agent in [Agent::Claude, Agent::Gemini] {
        for case in [
            "missing",
            "missing-proof",
            "tampered-sha",
            "version-drift",
            "cross-product-peer",
            "cross-product-codex",
        ] {
            let home = tempfile::tempdir()?;
            let decoy = home.path().join("decoy-bin");
            fs::create_dir_all(&decoy)?;
            fs::copy(fixture, decoy.join(agent.binary()))?;
            if case != "missing" {
                let bin = home.path().join(".local/bin");
                fs::create_dir_all(&bin)?;
                let dst = bin.join(agent.binary());
                fs::copy(fixture, &dst)?;
                fs::set_permissions(&dst, fs::Permissions::from_mode(0o700))?;
            }
            run_negative_case(home.path(), Some(&decoy), agent, case)?;
        }
    }

    // Claude versioned symlink drift: symlink points to 2.1.248 while proof claims 2.1.249.
    {
        let home = tempfile::tempdir()?;
        let versions = home.path().join(".local/share/claude/versions");
        fs::create_dir_all(&versions)?;
        fs::create_dir_all(home.path().join(".local/bin"))?;
        let target = versions.join("2.1.248");
        fs::copy(fixture, &target)?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o700))?;
        std::os::unix::fs::symlink(&target, home.path().join(".local/bin/claude"))?;
        run_negative_case(home.path(), None, Agent::Claude, "symlink-version-drift")?;
    }

    // Post-startup tampering before spawn: replacing the executable fails closed with zero spawn.
    for (agent, version, model) in [
        (Agent::Claude, "2.1.248", "claude-sonnet"),
        (Agent::Gemini, "0.38.0", "gemini-2.5-pro"),
    ] {
        let home = tempfile::tempdir()?;
        let (daemon, route) =
            spawn_stream_daemon(home.path(), agent, version, model, false, false)?;
        let mut client = daemon.client()?;
        let id = live::configure(&mut client, &[route])?;
        let installed = home.path().join(".local/bin").join(agent.binary());
        fs::remove_file(&installed)?;
        fs::write(
            &installed,
            b"#!/bin/sh\necho tampered > \"$HOME/started\"\n",
        )?;
        fs::set_permissions(&installed, fs::Permissions::from_mode(0o700))?;
        let mut sub = daemon.client()?;
        sub.sub("tamper", timeline(&id), None)?;
        client.chat(&id, "Should never spawn")?;
        let events = sub.turn("tamper", 1)?;
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnFailed { .. })
        ));
        assert!(!home.path().join("started").exists());
        daemon.stop()?;
    }
    Ok(())
}

#[test]
fn claude_and_gemini_reject_staged_images_fail_closed() -> Test {
    for (agent, version, model) in [
        (Agent::Claude, "2.1.248", "claude-sonnet"),
        (Agent::Gemini, "0.38.0", "gemini-2.5-pro"),
    ] {
        let home = tempfile::tempdir()?;
        // Inject with_codex_vision for this backend ID/pin to verify Claude/Gemini
        // STILL reject images fail-closed with zero spawn and zero staged files.
        let (daemon, route) = spawn_stream_daemon(home.path(), agent, version, model, true, false)?;
        let mut client = daemon.client()?;
        let id = live::configure(&mut client, &[route])?;
        let token = image_token(&mut client, &id)?;
        assert_eq!(
            client.call(attached(&id, token))?,
            Err(ErrorCode::Unsupported)
        );
        assert!(client.load(&id)?.entries.is_empty());
        assert!(!home.path().join("started").exists());
        assert!(home.path().join("tmp").read_dir()?.next().is_none());
        daemon.stop()?;
    }
    Ok(())
}
