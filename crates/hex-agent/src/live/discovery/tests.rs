use super::*;
use Api::*;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

type Check<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

async fn fixture(source: CatalogSource) -> Check<(CatalogBinding, TcpListener)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let api = if source == CatalogSource::Anthropic {
        AnthropicMessages
    } else {
        OpenAiChat
    };
    let urls = provider_url::preview(api, &format!("http://{}", listener.local_addr()?))?;
    let mut binding = CatalogBinding::loopback(api, &urls.inference, &urls.models)?;
    // Exercise the Google parser with no credential or production address override.
    binding.source = source;
    Ok((binding, listener))
}

async fn accept(listener: &TcpListener) -> Check<(TcpStream, String)> {
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept()).await??;
    let mut bytes = vec![];
    while !bytes.ends_with(b"\r\n\r\n") {
        bytes.push(socket.read_u8().await?);
        assert!(bytes.len() < 4096);
    }
    let request = String::from_utf8(bytes)?;
    assert!(request.starts_with("GET /v1/models"));
    assert!(!request.contains("authorization:") && !request.contains("api-key:"));
    Ok((socket, request))
}
async fn respond(listener: &TcpListener, status: u16, body: &str) -> Check<String> {
    let (mut socket, request) = accept(listener).await?;
    let headers = format!(
        "HTTP/1.1 {status} fixture\r\nLocation: /redirected\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    socket.write_all(headers.as_bytes()).await?;
    socket.write_all(body.as_bytes()).await?;
    Ok(request)
}

async fn fetch(
    source: CatalogSource,
    status: u16,
    pages: &[&str],
) -> Check<Result<Vec<CatalogModel>>> {
    let (binding, listener) = fixture(source).await?;
    let cancel = TurnCancel::default();
    let mut guard = SecretRedactor::new();
    guard.register_canary("private-marker");
    let server = async {
        for body in pages {
            respond(&listener, status, body).await?;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let (rows, served) = tokio::join!(binding.fetch_models(&cancel, &guard), server);
    served?;
    Ok(rows)
}

#[tokio::test]
async fn test_service_only_reports_list_observation() -> Check {
    let (binding, listener) = fixture(CatalogSource::OpenAi).await?;
    let cancel = TurnCancel::default();
    let guard = SecretRedactor::new();
    let (result, request) = tokio::join!(
        binding.test_service(Some("absent"), &cancel, &guard),
        respond(&listener, 200, r#"{"data":[{"id":"one"}]}"#)
    );
    assert!(request?.starts_with("GET /v1/models HTTP/1.1"));
    assert_eq!(
        result?,
        ServiceTest {
            model_count: 1,
            model_listed: Some(false)
        }
    );
    Ok(())
}

#[tokio::test]
async fn explicit_metadata_only_and_no_raw_fields() -> Check {
    let body = r#"{"data":[{"id":"z","junk":"private-marker"},{"id":"a","context_length":128000,"top_provider":{"max_completion_tokens":512},"supported_parameters":["reasoning_effort","other"]},{"id":"a"}]}"#;
    let rows = fetch(CatalogSource::OpenAi, 200, &[body]).await??;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, "a");
    assert_eq!(rows[0].context_window, Some(128000));
    assert_eq!(rows[0].max_output, Some(512));
    assert_eq!(
        rows[0].supported_parameters,
        Some(vec!["reasoning_effort".to_owned()])
    );
    assert_eq!(rows[1].context_window, None);
    assert_eq!(rows[1].supported_parameters, None);
    assert!(!format!("{rows:?}").contains("private-marker"));
    Ok(())
}

#[tokio::test]
async fn pagination_uses_fixed_query_names_and_sorted_unique_ids() -> Check {
    for (source, first, next, path) in [
        (
            CatalogSource::Google,
            r#"{"models":[{"name":"models/z"}],"nextPageToken":"one&two"}"#,
            r#"{"models":[{"name":"models/a","inputTokenLimit":1000,"outputTokenLimit":500},{"name":"models/z"}]}"#,
            "pageToken=one%26two",
        ),
        (
            CatalogSource::Anthropic,
            r#"{"data":[{"id":"z"}],"has_more":true,"last_id":"z"}"#,
            r#"{"data":[{"id":"a","max_input_tokens":1000,"max_tokens":500}],"has_more":false}"#,
            "after_id=z",
        ),
    ] {
        let (binding, listener) = fixture(source).await?;
        let guard = SecretRedactor::new();
        let cancel = TurnCancel::default();
        let server = async {
            let req = respond(&listener, 200, first).await?;
            assert_eq!(
                req.contains("anthropic-version: 2023-06-01"),
                source == CatalogSource::Anthropic
            );
            let req = respond(&listener, 200, next).await?;
            assert!(req.starts_with(&format!("GET /v1/models?{path} HTTP/1.1")));
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let (rows, served) = tokio::join!(binding.fetch_models(&cancel, &guard), server);
        served?;
        let rows = rows?;
        assert_eq!(
            rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a", "z"]
        );
        assert_eq!(rows[0].source, source);
        assert_eq!(
            (rows[0].context_window, rows[0].max_output),
            (Some(1000), Some(500))
        );
    }
    Ok(())
}

#[tokio::test]
async fn cursor_errors_are_closed_and_never_return_partial_models() -> Check {
    for (source, page) in [
        (
            CatalogSource::Anthropic,
            r#"{"data":[],"has_more":true,"last_id":"duplicate"}"#,
        ),
        (
            CatalogSource::Google,
            r#"{"models":[],"nextPageToken":"duplicate"}"#,
        ),
    ] {
        assert_eq!(fetch(source, 200, &[page, page]).await?, Err(InvalidCursor));
    }
    for page in [
        r#"{"data":[],"has_more":true}"#,
        r#"{"data":[],"has_more":true,"last_id":"private-marker"}"#,
        r#"{"data":[],"has_more":1}"#,
    ] {
        assert_eq!(
            fetch(CatalogSource::Anthropic, 200, &[page]).await?,
            Err(InvalidCursor)
        );
    }
    assert_eq!(
        fetch(
            CatalogSource::Google,
            200,
            &[
                r#"{"models":[],"nextPageToken":"token"}"#,
                r#"{"models":[{"name":"models/token"}]}"#
            ]
        )
        .await?,
        Err(UnsafeMetadata)
    );
    for token in [
        json!(""),
        json!(42),
        json!("a".repeat(CURSOR + 1)),
        json!("bad\n"),
    ] {
        let body = json!({"models":[],"nextPageToken":token}).to_string();
        assert_eq!(
            fetch(CatalogSource::Google, 200, &[&body]).await?,
            Err(InvalidCursor)
        );
    }
    Ok(())
}

#[tokio::test]
async fn bounded_pages_records_and_total_bytes() -> Check {
    let pages = (0..PAGES)
        .map(|n| json!({"data":[],"has_more":true,"last_id":format!("id{n}")}).to_string())
        .collect::<Vec<_>>();
    let slices = pages.iter().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(
        fetch(CatalogSource::Anthropic, 200, &slices).await?,
        Err(Limit)
    );
    let body = json!({"data":vec![json!({"id":"one"});MODELS+1]}).to_string();
    assert_eq!(
        fetch(CatalogSource::OpenAi, 200, &[&body]).await?,
        Err(Limit)
    );
    let (binding, listener) = fixture(CatalogSource::Anthropic).await?;
    let server = async {
        respond(
            &listener,
            200,
            r#"{"data":[],"has_more":true,"last_id":"a"}"#,
        )
        .await?;
        let (mut socket, _) = accept(&listener).await?;
        socket
            .write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {BYTES}\r\n\r\n").as_bytes())
            .await?;
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let guard = SecretRedactor::new();
    let cancel = TurnCancel::default();
    let (rows, served) = tokio::join!(binding.fetch_models(&cancel, &guard), server);
    served?;
    assert_eq!(rows, Err(Limit));
    Ok(())
}

#[tokio::test]
async fn status_body_and_metadata_fail_closed() -> Check {
    for (status, error) in [
        (401, Unauthorized),
        (403, Forbidden),
        (404, NotFound),
        (405, ListingUnavailable),
        (307, Http(307)),
        (429, Http(429)),
        (200, Malformed),
    ] {
        let result = fetch(CatalogSource::OpenAi, status, &["private-marker"]).await?;
        assert_eq!(result, Err(error));
        assert!(!format!("{result:?}").contains("private-marker"));
    }
    assert_eq!(
        fetch(
            CatalogSource::OpenAi,
            200,
            &[r#"{"error":{"code":"permission_denied"}}"#]
        )
        .await?,
        Err(ListingUnavailable)
    );
    for item in [
        json!({"id":"private-marker"}),
        json!({"id":"sk-proj-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}),
        json!({"id":"bad\nvalue"}),
        json!({"id":"ok","supported_parameters":["private-marker"]}),
    ] {
        let body = json!({"data":[item]}).to_string();
        assert_eq!(
            fetch(CatalogSource::OpenAi, 200, &[&body]).await?,
            Err(UnsafeMetadata)
        );
    }
    Ok(())
}

#[tokio::test]
async fn cancellation_before_headers_in_stream_and_during_pagination() -> Check {
    for phase in 0..3 {
        let (binding, listener) = fixture(CatalogSource::Anthropic).await?;
        let cancel = TurnCancel::default();
        let guard = SecretRedactor::new();
        let server = async {
            if phase == 2 {
                respond(
                    &listener,
                    200,
                    r#"{"data":[],"last_id":"z","has_more":true}"#,
                )
                .await?;
            }
            let (mut socket, _) = accept(&listener).await?;
            if phase == 1 {
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n{")
                    .await?;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            cancel.cancel();
            Ok::<_, Box<dyn std::error::Error>>(socket)
        };
        let (rows, served) = tokio::join!(binding.fetch_models(&cancel, &guard), server);
        drop(served?);
        assert_eq!(rows, Err(Cancelled));
    }
    Ok(())
}

#[tokio::test]
async fn deadline_covers_a_silent_peer() -> Check {
    let (binding, _listener) = fixture(CatalogSource::OpenAi).await?;
    let cancel = TurnCancel::default();
    assert_eq!(
        binding
            .bounded(&cancel, &SecretRedactor::new(), Duration::from_millis(40))
            .await,
        Err(Timeout)
    );
    Ok(())
}

#[tokio::test]
async fn approved_pair_and_authentication_are_inseparable() -> Check {
    let key = "opaque-fixture-key";
    let google = "https://generativelanguage.googleapis.com/v1beta/models";
    let proxy = "https://proxy.example.org/v1beta/openai/chat/completions";
    let bind = |endpoint, models| CatalogBinding::https(OpenAiChat, endpoint, models, key.into());
    assert!(bind(proxy, google).is_err());
    assert!(
        bind(
            provider_url::GOOGLE_CHAT,
            "https://other.example.org/models"
        )
        .is_err()
    );
    assert!(
        bind(
            "https://localhost/v1/chat/completions",
            "https://localhost/v1/models"
        )
        .is_err()
    );
    assert!(CatalogBinding::loopback(OpenAiChat, proxy, google).is_err());
    let endpoint = "http://localhost:8000/v3/chat/completions";
    assert!(
        CatalogBinding::loopback(OpenAiChat, endpoint, "http://localhost:8000/v1/models").is_err()
    );
    let local = CatalogBinding::loopback(OpenAiChat, endpoint, "http://localhost:8000/v3/models")?;
    assert_eq!(local.url.as_str(), "http://127.0.0.1:8000/v3/models");
    assert!(local.key.is_none());
    let client = http_client(&local.url).await?;
    for (binding, name) in [
        (bind(provider_url::GOOGLE_CHAT, google)?, "x-goog-api-key"),
        (
            bind(proxy, "https://proxy.example.org/v1beta/openai/models")?,
            "authorization",
        ),
        (
            CatalogBinding::https(
                AnthropicMessages,
                "https://example.org/v1/messages",
                "https://example.org/v1/models",
                key.into(),
            )?,
            "x-api-key",
        ),
    ] {
        assert_eq!(
            binding.model(
                &json!({"id":key,"name":format!("models/{key}")}),
                &SecretRedactor::new()
            ),
            Err(UnsafeMetadata)
        );
        let req = binding.request(&client, None)?.build()?;
        assert!(req.headers()[name].is_sensitive());
        assert_eq!(
            req.headers().contains_key("x-goog-api-key"),
            name == "x-goog-api-key"
        );
        assert!(!req.url().as_str().contains(key));
    }
    Ok(())
}
