use crate::{
    db::now_ts,
    device::lan,
    error::{AppError, AppResult},
    services::sharing::{
        runtime::{CertState, DnsState},
        tls::CertFailure,
    },
    state::AppState,
};
use askama::Template;
use axum::{
    extract::{Request, State},
    http::{header, uri::Authority, HeaderMap},
    middleware::{self, Next},
    response::{Html, Redirect, Response},
    routing::{get, post},
    Extension, Form, Router,
};
use chrono::{DateTime, Local};
use serde::Deserialize;
use url::{Host, Url};

use super::csrf::{self, CsrfToken};

const PATH: &str = "/settings/sharing";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(index))
        .route("/settings/sharing/enable", post(enable))
        .route("/settings/sharing/disable", post(disable))
        .route("/settings/sharing/forget", post(forget))
        .route("/settings/sharing/recheck", post(recheck))
        .route_layer(middleware::from_fn(local_only))
}

async fn local_only(mut request: Request, next: Next) -> AppResult<Response> {
    let local_origin = request
        .headers()
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .and_then(|host| host.parse::<Authority>().ok())
        .and_then(|host| Url::parse(&format!("http://{host}/")).ok())
        .filter(|url| {
            url.username().is_empty()
                && url.password().is_none()
                && match url.host() {
                    Some(Host::Domain(name)) => name == "localhost",
                    Some(Host::Ipv4(ip)) => ip.is_loopback(),
                    Some(Host::Ipv6(ip)) => ip.is_loopback(),
                    None => false,
                }
        })
        .ok_or(AppError::NotFound)?;
    // The loopback admin listener serves plain HTTP. Keep CSRF's exact origin
    // check here without relaxing its default HTTPS check for other routes.
    if request
        .headers()
        .get(header::ORIGIN)
        .is_some_and(|origin| origin.as_bytes().starts_with(b"http://"))
    {
        if let Some(token) = request.extensions_mut().get_mut::<CsrfToken>() {
            token.1.get_or_insert(local_origin);
        }
    }
    Ok(next.run(request).await)
}

#[derive(Template)]
#[template(path = "sharing.html")]
struct SharingTemplate {
    csrf: String,
    configured_origin: Option<String>,
    enabled: bool,
    saved: bool,
    domain: String,
    lan_host: String,
    port: u16,
    port_in_use: bool,
    dns: String,
    cert: String,
    expires: Option<String>,
    renewal: Option<String>,
    retry: Option<String>,
    unreachable: bool,
    notice: Option<String>,
}

fn local_time(timestamp: i64) -> Option<String> {
    (timestamp > 0)
        .then(|| DateTime::from_timestamp(timestamp, 0))
        .flatten()
        .map(|at| {
            at.with_timezone(&Local)
                .format("%d/%m/%Y %H:%M")
                .to_string()
        })
}

fn render(state: &AppState, token: CsrfToken, notice: Option<String>) -> AppResult<Html<String>> {
    let status = state.sharing.status();
    let dns = match status.dns {
        DnsState::Unknown => "Đang chờ cập nhật tên miền.".into(),
        DnsState::Updated { at } => {
            format!("Đã cập nhật lúc {}.", local_time(at).unwrap_or_default())
        }
        DnsState::Failed(message) => message,
    };
    let (cert, unreachable, retry) = match status.cert {
        CertState::Pending => ("Đang chờ xác minh từ Internet.".into(), false, None),
        CertState::Verified { at, .. } => (
            format!(
                "Đã xác minh từ Internet lúc {}.",
                local_time(at).unwrap_or_default()
            ),
            false,
            None,
        ),
        CertState::Failed { kind, retry_at } => {
            let retry = local_time(retry_at);
            match kind {
                CertFailure::Unreachable => (
                    "Chưa kết nối được tới máy từ Internet: cổng 443 chưa được chuyển tiếp, hoặc nhà mạng dùng CGNAT.".into(), true, retry,
                ),
                CertFailure::RateLimited => (format!("Let's Encrypt tạm từ chối vì thử quá nhiều lần, thử lại sau {}.", retry.unwrap_or_default()), false, None),
                CertFailure::Other(message) => (message, false, retry),
            }
        }
    };
    let bind = state.cfg.bind_sharing;
    let lan_host = if !status.enabled {
        String::new()
    } else if bind.ip().is_unspecified() {
        lan::address()
            .map(|ip| ip.to_string())
            .unwrap_or_else(|_| "Địa chỉ mạng nội bộ của máy".into())
    } else {
        match bind {
            std::net::SocketAddr::V4(addr) => addr.ip().to_string(),
            std::net::SocketAddr::V6(addr) => format!("[{}]", addr.ip()),
        }
    };
    let port = bind.port();
    Ok(Html(
        SharingTemplate {
            csrf: token.0,
            configured_origin: state.cfg.public_base_url.as_ref().map(Url::to_string),
            enabled: status.enabled,
            saved: status.domain.is_some() || state.cfg.data_dir.join("sharing").is_dir(),
            domain: status.domain.unwrap_or_default(),
            lan_host,
            port,
            port_in_use: status.port_in_use,
            dns,
            cert,
            expires: local_time(status.expires_at),
            renewal: local_time(status.renew_at),
            retry,
            unreachable,
            notice,
        }
        .render()?,
    ))
}

