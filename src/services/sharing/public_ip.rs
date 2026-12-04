use std::{net::Ipv4Addr, time::Duration};
use url::Url;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum NatState {
    #[default]
    Unknown,
    Public,
    Cgnat,
    PrivateWan,
    Mismatch {
        wan: Ipv4Addr,
        seen: Ipv4Addr,
    },
}

fn is_cgnat(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..=127).contains(&b)
}

pub fn is_public(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || a == 0
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || is_cgnat(ip)
        || (a == 198 && (b == 18 || b == 19))
        || a >= 240)
}

pub fn choose(wan: Option<Ipv4Addr>, echo: Option<Ipv4Addr>) -> (Option<Ipv4Addr>, NatState) {
    let echo = echo.filter(|ip| is_public(*ip));
    match wan {
        Some(ip) if is_public(ip) => (
            Some(ip),
            match echo {
                Some(seen) if seen != ip => NatState::Mismatch { wan: ip, seen },
                _ => NatState::Public,
            },
        ),
        Some(ip) if is_cgnat(ip) => (echo, NatState::Cgnat),
        Some(_) => (echo, NatState::PrivateWan),
        None => (echo, NatState::Unknown),
    }
}

/// The caller must supply a client configured with `redirect::Policy::none()`.
pub async fn echo(client: &reqwest::Client, url: &Url) -> Option<Ipv4Addr> {
    let mut response = client
        .get(url.clone())
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > 64 {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    std::str::from_utf8(&body).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::StatusCode, response::Redirect, routing::get, Router};
    use std::net::Ipv4Addr;

    #[test]
    fn classifies_public_and_special_ranges() {
        for ip in ["1.1.1.1", "9.9.9.9"] {
            assert!(is_public(ip.parse().unwrap()));
        }
        for ip in [
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "169.254.1.1",
            "0.0.0.0",
            "0.1.2.3",
            "255.255.255.255",
            "224.0.0.1",
            "240.0.0.1",
            "198.18.0.1",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "100.63.255.255",
            "100.128.0.0",
            "198.17.255.255",
            "198.20.0.0",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn chooses_wan_first_and_reports_nat() {
        let p = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert_eq!(
            choose(Some(p("1.1.1.1")), None),
            (Some(p("1.1.1.1")), NatState::Public)
        );
        assert_eq!(
            choose(Some(p("1.1.1.1")), Some(p("1.1.1.1"))),
            (Some(p("1.1.1.1")), NatState::Public)
        );
        assert_eq!(
            choose(Some(p("1.1.1.1")), Some(p("9.9.9.9"))),
            (
                Some(p("1.1.1.1")),
                NatState::Mismatch {
                    wan: p("1.1.1.1"),
                    seen: p("9.9.9.9")
                }
            )
        );
        assert_eq!(
            choose(Some(p("100.64.3.4")), Some(p("9.9.9.9"))),
            (Some(p("9.9.9.9")), NatState::Cgnat)
        );
        assert_eq!(
            choose(Some(p("192.168.0.2")), Some(p("9.9.9.9"))),
            (Some(p("9.9.9.9")), NatState::PrivateWan)
        );
        assert_eq!(
            choose(None, Some(p("9.9.9.9"))),
            (Some(p("9.9.9.9")), NatState::Unknown)
        );
        assert_eq!(choose(None, Some(p("10.1.1.1"))), (None, NatState::Unknown));
        assert_eq!(choose(None, None), (None, NatState::Unknown));
        assert_eq!(choose(None, Some(p("0.1.2.3"))), (None, NatState::Unknown));
        assert_eq!(
            choose(Some(p("1.1.1.1")), Some(p("10.1.1.1"))),
            (Some(p("1.1.1.1")), NatState::Public)
        );
    }

    #[tokio::test]
    async fn echo_reads_a_trimmed_ipv4_body_only() {
        let app = Router::new()
            .route("/ok", get(|| async { " 9.9.9.9\n" }))
            .route("/bad", get(|| async { "hello" }))
            .route("/v6", get(|| async { "2001:db8::1" }))
            .route(
                "/max",
                get(|| async { format!("9.9.9.9{}", " ".repeat(57)) }),
            )
            .route(
                "/big",
                get(|| async { format!("9.9.9.9{}", " ".repeat(58)) }),
            )
            .route("/redirect", get(|| async { Redirect::temporary("/ok") }))
            .route(
                "/error",
                get(|| async { (StatusCode::BAD_REQUEST, "9.9.9.9") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve("echo.invalid", addr)
            .build()
            .unwrap();
        for (path, expected) in [
            ("ok", Some("9.9.9.9".parse().unwrap())),
            ("bad", None),
            ("v6", None),
            ("max", Some("9.9.9.9".parse().unwrap())),
            ("big", None),
            ("redirect", None),
            ("error", None),
        ] {
            assert_eq!(
                echo(
                    &client,
                    &format!("http://echo.invalid:{}/{path}", addr.port())
                        .parse()
                        .unwrap()
                )
                .await,
                expected,
                "{path}"
            );
        }
        server.abort();
    }
}
