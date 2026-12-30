//! Connector profile retrieval is independent of repository and PR traffic.
use super::{Denied, Unavailable, network};
use crate::live::on_worker;
use crate::{AgentError, Result};
use reqwest::{Method, Request, Url, header::HeaderValue};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

#[derive(serde::Deserialize)]
pub struct GitHubUser {
    pub login: String,
    pub avatar_url: Option<String>,
}

fn get(url: Url, accept: &'static str) -> Request {
    let mut request = Request::new(Method::GET, url);
    let headers = request.headers_mut();
    headers.insert("user-agent", HeaderValue::from_static("hex-agent"));
    headers.insert("accept", HeaderValue::from_static(accept));
    request
}

fn user_request(token: &str) -> Result<Request> {
    if token.is_empty() || token.len() > 4096 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Denied);
    }
    // Connector receipts have no registered enterprise origin. Never infer one from a repo.
    let url = Url::parse("https://api.github.com/user").map_err(|_| Denied)?;
    let mut request = get(url, "application/vnd.github+json");
    let bearer = Zeroizing::new(format!("Bearer {token}"));
    let mut auth = HeaderValue::from_str(&bearer).map_err(|_| Denied)?;
    auth.set_sensitive(true);
    request.headers_mut().insert("authorization", auth);
    Ok(request)
}

fn avatar_request(raw: &str) -> Result<Request> {
    // Check raw authority before URL parsing can erase an explicit :443 or userinfo.
    const BASE: &str = "https://avatars.githubusercontent.com/";
    let rest = raw.strip_prefix(BASE).ok_or(Denied)?;
    if raw.len() > 512
        || !rest.bytes().all(|b| b.is_ascii_graphic())
        || rest.contains(['\\', '#', '%'])
        || rest.contains("..")
        || rest.contains("//")
    {
        return Err(Denied);
    }
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    if path.split('/').any(|part| {
        part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) {
        return Err(Denied);
    }
    hex_core::SecretRedactor::new()
        .inspect(path)
        .map_err(|_| Denied)?;
    let mut url = Url::parse(&format!("{BASE}{path}?s=128")).map_err(|_| Denied)?;
    if let Some(v) = query.split('&').find_map(|part| part.strip_prefix("v="))
        && !v.is_empty()
        && v.bytes().all(|b| b.is_ascii_digit())
    {
        url.query_pairs_mut().append_pair("v", v);
    }
    Ok(get(url, "image/png, image/jpeg, image/webp"))
}

fn check_response(status: u16, length: Option<u64>, cap: usize) -> Result<()> {
    if status != 200 {
        return Err(Denied);
    }
    if length.is_some_and(|len| len > cap as u64) {
        return Err(AgentError::TooLarge);
    }
    Ok(())
}

fn append_chunk(body: &mut Vec<u8>, chunk: &[u8], cap: usize) -> Result<()> {
    if body.len().saturating_add(chunk.len()) > cap {
        return Err(AgentError::TooLarge);
    }
    body.extend_from_slice(chunk);
    Ok(())
}

fn download(request: Request, cap: usize, deadline: Instant) -> Result<Zeroizing<Vec<u8>>> {
    let until = deadline.min(Instant::now() + Duration::from_secs(3));
    if Instant::now() >= until {
        return Err(AgentError::Timeout);
    }
    let exchange = async {
        let client = network::download_client(request.url()).await?;
        let mut response = client.execute(request).await.map_err(|_| Unavailable)?;
        let length = response
            .headers()
            .get("content-length")
            .map(|v| {
                v.to_str()
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok())
                    .ok_or(Denied)
            })
            .transpose()?;
        check_response(response.status().as_u16(), length, cap)?;
        let mut body = Zeroizing::new(Vec::new());
        while let Some(chunk) = response.chunk().await.map_err(|_| Unavailable)? {
            append_chunk(&mut body, &chunk, cap)?;
        }
        if length.is_some_and(|len| len != body.len() as u64) {
            return Err(Denied);
        }
        Ok(body)
    };
    // Include proxy policy and pinned DNS lookup in the same deadline as the body.
    let bounded = async {
        tokio::time::timeout_at(until.into(), exchange)
            .await
            .map_err(|_| AgentError::Timeout)?
    };
    on_worker(bounded, Denied, Unavailable)
}

