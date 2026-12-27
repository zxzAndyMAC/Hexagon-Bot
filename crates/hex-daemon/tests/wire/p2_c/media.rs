use super::*;
fn image_token(p: &mut Peer, id: &SessionId) -> Test<AttachmentToken> {
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEUlEQVR4nGP4z8AAQTD6PwMAPtUF+6guL00AAAAASUVORK5CYII=";
    let bytes = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 3, 0, 0, 0, 2, 8, 2,
        0, 0, 0, 18, 22, 241, 77, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 65,
        48, 250, 63, 3, 0, 62, 213, 5, 251, 168, 46, 47, 77, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
        96, 130,
    ];
    stage(p, id, "image", "image/png", &bytes, image)
}
#[test]
fn unverified_vision_fails_before_sending_bytes() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let list = vec![live::direct(&listener)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    let id = live::configure(&mut p, &list)?;
    let token = image_token(&mut p, &id)?;
    assert_eq!(p.call(attached(&id, token))?, Err(ErrorCode::Unsupported));
    assert!(p.load(&id)?.entries.is_empty());
    assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    d.stop()
}

#[test]
fn expired_host_vision_cannot_send_an_image_even_to_a_free_endpoint() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let v = w3_services::enroll(&mut p, &server)?;
    let R::BackendList { backends } = p.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("backends".into());
    };
    let b = backends
        .iter()
        .find(|b| b.display_name == "Lab")
        .ok_or("route")?;
    let id = live::configure(&mut p, &[json!({"id":b.backend_id,"model":"lab-chat"})])?;
    d.stop()?;
    let services = hex_daemon::transport::HostServices::default().with_service_vision(
        &v,
        "lab-chat",
        None,
        Some(1),
    )?;
    let mut host = wave::Host::start(&h.path().join(".hexagon/v2/run"), services)?;
    let mut p = host.client()?;
    let token = image_token(&mut p, &id)?;
    assert_eq!(p.call(attached(&id, token))?, Err(ErrorCode::Unsupported));
    assert!(p.load(&id)?.entries.is_empty());
    assert!(matches!(server.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    host.stop()
}

#[test]
fn codex_rechecks_vision_and_reaps_private_images_on_cancel() -> Test {
    use hex_daemon::platform::Agent;
    use std::{fs, os::unix::fs::PermissionsExt};
    for expired in [true, false] {
        let h = tempfile::tempdir()?;
        for flag in ["with-selection", "observe-native", "hold-image"] {
            fs::write(h.path().join(flag), [])?;
        }
        if expired {
            fs::write(h.path().join("expired-vision"), [])?;
        }
        let (d, route) = live::native(h.path(), Agent::Codex)?;
        let mut c = d.client()?;
        let id = live::configure(&mut c, &[route])?;
        let token = image_token(&mut c, &id)?;
        let marker = h.path().join("image-ready");
        if expired {
            assert_eq!(c.call(attached(&id, token))?, Err(ErrorCode::Unsupported));
            assert!(!h.path().join("observed-cwd").exists());
            d.stop()?;
            continue;
        }
        let mut stream = d.client()?;
        stream.sub("cancel-image", timeline(&id), None)?;
        c.cmd(attached(&id, token))?;
        let StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnStarted { turn_id, .. },
        } = stream.event("cancel-image", 1)?
        else {
            return Err("turn".into());
        };
        let start = Instant::now();
        while !marker.is_file() {
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "native fixture did not see a PNG"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let image = PathBuf::from(fs::read_to_string(marker)?);
        let dir = image.parent().ok_or("staging")?;
        assert_eq!(fs::metadata(dir)?.permissions().mode() & 0o777, 0o500);
        assert_eq!(fs::metadata(&image)?.permissions().mode() & 0o777, 0o400);
        assert_eq!(
            image.file_stem().and_then(|s| s.to_str()).ok_or("name")?,
            hex_core::sha256(&fs::read(&image)?).to_hex()
        );
        c.cmd(C::CancelTurn {
            session_id: id.clone(),
            turn_id,
        })?;
        assert!(matches!(
            stream.turn("cancel-image", 2)?.last(),
            Some(StreamDeltaEvent::TurnCancelled { .. })
        ));
        let cancelled = Instant::now();
        while dir.exists() {
            assert!(
                cancelled.elapsed() < Duration::from_secs(2),
                "private image retained"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        d.stop()?;
    }
    Ok(())
}
