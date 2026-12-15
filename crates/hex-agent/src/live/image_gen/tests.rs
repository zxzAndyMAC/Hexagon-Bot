use super::*;
use crate::live::tests::requests::{Test, capture};

const END: &str = "/custom/v4/images/generations";
fn exchange(status: u16, body: &str) -> Test<Result<Vec<u8>>> {
    let (result, headers, request) = capture(status, body, |root| {
        ImageGenBinding::local_no_key(&format!("{root}{END}"))?.generate_blocking(
            "image-1",
            "blue dot",
            &TurnCancel::default(),
            &SecretRedactor::new(),
        )
    })?;
    assert!(headers.starts_with(&format!("POST {END} HTTP")));
    assert!(!headers.contains("authorization") && !headers.contains("api-key"));
    assert_eq!(
        request,
        serde_json::json!({"model":"image-1","prompt":"blue dot","n":1})
    );
    Ok(result)
}

#[test]
fn generation_is_single_shot_and_prefers_inline_data() -> Test {
    let data = r#"{"data":[{"b64_json":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgYPgPAAEDAQAIicLsAAAAAElFTkSuQmCC","url":"http://localhost/"}]}"#;
    assert_eq!(
        hex_core::sha256(&exchange(200, data)??).to_hex(),
        "fce481932ea5d07a91c7991c09fdadb4bf78f9b4cc8f927188384231f9d12679"
    );
    for status in [401, 403, 302, 307, 500] {
        assert_eq!(
            exchange(status, data)?,
            Err(if matches!(status, 401 | 403) {
                Denied
            } else {
                Unavailable
            })
        );
    }
    for body in [
        r#"{"data":[]}"#,
        r#"{"data":[{"url":"https://unknown.invalid/a"}]}"#,
        r#"{"data":[{"b64_json":"AAAA"},{"b64_json":"AAAA"}]}"#,
        r#"{"error":"private","data":[{"b64_json":"AAAA"}]}"#,
    ] {
        assert!(exchange(200, body)?.is_err());
    }
    Ok(())
}

#[test]
fn both_size_caps_and_canonical_base64() -> Test {
    let token = TurnCancel::default();
    for bad in ["", "=AAA", "a===", "Zg=", "Zg==\n", "AB==", "AAB=", "AA-_"] {
        assert_eq!(decode(bad, &token), Err(InvalidFrame));
    }
    assert_eq!(decode("Zg==", &token)?, b"f");
    assert_eq!(decode("Zm9v", &token)?, b"foo");
    assert_eq!(
        decode(&"A".repeat(RAW.div_ceil(3) * 4), &token),
        Err(TooLarge)
    );
    assert_eq!(exchange(200, &" ".repeat(JSON + 1))?, Err(TooLarge));
    Ok(())
}

#[test]
fn only_approved_generation_and_public_same_origin_downloads() -> Test {
    let remote = "https://images.example.org/v1/images/generations";
    let binding = ImageGenBinding::https(remote, "fixture-only-key".into())?;
    for bad in [
        "https://images.example.org/chat/completions",
        "http://example.org/images/generations",
        "https://127.0.0.1/images/generations",
        "https://user@example.org/images/generations",
        "https://example.org/images/generations?redirect=1",
        "https://example.org/../images/generations",
    ] {
        assert!(ImageGenBinding::https(bad, "synthetic".into()).is_err());
    }
    for bad in [
        "http://images.example.org/a",
        "https://user@images.example.org/a",
        "https://images.example.org@evil.example/a",
        "https://127.0.0.1/a",
        "https://[::1]/a",
        "https://10.0.1.2/a",
        "https://169.254.169.254/a",
        "https://other.example.org/a",
        "https://images.example.org:8080/a",
        "https://images.example.org/a#fragment",
    ] {
        assert!(download_url(&binding.url, bad).is_err());
    }
    let signed = "https://images.example.org/a?sig=a%2Bb&expires=42";
    let target = download_url(&binding.url, signed)?;
    let req = download(&reqwest::Client::builder().no_proxy().build()?, target).build()?;
    assert_eq!(req.url().as_str(), signed);
    assert_eq!(req.method(), reqwest::Method::GET);
    for name in [
        "authorization",
        "cookie",
        "referer",
        "x-api-key",
        "proxy-authorization",
    ] {
        assert!(!req.headers().contains_key(name))
    }
    Ok(())
}

#[test]
fn guard_and_cancel_before_submission() -> Test {
    let mut guard = SecretRedactor::new();
    guard.register_canary("marker");
    let bound = || ImageGenBinding::local_no_key("http://127.0.0.1:1/images/generations");
    assert_eq!(
        bound()?.generate_blocking("x", "marker", &TurnCancel::default(), &guard),
        Err(Denied)
    );
    let token = TurnCancel::default();
    token.cancel();
    assert_eq!(
        bound()?.generate_blocking("x", "test", &token, &guard),
        Err(Stale)
    );
    Ok(())
}

#[tokio::test]
async fn isolated_get_is_header_free_bounded_and_never_redirects() -> Test {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    for (status, size, expected) in [
        (200, 3, Ok(b"abc".to_vec())),
        (200, RAW + 1, Err(TooLarge)),
        (302, 3, Err(Unavailable)),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let root = Url::parse(&format!("http://{}/image", listener.local_addr()?))?;
        let client = http_client(&root).await?;
        let fixture = async {
            let (mut peer, _) = listener.accept().await?;
            let mut data = Vec::new();
            while !data.ends_with(b"\r\n\r\n") {
                data.push(peer.read_u8().await?);
                assert!(data.len() < 4096);
            }
            let head = String::from_utf8_lossy(&data);
            assert!(head.starts_with("GET /image HTTP"));
            for name in ["authorization", "cookie", "referer", "api-key"] {
                assert!(!head.contains(name))
            }
            peer.write_all(format!("HTTP/1.1 {status} test\r\nLocation: /other\r\nContent-Length: {size}\r\n\r\nabc").as_bytes()).await
        };
        let cancel = TurnCancel::default();
        let (result, served) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(read(download(&client, root), RAW, &cancel), fixture)
        })
        .await?;
        served?;
        assert_eq!(result, expected)
    }
    Ok(())
}