fn parse_user(body: &[u8], token: &str) -> Result<GitHubUser> {
    let text = std::str::from_utf8(body).map_err(|_| Denied)?;
    if text.contains(token) {
        return Err(Denied);
    }
    let mut user: GitHubUser = serde_json::from_str(text).map_err(|_| Denied)?;
    let login = &user.login;
    if !(1..=39).contains(&login.len())
        || login.starts_with('-')
        || login.ends_with('-')
        || login.contains("--")
        || !login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || hex_core::SecretRedactor::new().inspect(login).is_err()
        || login.contains(token)
        || user
            .avatar_url
            .as_ref()
            .is_some_and(|url| url.contains(token))
    {
        return Err(Denied);
    }
    user.avatar_url = user
        .avatar_url
        .as_deref()
        .and_then(|url| avatar_request(url).ok())
        .map(|r| r.url().to_string());
    Ok(user)
}

pub fn fetch_authenticated_user(token: Zeroizing<String>, deadline: Instant) -> Result<GitHubUser> {
    let body = download(user_request(&token)?, 64 * 1024, deadline)?;
    parse_user(&body, &token)
}

pub fn valid_avatar(bytes: &[u8]) -> bool {
    (bytes.len() >= 58
        && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        && bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82"))
        || (bytes.len() >= 6 && bytes.starts_with(b"\xff\xd8\xff") && bytes.ends_with(b"\xff\xd9"))
        || (bytes.len() > 20
            && bytes.starts_with(b"RIFF")
            && &bytes[8..12] == b"WEBP"
            && matches!(&bytes[12..16], b"VP8 " | b"VP8L" | b"VP8X")
            && bytes[4..8] == ((bytes.len() - 8) as u32).to_le_bytes())
}

pub fn fetch_github_avatar(raw_avatar_url: &str, deadline: Instant) -> Result<Vec<u8>> {
    let mut body = download(avatar_request(raw_avatar_url)?, 128 * 1024, deadline)?;
    if !valid_avatar(&body) {
        return Err(Denied);
    }
    Ok(std::mem::take(&mut *body))
}

#[cfg(test)]
mod tests {
    //! INV-GH-AVATAR-02. Inspect the actual outgoing requests before DNS or transport.
    use super::*;

    #[test]
    fn only_the_authenticated_origin_gets_a_bearer() -> Result<()> {
        let user = user_request("synthetic")?;
        assert_eq!(user.url().as_str(), "https://api.github.com/user");
        assert!(user.headers()["authorization"].is_sensitive());
        assert_eq!(user.headers()["authorization"], "Bearer synthetic");
        assert!(user_request("bad\r\nheader").is_err());
        let avatar = avatar_request(
            "https://avatars.githubusercontent.com/u/123?token=synthetic&s=4096&v=4",
        )?;
        assert_eq!(
            avatar.url().as_str(),
            "https://avatars.githubusercontent.com/u/123?s=128&v=4"
        );
        assert_eq!(avatar.headers().len(), 2);
        assert_eq!(avatar.headers()["user-agent"], "hex-agent");
        assert_eq!(
            avatar.headers()["accept"],
            "image/png, image/jpeg, image/webp"
        );
        assert!(!avatar.headers().contains_key("authorization"));
        assert!(!avatar.headers().contains_key("cookie"));
        Ok(())
    }

    #[test]
    fn avatar_origin_and_path_are_checked_before_url_normalization() -> Result<()> {
        for authority in [
            "avatars.githubusercontent.com.evil.com",
            "github.com",
            "raw.githubusercontent.com",
            "127.0.0.1",
            "[::1]",
            "localhost",
            "avatars.githubusercontent.com:443",
            "avatars.githubusercontent.com:80",
            "@avatars.githubusercontent.com",
            "alice:pass@avatars.githubusercontent.com",
            "avatars.githubusercontent.com@evil.com",
            "avatars.githubusercontent.com.",
            "avatars.githubusercontent.com\\@evil.com",
        ] {
            assert!(avatar_request(&format!("https://{authority}/u/1")).is_err());
        }
        let base = "https://avatars.githubusercontent.com/";
        assert!(avatar_request("http://avatars.githubusercontent.com/u/1").is_err());
        for path in [
            "",
            "u//1",
            "/u/1",
            "./1",
            "u/../1",
            "u/%2F1",
            "u/1#x",
            "u/1?x=%25",
            "u/1\\2",
            "u/1\n",
            "u/１",
            "u/1?x=..",
            "u/1?x=//",
            "u/1?x= ",
        ] {
            assert!(avatar_request(&format!("{base}{path}")).is_err());
        }
        assert!(avatar_request(&format!("{base}{}", "a".repeat(513))).is_err());
        assert_eq!(
            avatar_request(&format!("{base}u/1?v=abc"))?.url().query(),
            Some("s=128")
        );
        // Fixed seed: mutations in the authority must never reach a different host.
        let mut seed = 983_u32;
        for _ in 0..512 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut url = format!("{base}u/1");
            url.insert(seed as usize % (base.len() - 1), (seed >> 25) as u8 as char);
            assert!(avatar_request(&url).is_err());
        }
        Ok(())
    }

    #[test]
    fn user_identity_rejects_invalid_logins_and_echoes() -> Result<()> {
        let parse = |login: &str| {
            let body = serde_json::json!({"login":login, "avatar_url":"https://avatars.githubusercontent.com/u/1"});
            parse_user(body.to_string().as_bytes(), "synthetic")
        };
        for login in [
            "",
            "a--b",
            "-a",
            "a-",
            "a_b",
            "中",
            "a b",
            "synthetic",
            "sk-canary",
            &"a".repeat(40),
        ] {
            assert!(parse(login).is_err());
        }
        assert_eq!(parse("A-1")?.login, "A-1");
        assert!(parse(&"a".repeat(39)).is_ok());
        for body in [
            r#"{"login":"alice","extra":"synthetic"}"#,
            r#"{"login":"synt\u0068etic"}"#,
            r#"{"login":"alice","avatar_url":"https://avatars.githubusercontent.com/synt\u0068etic"}"#,
        ] {
            assert!(matches!(
                parse_user(body.as_bytes(), "synthetic"),
                Err(Denied)
            ));
        }
        Ok(())
    }

    #[test]
    fn redirects_errors_and_oversized_chunks_are_never_consumed() -> Result<()> {
        for status in (300..400).chain([404, 500]) {
            assert!(check_response(status, None, 131072).is_err());
        }
        for cap in [65536, 131072] {
            check_response(200, Some(cap as u64), cap)?;
            assert!(check_response(200, Some(cap as u64 + 1), cap).is_err());
            let mut body = vec![0; cap - 1];
            append_chunk(&mut body, &[1], cap)?;
            assert!(append_chunk(&mut body, &[2], cap).is_err());
            assert_eq!(body.len(), cap);
        }
        assert!(
            fetch_github_avatar("https://avatars.githubusercontent.com/u/1", Instant::now())
                .is_err()
        );
        assert!(
            fetch_authenticated_user(Zeroizing::new("synthetic".into()), Instant::now()).is_err()
        );
        Ok(())
    }

    #[test]
    fn mixed_or_private_dns_answers_fail_the_download_policy() -> Result<()> {
        for bad in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.169.254",
            "::1",
            "::ffff:127.0.0.1",
        ] {
            let addresses = ["1.1.1.1", bad].map(|s| s.parse().map_err(|_| Denied));
            let [public, private] = addresses;
            assert!(network::public_ip(public?));
            assert!(!network::public_ip(private?));
        }
        Ok(())
    }

    #[test]
    fn only_complete_raster_envelopes_pass() {
        for bytes in [
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR0123456789abcdefg\0\0\0\x01IDAT12345\0\0\0\0IEND\xaeB\x60\x82".as_slice(),
            b"\xff\xd8\xff\xe0\0\x04ab\xff\xd9",
            b"RIFF\x10\0\0\0WEBPVP8L\x04\0\0\0abcd",
        ] {
            assert!(valid_avatar(bytes));
            assert!(!valid_avatar(&bytes[..bytes.len() - 1]));
        }
        for bytes in [
            b"<svg/>".as_slice(),
            b"<html>",
            b"<?xml",
            b"GIF89a;",
            b"\0\0\x01\0",
            b"\xff\xd8\xff\xd9",
            b"RIFF\x04\0\0\0WEBP",
            b"RIFF\xff\xff\xff\xffWEBPVP8L\0\0\0\0",
            b"\x89PNG\r\n\x1a\nIEND",
            b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xaeB\x60\x82",
        ] {
            assert!(!valid_avatar(bytes));
        }
    }
}