async fn index(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
) -> AppResult<Html<String>> {
    render(&state, token, None)
}

#[derive(Deserialize)]
struct EnableForm {
    #[serde(default)]
    _csrf: String,
    #[serde(default)]
    subdomain: String,
    #[serde(default)]
    token: String,
}

#[derive(Deserialize)]
struct ActionForm {
    #[serde(default)]
    _csrf: String,
}

fn authorize(
    state: &AppState,
    token: &CsrfToken,
    headers: &HeaderMap,
    provided: &str,
) -> AppResult<()> {
    csrf::verify(token, headers, provided)?;
    if state.cfg.public_base_url.is_some() {
        return Err(AppError::Conflict("Đang dùng địa chỉ cấu hình sẵn.".into()));
    }
    Ok(())
}

async fn enable(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<EnableForm>,
) -> AppResult<Redirect> {
    authorize(&state, &token, &headers, &form._csrf)?;
    state
        .sharing
        .enable(state.clone(), form.subdomain, form.token)
        .await?;
    Ok(Redirect::to(PATH))
}

async fn disable(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<ActionForm>,
) -> AppResult<Redirect> {
    authorize(&state, &token, &headers, &form._csrf)?;
    state.sharing.disable(&state.pool).await?;
    Ok(Redirect::to(PATH))
}

async fn forget(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<ActionForm>,
) -> AppResult<Redirect> {
    authorize(&state, &token, &headers, &form._csrf)?;
    state
        .sharing
        .forget(&state.pool, &state.cfg.data_dir)
        .await?;
    Ok(Redirect::to(PATH))
}

async fn recheck(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<ActionForm>,
) -> AppResult<Html<String>> {
    authorize(&state, &token, &headers, &form._csrf)?;
    let notice = match state.sharing.recheck(state.clone()).await {
        Ok(()) => "Đã yêu cầu kiểm tra lại. Bấm “Tải lại trạng thái” để xem kết quả.".into(),
        Err(wait) => {
            let seconds = wait
                .as_secs()
                .saturating_add(u64::from(wait.subsec_nanos() != 0));
            let at = now_ts().saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX));
            if let Some(time) = local_time(at) {
                format!("Thử lại được sau {time}.")
            } else {
                "Chưa đến lúc thử lại.".into()
            }
        }
    };
    render(&state, token, Some(notice))
}

