//! One policy for inference, discovery and verification. No route is user-selectable here.
use super::*;
use reqwest::{Client, Url};

fn builder() -> reqwest::ClientBuilder {
    Client::builder()
        .dns_resolver(Arc::new(provider_loopback::RemoteDns))
        .resolve("localhost", (std::net::Ipv4Addr::LOCALHOST, 0).into())
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(0)
}
fn env_proxy() -> bool {
    ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|s| !s.is_empty()))
}

pub(super) async fn http_client(url: &Url) -> Result<Client> {
    configured(url).await?.build().map_err(|_| Unavailable)
}
pub(super) async fn configured(url: &Url) -> Result<reqwest::ClientBuilder> {
    let mut builder = builder();
    if provider_loopback::is_loopback(url.as_str()) {
        builder = builder.no_proxy();
    } else if url.scheme() != "https" {
        return Err(Denied);
    } else {
        // reqwest 0.13.5 always consults hyper-util's environment matcher.
        // Without client-proxy-system it cannot consult SystemConfiguration.
        #[cfg(target_os = "macos")]
        if !env_proxy()
            && let Some(proxy) = system_proxy(url).await?
        {
            builder = builder.proxy(proxy);
        }
    }
    Ok(builder)
}

#[cfg(target_os = "macos")]
mod scutil;
#[cfg(target_os = "macos")]
use scutil::system_proxy;

#[cfg(any(target_os = "macos", test))]
fn mac_https(output: &str, target: &Url) -> Result<Option<reqwest::Proxy>> {
    let mut host = None;
    let mut port = None;
    let mut enabled = false;
    let mut exceptions = false;
    let mut bypass = vec![];
    let mut unsupported = false;
    for line in output.lines().map(str::trim) {
        if line == "}" {
            exceptions = false;
        }
        let Some((name, value)) = line.split_once(" : ") else {
            continue;
        };
        match name {
            "HTTPSEnable" => enabled = value == "1",
            "HTTPSProxy" => host = Some(value),
            "HTTPSPort" => port = value.parse::<u16>().ok().filter(|n| *n != 0),
            "ExceptionsList" => exceptions = true,
            "ExcludeSimpleHostnames"
                if value == "1" && target.domain().is_some_and(|d| !d.contains('.')) =>
            {
                return Ok(None);
            }
            "ProxyAutoConfigEnable" | "ProxyAutoDiscoveryEnable" | "SOCKSEnable"
                if value == "1" =>
            {
                unsupported = true
            }
            _ if exceptions && name.parse::<usize>().is_ok() => {
                bypass.push(value.strip_prefix("*.").unwrap_or(value))
            }
            _ => {}
        }
    }
    if !enabled {
        return if unsupported {
            Err(Unavailable)
        } else {
            Ok(None)
        };
    }
    let host = host.ok_or(Unavailable)?;
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
    {
        return Err(Unavailable);
    }
    let authority = match host.parse::<std::net::Ipv6Addr>() {
        Ok(ip) => format!("[{ip}]"),
        Err(_) => host.to_owned(),
    };
    let proxy = reqwest::Proxy::https(format!("http://{authority}:{}", port.ok_or(Unavailable)?))
        .map_err(|_| Unavailable)?;
    let env = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    bypass.push(&env);
    Ok(Some(proxy.no_proxy(reqwest::NoProxy::from_string(
        &bypass.join(","),
    ))))
}

// A CONNECT proxy resolves the destination itself. A local DNS check cannot
// constrain that answer, and silently bypassing proxy policy is not allowed.
pub(super) async fn download_client(url: &Url) -> Result<Client> {
    if env_proxy() {
        return Err(Denied);
    }
    #[cfg(target_os = "macos")]
    if system_proxy(url).await?.is_some() {
        return Err(Denied);
    }
    let name = url.domain().ok_or(Denied)?;
    let addresses = tokio::net::lookup_host((name, 443))
        .await
        .map_err(|_| Unavailable)?
        .collect::<Vec<_>>();
    if addresses.is_empty() || !addresses.iter().all(|a| public_ip(a.ip())) {
        return Err(Denied);
    }
    builder()
        .no_proxy()
        .resolve_to_addrs(name, &addresses)
        .build()
        .map_err(|_| Unavailable)
}

