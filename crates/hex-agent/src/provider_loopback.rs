//! Classify canonical literals before DNS. Never use a hostname prefix as authorization.
use crate::{AgentError::Denied, Result};
use reqwest::Url;
use std::net::IpAddr;

pub fn is_loopback(input: &str) -> bool {
    parse(input).is_ok_and(|(_, local)| local)
}

pub(crate) fn parse(input: &str) -> Result<(Url, bool)> {
    if input.len() > 2048
        || !input
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":/._-[]~".contains(&b))
    {
        return Err(Denied);
    }
    let url = Url::parse(input).map_err(|_| Denied)?;
    // Reject URL parser rewrites including short, octal and integer IPv4 and dot segments.
    if !matches!(url.scheme(), "http" | "https")
        || url.port() == Some(0)
        || !url
            .as_str()
            .trim_end_matches('/')
            .eq_ignore_ascii_case(input.trim_end_matches('/'))
        || url.path().contains("//")
    {
        return Err(Denied);
    }
    let host = url.host_str().ok_or(Denied)?;
    let local = match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(ip) if ip.is_loopback() => true,
        Ok(ip) if remote_ip(ip) => false,
        Ok(_) => return Err(Denied),
        Err(_) if host == "localhost" => true,
        Err(_)
            if host.starts_with("localhost.")
                || host.ends_with(".localhost")
                || host.starts_with("127.")
                || host.ends_with('.') =>
        {
            return Err(Denied);
        }
        _ => false,
    };
    if !local && url.scheme() != "https" {
        return Err(Denied);
    }
    Ok((url, local))
}
// Literal loopbacks are handled separately. A remote hostname must never
// select a local socket via a DNS answer or a hosts-file alias.
pub(crate) struct RemoteDns;
impl reqwest::dns::Resolve for RemoteDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let remote = addresses
                .filter(|addr| remote_ip(addr.ip()))
                .collect::<Vec<_>>();
            Ok(Box::new(remote.into_iter()) as reqwest::dns::Addrs)
        })
    }
}
fn remote_ip(ip: IpAddr) -> bool {
    !ip.is_unspecified()
        && !ip.is_loopback()
        && !matches!(ip, IpAddr::V6(v) if v.to_ipv4().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentialed_dns_filters_local_answers() -> Result<()> {
        for address in [
            "127.0.0.1",
            "127.1.2.3",
            "::1",
            "::ffff:127.0.0.1",
            "0.0.0.0",
            "::",
        ] {
            assert!(!remote_ip(address.parse().map_err(|_| Denied)?));
        }
        assert!(remote_ip("192.0.2.1".parse().map_err(|_| Denied)?));
        Ok(())
    }

    #[test]
    fn loopback_hosts_are_keyless() {
        for url in [
            "http://localhost:11434/v1",
            "http://LOCALHOST:1234",
            "https://localhost/v1",
            "http://127.0.0.1:1234/v1",
            "http://127.1.2.3:8080",
            "http://[::1]:11434/v1",
        ] {
            assert!(is_loopback(url), "{url}");
        }
    }

    #[test]
    fn lookalikes_and_userinfo_are_not_loopback() {
        for url in [
            "http://localhost.evil.com/v1",
            "http://127.0.0.1.nip.io/v1",
            "http://evil.com/localhost",
            "http://127.0.0.1@evil.com/v1",
            "http://user@localhost:11434",
            "http://user:pw@127.0.0.1:11434",
            "http://localhost.:11434",
            "http://[::ffff:127.0.0.1]:11434",
            "localhost:11434",
            "ftp://localhost/v1",
            "file:///tmp/x",
            "https://api.openai.com/v1",
            "",
            "not a url",
        ] {
            assert!(!is_loopback(url), "{url}");
        }
    }

    #[test]
    fn ambiguous_addresses_are_rejected_even_for_https() {
        for host in [
            "127.1",
            "0177.0.0.1",
            "2130706433",
            "localhost.",
            "localhost.evil",
            "127.0.0.1.nip.io",
            "[::ffff:7f00:1]",
            "@localhost",
            "0.0.0.0",
            "localhost:0",
        ] {
            assert!(parse(&format!("https://{host}/v1")).is_err());
        }
    }
}
