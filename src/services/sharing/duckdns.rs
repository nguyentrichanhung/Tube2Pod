use std::time::Duration;
use url::Url;

pub fn normalize_subdomain(input: &str) -> Result<String, &'static str> {
    let normalized = input.trim().to_ascii_lowercase();
    let name = normalized
        .strip_suffix(".duckdns.org")
        .unwrap_or(&normalized);
    if name.is_empty()
        || name.len() > 63
        || name.starts_with('-')
        || name.ends_with('-')
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return Err("Tên chỉ gồm chữ thường, số và dấu gạch ngang, tối đa 63 ký tự.");
    }
    Ok(name.to_owned())
}

pub fn valid_token(input: &str) -> bool {
    input.len() == 36 && uuid::Uuid::try_parse(input).is_ok()
}

#[derive(Debug, thiserror::Error)]
pub enum DnsError {
    #[error("Duck DNS từ chối: tên hoặc token sai.")]
    Rejected,
    #[error("Không gọi được Duck DNS: {0}")]
    Network(String),
}

/// Use a client without automatic redirects or wire logging: the query contains a token.
pub async fn update(
    client: &reqwest::Client,
    endpoint: &Url,
    subdomain: &str,
    token: &str,
) -> Result<(), DnsError> {
    update_with_timeout(client, endpoint, subdomain, token, Duration::from_secs(15)).await
}

async fn update_with_timeout(
    client: &reqwest::Client,
    endpoint: &Url,
    subdomain: &str,
    token: &str,
    timeout: Duration,
) -> Result<(), DnsError> {
    let response = client
        .get(endpoint.clone())
        .query(&[("domains", subdomain), ("token", token), ("ip", "")])
        .timeout(timeout)
        .send()
        .await
        .map_err(request_error)?;
    if !response.status().is_success() {
        return Err(DnsError::Network("máy chủ trả về lỗi.".into()));
    }
    match response.text().await.map_err(request_error)?.trim() {
        "OK" => Ok(()),
        "KO" => Err(DnsError::Rejected),
        _ => Err(DnsError::Network("phản hồi không hợp lệ.".into())),
    }
}

fn request_error(error: reqwest::Error) -> DnsError {
    let error = error.without_url();
    // Avoid formatting nested causes or remote text, which can also contain secrets.
    let reason = if error.is_timeout() {
        "hết thời gian chờ."
    } else if error.is_connect() {
        "không kết nối được tới máy chủ."
    } else {
        "kết nối hoặc phản hồi bị lỗi."
    };
    DnsError::Network(reason.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Query, http::StatusCode, routing::get, Router};
    use std::{collections::HashMap, time::Duration};

    const TOKEN: &str = "11111111-2222-3333-4444-555555555555";

    #[test]
    fn normalizes_pasted_domain_and_case() {
        assert_eq!(
            normalize_subdomain("  MyPod.DuckDNS.org ").as_deref(),
            Ok("mypod")
        );
        assert_eq!(normalize_subdomain("A").as_deref(), Ok("a"));
        assert_eq!(normalize_subdomain("A-9").as_deref(), Ok("a-9"));
        assert!(normalize_subdomain(&"a".repeat(63)).is_ok());
        for invalid in [
            "my_pod",
            "my pod",
            "-a",
            "a-",
            "",
            ".duckdns.org",
            &"a".repeat(64),
        ] {
            assert_eq!(
                normalize_subdomain(invalid),
                Err("Tên chỉ gồm chữ thường, số và dấu gạch ngang, tối đa 63 ký tự.")
            );
        }
    }

    #[test]
    fn token_must_be_uuid() {
        assert!(valid_token(TOKEN));
        assert!(valid_token("abcdefab-CDEF-ABCD-1234-abcdefabcdef"));
        for invalid in [
            "not-a-token",
            "11111111222233334444555555555555",
            "{11111111-2222-3333-4444-555555555555}",
            "11111111-2222-3333-4444-55555555555g",
            " 11111111-2222-3333-4444-555555555555",
        ] {
            assert!(!valid_token(invalid));
        }
    }

    #[tokio::test]
    async fn update_ok_ko_and_network_error() {
        let update_route = |Query(query): Query<HashMap<String, String>>| async move {
            if query.len() != 3
                || query.get("token").map(String::as_str) != Some(TOKEN)
                || query.get("ip").map(String::as_str) != Some("")
            {
                return (StatusCode::BAD_REQUEST, "invalid test query");
            }
            match query.get("domains").map(String::as_str) {
                Some("ok") => (StatusCode::OK, "OK\n"),
                Some("ko") => (StatusCode::OK, "KO"),
                Some("unexpected") => (StatusCode::OK, TOKEN),
                Some("unavailable") => (StatusCode::SERVICE_UNAVAILABLE, "OK"),
                Some("slow") => std::future::pending().await,
                _ => (StatusCode::BAD_REQUEST, "invalid test domain"),
            }
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint =
            Url::parse(&format!("http://{}/update", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/update", get(update_route)))
                .await
                .unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        update(&client, &endpoint, "ok", TOKEN).await.unwrap();
        let rejected = update(&client, &endpoint, "ko", TOKEN).await.unwrap_err();
        assert!(matches!(rejected, DnsError::Rejected));
        assert_eq!(
            rejected.to_string(),
            "Duck DNS từ chối: tên hoặc token sai."
        );
        let unexpected = update(&client, &endpoint, "unexpected", TOKEN)
            .await
            .unwrap_err();
        let unavailable = update(&client, &endpoint, "unavailable", TOKEN)
            .await
            .unwrap_err();
        let timeout = tokio::time::timeout(
            Duration::from_secs(2),
            update_with_timeout(
                &client,
                &endpoint,
                "slow",
                TOKEN,
                Duration::from_millis(200),
            ),
        )
        .await
        .expect("request did not respect the short timeout")
        .unwrap_err();
        assert!(matches!(timeout, DnsError::Network(_)));
        assert_eq!(
            timeout.to_string(),
            "Không gọi được Duck DNS: hết thời gian chờ."
        );
        for error in [unexpected, unavailable, timeout] {
            assert!(matches!(error, DnsError::Network(_)));
            for message in [error.to_string(), format!("{error:?}")] {
                assert!(!message.contains(TOKEN));
                assert!(!message.contains(endpoint.as_str()));
            }
        }
        server.abort();
    }
}