pub(super) fn public_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr::*;
    match ip {
        V4(a) => {
            !a.is_private()
                && !a.is_loopback()
                && !a.is_link_local()
                && !a.is_documentation()
                && !matches!(
                    a.octets(),
                    [0 | 224..=255, ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, _]
                        | [192, 88, 99, _]
                        | [198, 18..=19, ..]
                )
        }
        V6(a) => {
            matches!(a.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    a.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002 | 0x3fff, ..]
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::process::Command;
    type Check = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn downloaded_addresses_must_all_be_public() -> Check {
        for ip in [
            "0.0.0.0",
            "127.0.0.1",
            "169.254.169.254",
            "10.0.0.1",
            "100.64.0.1",
            "192.168.0.1",
            "172.31.0.1",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "fe80::1",
            "fc00::1",
            "2002:7f00:1::",
        ] {
            assert!(!public_ip(ip.parse()?))
        }
        for ip in ["1.1.1.1", "2606:4700:4700::1111"] {
            assert!(public_ip(ip.parse()?))
        }
        Ok(())
    }

    #[test]
    fn mac_static_https_only() -> Check {
        let url = Url::parse("https://provider.invalid/")?;
        let text = "HTTPSEnable : 1\n HTTPSProxy : 127.0.0.1\n HTTPSPort : 8080\n ExceptionsList : <array> {\n 0 : *.local\n }";
        assert!(mac_https(text, &url)?.is_some());
        assert!(mac_https(&text.replace("127.0.0.1", "a@b"), &url).is_err());
        assert!(mac_https("ProxyAutoConfigEnable : 1", &url).is_err());
        assert!(mac_https("HTTPSEnable : 0", &url)?.is_none());
        Ok(())
    }

    async fn proxy_exchange(
        socket: tokio::net::TcpListener,
        child: &mut tokio::process::Child,
    ) -> std::io::Result<(String, bool, std::process::ExitStatus)> {
        use std::io::ErrorKind;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let exchange = async {
            let (mut peer, _) = socket.accept().await?;
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                bytes.push(peer.read_u8().await?);
                if bytes.len() >= 4096 {
                    return Err(ErrorKind::InvalidData.into());
                }
            }
            let request = String::from_utf8(bytes).map_err(|_| ErrorKind::InvalidData)?;
            peer.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await?;
            drop(peer);
            let bypassed = tokio::time::timeout(Duration::from_millis(100), socket.accept())
                .await
                .is_err();
            drop(socket);
            Ok((request, bypassed, child.wait().await?))
        };
        let result = tokio::time::timeout(Duration::from_secs(5), exchange)
            .await
            .unwrap_or_else(|_| Err(ErrorKind::TimedOut.into()));
        if result.is_err() {
            child.kill().await?;
        }
        result
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn proxy_fixture_reaps_child_on_incomplete_request() -> Check {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        drop(tokio::net::TcpStream::connect(socket.local_addr()?).await?);
        let mut child = Command::new("/bin/sleep").env_clear().arg("10").spawn()?;
        let result = proxy_exchange(socket, &mut child).await;
        assert!(child.try_wait()?.is_some());
        assert_eq!(
            result.err().map(|e| e.kind()),
            Some(std::io::ErrorKind::UnexpectedEof)
        );
        Ok(())
    }

    #[tokio::test]
    async fn isolated_proxy_policy() -> Check {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        let Ok(port) = std::env::var("HEX_AGENT_FIXTURE_PORT") else {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            let port = listener.local_addr()?.port();
            listener.set_nonblocking(true)?;
            let socket = TcpListener::from_std(listener)?;
            let mut child = Command::new(std::env::current_exe()?)
                .env_clear()
                .args(["--exact", "live::network::tests::isolated_proxy_policy"])
                .env("HEX_AGENT_FIXTURE_PORT", port.to_string())
                .env("HTTPS_PROXY", format!("http://localhost:{port}"))
                .env("HTTP_PROXY", format!("http://localhost:{port}"))
                .env("NO_PROXY", "bypass.invalid")
                .spawn()?;
            let (request, bypassed, status) = proxy_exchange(socket, &mut child).await?;
            assert!(request.starts_with("CONNECT provider.invalid:443 "));
            assert!(!request.contains("synthetic-credential"));
            assert!(bypassed);
            assert!(status.success());
            return Ok(());
        };
        assert!(port.parse::<u16>()? > 0);
        let endpoint = "https://provider.invalid/v1/chat/completions";
        let binding = HttpBinding::https(Api::OpenAiChat, endpoint, "synthetic-credential".into())?;
        assert!(download_client(&binding.url).await.is_err());
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(probe_minimal_generation_blocking(
                binding,
                "m",
                0,
                &TurnCancel::default(),
                &SecretRedactor::new(),
            ));
        });
        let result = rx.await?;
        assert!(matches!(
            result,
            Err(ProbeFailure {
                reason: Unavailable,
                status: None,
                ..
            })
        ));
        let diagnostic = format!("{result:?}");
        for value in [
            "synthetic-credential",
            "provider.invalid",
            "localhost",
            &port,
        ] {
            assert!(!diagnostic.contains(value))
        }
        let bypass = TcpListener::bind("127.0.0.1:0").await?;
        let url = Url::parse(&format!(
            "https://bypass.invalid:{}/v1/models",
            bypass.local_addr()?.port()
        ))?;
        let client = configured(&url)
            .await?
            .resolve("bypass.invalid", bypass.local_addr()?)
            .build()?;
        let serve = async {
            let (mut s, _) = bypass.accept().await?;
            assert_eq!(s.read_u8().await?, 22);
            Ok::<_, std::io::Error>(())
        };
        let (result, served) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(client.get(url).send(), serve)
        })
        .await?;
        served?;
        assert!(result.is_err());
        for host in ["127.0.0.1", "localhost", "[::1]"] {
            let listener = TcpListener::bind(if host == "[::1]" {
                "[::1]:0"
            } else {
                "127.0.0.1:0"
            })
            .await?;
            let url = Url::parse(&format!(
                "http://{host}:{}/v1/models",
                listener.local_addr()?.port()
            ))?;
            let client = http_client(&url).await?;
            let serve = async {
                let (mut peer, _) = listener.accept().await?;
                let mut buf = [0; 2048];
                let n = peer.read(&mut buf).await?;
                assert!(buf[..n].starts_with(b"GET /v1/models "));
                peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await
            };
            let (sent, served) = tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(client.get(url).send(), serve)
            })
            .await?;
            served?;
            assert_eq!(sent?.status(), 200);
        }
        Ok(())
    }
}