#[cfg(test)]
mod tests {
    use crate::{
        db::{now_ts, settings},
        services::sharing::{
            runtime::tests::{deliver_cert_event, fixture},
            store,
            tls::{CertEvent, CertFailure},
        },
        state::AppState,
        web::admin_router,
    };
    use axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    const TOKEN: &str = "11111111-2222-3333-4444-555555555555";
    const CSRF: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    async fn request(
        state: &AppState,
        method: &str,
        path: &str,
        form: &str,
    ) -> (StatusCode, String) {
        let res = admin_router(state.clone())
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("host", "localhost")
                    .header("origin", "http://localhost")
                    .header("cookie", format!("t2p_csrf={CSRF}"))
                    .header("accept", "text/html")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(form.to_owned()))
                    .unwrap(),
            )
            .await
            .unwrap();
        (
            res.status(),
            String::from_utf8(
                to_bytes(res.into_body(), 1024 * 1024)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap(),
        )
    }

    async fn app(dir: &std::path::Path, origin: Option<&str>) -> AppState {
        let state = fixture(dir, "127.0.0.1:0", origin).await;
        settings::set(
            &state.pool,
            "sharing_retry_at",
            &(now_ts() + 600).to_string(),
        )
        .await
        .unwrap();
        state
    }

    async fn enable(state: &AppState) -> StatusCode {
        request(
            state,
            "POST",
            "/settings/sharing/enable",
            &format!("_csrf={CSRF}&subdomain=MyPod.DuckDNS.org&token={TOKEN}"),
        )
        .await
        .0
    }

    #[tokio::test]
    async fn enable_requires_csrf() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        for path in ["enable", "disable", "forget", "recheck"] {
            let (code, _) = request(
                &state,
                "POST",
                &format!("/settings/sharing/{path}"),
                &format!("subdomain=mypod&token={TOKEN}"),
            )
            .await;
            assert_eq!(code, StatusCode::FORBIDDEN, "{path}");
        }
        assert!(settings::get(&state.pool, "sharing_enabled")
            .await
            .unwrap()
            .is_none());
        assert!(store::load_token(dir.path()).is_none());
    }

    #[tokio::test]
    async fn enable_rejects_bad_subdomain_and_token() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        for (name, token, message) in [
            ("bad_name", TOKEN, "Tên chỉ gồm chữ thường"),
            ("mypod", "a-secret", "Token Duck DNS không hợp lệ"),
        ] {
            let (code, html) = request(
                &state,
                "POST",
                "/settings/sharing/enable",
                &format!("_csrf={CSRF}&subdomain={name}&token={token}"),
            )
            .await;
            assert_eq!(code, StatusCode::BAD_REQUEST);
            assert!(html.contains(message));
            assert!(!html.contains(token));
            assert!(store::load_token(dir.path()).is_none());
        }
    }

    #[tokio::test]
    async fn token_is_never_rendered() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        let (code, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("type=\"password\" name=\"token\""));
        assert_eq!(enable(&state).await, StatusCode::SEE_OTHER);
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(!html.contains(TOKEN));
        assert!(html.contains("https://mypod.duckdns.org"));
        assert_eq!(store::load_token(dir.path()).as_deref(), Some(TOKEN));
        assert_eq!(
            request(
                &state,
                "POST",
                "/settings/sharing/disable",
                &format!("_csrf={CSRF}")
            )
            .await
            .0,
            StatusCode::SEE_OTHER
        );
        let state = AppState {
            sharing: Default::default(),
            ..state
        };
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(!html.contains(TOKEN));
        assert!(html.contains("hx-confirm"));
        assert_eq!(
            request(
                &state,
                "POST",
                "/settings/sharing/forget",
                &format!("_csrf={CSRF}")
            )
            .await
            .0,
            StatusCode::SEE_OTHER
        );
        assert!(store::load_token(dir.path()).is_none());
    }

    #[tokio::test]
    async fn locked_when_public_base_url_set_after_sharing_was_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        drop(socket);
        let state = fixture(dir.path(), &addr.to_string(), Some("https://pod.example/")).await;
        settings::set_many(
            &state.pool,
            &[("sharing_enabled", "1"), ("sharing_subdomain", "mypod")],
        )
        .await
        .unwrap();
        store::save_token(dir.path(), TOKEN).unwrap();
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        assert!(!state.sharing.status().enabled);
        let _socket = tokio::net::TcpListener::bind(addr)
            .await
            .expect("sharing listener opened despite the lock");
        assert_eq!(
            state.effective_public_base_url().unwrap().unwrap().as_str(),
            "https://pod.example/"
        );

        let (code, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Đang dùng địa chỉ cấu hình sẵn"));
        assert!(html.contains("https://pod.example/"));
        assert!(!html.contains("<form"));
        assert!(!html.contains(TOKEN));
        assert_eq!(enable(&state).await, StatusCode::CONFLICT);
        assert_eq!(store::load_token(dir.path()).as_deref(), Some(TOKEN));
        assert_eq!(
            settings::get(&state.pool, "sharing_enabled")
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
    }

    #[tokio::test]
    async fn failed_renewal_shows_scheduled_retry_and_certificate_expiry() {
        for kind in [
            CertFailure::Unreachable,
            CertFailure::Other("Chưa cấp được chứng chỉ HTTPS.".into()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let state = app(dir.path(), None).await;
            assert_eq!(enable(&state).await, StatusCode::SEE_OTHER);
            let expires = now_ts() + 86_400;
            let original_renewal = now_ts() + 3600;
            deliver_cert_event(
                &state,
                CertEvent::Issued {
                    fresh_validation: false,
                    not_after: expires,
                    renew_at: original_renewal,
                },
            )
            .await;
            let (_, before) = request(&state, "GET", "/settings/sharing", "").await;
            assert!(before.contains(&format!(
                "Lần gia hạn kế tiếp: {}.",
                super::local_time(original_renewal).unwrap()
            )));
            deliver_cert_event(&state, CertEvent::Failed { kind }).await;
            let retry = settings::read_i64(&state.pool, "sharing_retry_at", 0)
                .await
                .unwrap();
            let (_, after) = request(&state, "GET", "/settings/sharing", "").await;
            state.sharing.shutdown().await;
            assert!(after.contains(&format!(
                "Chứng chỉ hết hạn lúc {}.",
                super::local_time(expires).unwrap()
            )));
            assert!(
                after.contains(&format!(
                    "Thử lại sau {}.",
                    super::local_time(retry).unwrap()
                )),
                "the scheduled retry is missing"
            );
            assert!(!after.contains("Lần gia hạn kế tiếp:"));
        }
    }

    #[tokio::test]
    async fn restored_certificate_does_not_duplicate_persisted_retry() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        assert_eq!(enable(&state).await, StatusCode::SEE_OTHER);
        let retry = settings::read_i64(&state.pool, "sharing_retry_at", 0)
            .await
            .unwrap();
        deliver_cert_event(
            &state,
            CertEvent::Restored {
                not_after: now_ts() + 86_400,
                renew_at: retry,
            },
        )
        .await;
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        state.sharing.shutdown().await;
        assert!(html.contains("Thử lại sau"));
        assert!(
            !html.contains("Lần gia hạn kế tiếp:"),
            "the retry was shown twice"
        );
    }

    #[tokio::test]
    async fn recheck_too_soon_shows_wait_message() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        assert_eq!(enable(&state).await, StatusCode::SEE_OTHER);
        for issued in [false, true] {
            if issued {
                deliver_cert_event(
                    &state,
                    CertEvent::Issued {
                        not_after: now_ts() + 86_400 * 30,
                        fresh_validation: true,
                        renew_at: now_ts() + 86_400 * 20,
                    },
                )
                .await;
            }
            let (code, html) = request(
                &state,
                "POST",
                "/settings/sharing/recheck",
                &format!("_csrf={CSRF}"),
            )
            .await;
            assert_eq!(code, StatusCode::OK);
            assert!(html.contains("Thử lại được sau"));
        }
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn shows_router_guide_for_specific_and_wildcard_binds() {
        let lan_host = crate::device::lan::address()
            .map(|ip| ip.to_string())
            .unwrap_or_else(|_| "Địa chỉ mạng nội bộ của máy".into());
        for (bind, host) in [
            ("127.0.0.1:0", "127.0.0.1"),
            ("[::1]:0", "[::1]"),
            ("0.0.0.0:0", lan_host.as_str()),
            ("[::]:0", lan_host.as_str()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            // Production config needs a fixed port; borrow a free one for this bind.
            let free: std::net::SocketAddr = bind.parse().unwrap();
            let port = std::net::TcpListener::bind(free)
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let bind = std::net::SocketAddr::new(free.ip(), port).to_string();
            let state = fixture(dir.path(), &bind, None).await;
            assert_eq!(enable(&state).await, StatusCode::SEE_OTHER);
            let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
            state.sharing.shutdown().await;
            assert!(html.contains(&format!("{host}:{port}")), "bind: {bind}");
            assert!(html.contains("TCP cổng 443"));
        }
    }

    #[tokio::test]
    async fn sharing_controls_are_local_only() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        let response = admin_router(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/settings/sharing")
                    .header("host", "external.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let (_, settings) = request(&state, "GET", "/settings", "").await;
        assert_eq!(settings.matches("href=\"/settings/sharing\"").count(), 1);
    }
}
