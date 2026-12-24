//! Downloads whose address a web page chose: artwork, icons.
//!
//! The page must not be able to use Caliburn as its way into the home network. So an address there
//! is refused in all three places it can hide: in the URL, in a redirect, and behind a public
//! name that its owner points at a local address.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

const MAX_REDIRECTS: usize = 5;

/// An address of this computer or the network it is in, not of the internet.
pub fn is_local_ip(ip: IpAddr) -> bool {
    match ip {
        // 100.64.0.0/10 is carrier-grade NAT space, also used by private overlay networks.
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            a == 0 || ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_broadcast() || ip.is_multicast() || (a == 100 && b & 0xc0 == 64)
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            // An IPv4 address in disguise: mapped, or behind NAT64.
            let inner = ip.to_ipv4_mapped().or_else(|| {
                (s[..6] == [0x64, 0xff9b, 0, 0, 0, 0]).then(|| {
                    let [a, b] = s[6].to_be_bytes();
                    let [c, d] = s[7].to_be_bytes();
                    [a, b, c, d].into()
                })
            });
            ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || s[0] & 0xfe00 == 0xfc00 || s[0] & 0xffc0 == 0xfe80 || inner.is_some_and(|v4| is_local_ip(v4.into()))
        }
    }
}

/// The same for a host as written in an address.
pub fn is_local_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            !name.contains('.') || [".localhost", ".local", ".internal", ".lan", ".home.arpa"].iter().any(|s| name.ends_with(s))
        }
        url::Host::Ipv4(ip) => is_local_ip((*ip).into()),
        url::Host::Ipv6(ip) => is_local_ip((*ip).into()),
    }
}

/// An http(s) address outside the local network, as far as its text tells.
pub fn is_public(url: &url::Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.host().is_some_and(|h| !is_local_host(&h))
}

struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let name = name.as_str().to_string();
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            // Only a proxy of the user's own can be called this here: `is_public` stopped everything else.
            let kept: Vec<SocketAddr> = found.into_iter().filter(|a| name == "localhost" || !is_local_ip(a.ip())).collect();
            if kept.is_empty() {
                return Err(format!("{name} is in the local network").into());
            }
            Ok(Box::new(kept.into_iter()) as Addrs)
        })
    }
}

/// The part of a client that refuses names which lead into the local network.
pub fn public_only() -> Arc<impl Resolve + 'static> {
    Arc::new(PublicOnly)
}

/// A client that only reaches the internet. Check the first address with [`is_public`]:
/// a client never sees an IP address in it as something to look up.
pub fn public_client(timeout: Duration) -> anyhow::Result<reqwest::Client> {
    Ok(super::client_builder(timeout)
        .dns_resolver(public_only())
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if !is_public(attempt.url()) {
                attempt.error("a redirect into the local network")
            } else {
                attempt.follow()
            }
        }))
        .build()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_addresses_are_recognised_in_every_disguise() {
        for ip in [
            "127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.100.1.1", "0.0.0.0", "224.0.0.1", "255.255.255.255",
            "::1", "::", "fd00::1", "fe80::1", "ff02::1", "::ffff:192.168.1.1", "64:ff9b::10.0.0.1",
        ] {
            assert!(is_local_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "8.8.8.8", "100.128.0.1", "2606:4700::1111", "::ffff:1.1.1.1", "64:ff9b::1.1.1.1"] {
            assert!(!is_local_ip(ip.parse().unwrap()), "{ip}");
        }
        let public = |url: &str| is_public(&url::Url::parse(url).unwrap());
        // The parser itself undoes the tricks with numbers.
        for url in ["http://2130706433/", "http://0x7f.1/", "http://[::1]/", "http://router/", "http://nas.local./", "http://a.localhost/", "ftp://example.com/", "file:///etc/passwd"] {
            assert!(!public(url), "{url}");
        }
        assert!(public("https://example.com/a.png"));
    }

    #[tokio::test]
    async fn a_public_name_cannot_lead_into_the_local_network() {
        let resolved = |name: &str| PublicOnly.resolve(name.parse().unwrap());
        // What an attacker's DNS server would answer, asked of the system's own resolver.
        assert!(resolved("127.0.0.1").await.is_err());
        assert!(resolved("192.168.1.1").await.is_err());
        assert!(resolved("1.1.1.1").await.is_ok());
    }

    #[tokio::test]
    async fn a_redirect_cannot_lead_there_either() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = server.accept().await {
                let mut buffer = [0; 1024];
                let _ = socket.read(&mut buffer).await;
                let _ = socket.write_all(b"HTTP/1.1 302 Found\r\nlocation: http://192.168.1.1/\r\ncontent-length: 0\r\n\r\n").await;
            }
        });
        // `localhost` stands for the public site here: the client alone does not refuse it.
        let client = public_client(Duration::from_secs(5)).unwrap();
        let error = client.get(format!("http://localhost:{port}/")).send().await.unwrap_err();
        assert!(error.is_redirect(), "{error:?}");
    }
}
