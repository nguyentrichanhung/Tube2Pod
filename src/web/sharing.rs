use super::sharing_view::{status_band, tunnel_steps, Band, DirectHealth, Step};
use crate::{
    db::now_ts,
    device::lan,
    error::{AppError, AppResult},
    services::sharing::{
        network::Mapping,
        public_ip::NatState,
        runtime::{AddressChange, CertState},
        tls::CertFailure,
    },
    state::{AppState, Source},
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
static MODE_LOCK: std::sync::LazyLock<std::sync::Arc<tokio::sync::Mutex<()>>> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(tokio::sync::Mutex::new(())));

async fn mode_action<F>(action: F) -> AppResult<()>
where
    F: std::future::Future<Output = AppResult<()>> + Send + 'static,
{
    // The detached task retains the shared lock even if the request is cancelled.
    let guard = MODE_LOCK.clone().lock_owned().await;
    tokio::spawn(async move {
        let _guard = guard;
        action.await
    })
    .await
    .map_err(anyhow::Error::from)?
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(index))
        .route("/settings/sharing/enable", post(enable))
        .route("/settings/sharing/disable", post(disable))
        .route("/settings/sharing/forget", post(forget))
        .route("/settings/sharing/recheck", post(recheck))
        .route("/settings/sharing/tunnel/enable", post(tunnel_enable))
        .route("/settings/sharing/tunnel/disable", post(tunnel_disable))
        .route("/settings/sharing/tunnel/forget", post(tunnel_forget))
        .route(
            "/settings/sharing/tunnel/dismiss-change",
            post(tunnel_dismiss_change),
        )
        .route_layer(middleware::from_fn(local_only))
        .route(
            "/settings/sharing/dismiss-change",
            post(dismiss_change).layer(middleware::from_fn(dismiss_origin)),
        )
}

fn set_loopback_origin(request: &mut Request) -> bool {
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
        });
    if let Some(origin) = local_origin {
        if request
            .headers()
            .get(header::ORIGIN)
            .is_some_and(|origin| origin.as_bytes().starts_with(b"http://"))
        {
            if let Some(token) = request.extensions_mut().get_mut::<CsrfToken>() {
                token.1.get_or_insert(origin);
            }
        }
        true
    } else {
        false
    }
}

async fn local_only(mut request: Request, next: Next) -> AppResult<Response> {
    if !set_loopback_origin(&mut request) {
        return Err(AppError::NotFound);
    }
    Ok(next.run(request).await)
}

async fn dismiss_origin(mut request: Request, next: Next) -> Response {
    set_loopback_origin(&mut request);
    next.run(request).await
}

#[derive(Template)]
#[template(path = "sharing.html")]
struct SharingTemplate {
    csrf: String,
    band: Option<Band>,
    steps: Vec<Step>,
    transition: bool,
    tunnel_refresh: bool,
    tunnel_enabled: bool,
    tunnel_state: &'static str,
    tunnel_notice: Option<String>,
    tunnel_origin: Option<String>,
    events: Vec<String>,
    configured_origin: Option<String>,
    enabled: bool,
    saved: bool,
    domain: String,
    lan_host: String,
    port: u16,
    port_in_use: bool,
    network: String,
    mapping: String,
    cleanup_failed: bool,
    nat: Option<String>,
    manual: bool,
    change: Option<ChangeNotice>,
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

pub(super) struct ChangeNotice {
    pub(super) message: String,
    pub(super) identity: String,
    pub(super) action: &'static str,
}

pub(super) fn change_notice(source: Source, change: &AddressChange) -> ChangeNotice {
    let (message, action) = match source {
        Source::Direct => (change_message(change), "/settings/sharing/dismiss-change"),
        Source::Tunnel => (match &change.to {
            Some(to) => format!("Địa chỉ đã đổi từ {} sang {} lúc {}. Hãy mở app Tube2Pod hoặc theo dõi lại feed mới trong Apple Podcasts.", change.from, to, local_time(change.at).unwrap_or_default()),
            None => change_message(change),
        }, "/settings/sharing/tunnel/dismiss-change"),
    };
    ChangeNotice {
        message,
        action,
        identity: serde_json::to_string(change).expect("address change is serializable"),
    }
}

pub(super) fn change_message(change: &AddressChange) -> String {
    match &change.to {
        Some(to) => format!("Địa chỉ đã đổi từ {} sang {} lúc {}. Link cũ không còn dùng được, hãy gửi link mới cho người nghe.", change.from, to, local_time(change.at).unwrap_or_default()),
        None => format!("Địa chỉ cũ {} không còn dùng. Bấm Bật chia sẻ để nhận link mới, rồi gửi link mới cho người nghe. Có thể xoá tên miền phụ trong tài khoản Duck DNS.", change.from),
    }
}

fn mapping_message(mapping: &Mapping, port: u16) -> (String, bool) {
    let (message, manual) = match mapping {
        Mapping::ListenerUnavailable => ("Không thể chuyển tiếp tới cổng chia sẻ HTTPS đang dùng cấu hình này.".into(), false),
        Mapping::Unknown => ("Đang chờ kiểm tra router.".into(), false),
        Mapping::Existing => ("Router đã có quy tắc cổng 443 trỏ tới cổng chia sẻ; Tube2Pod không thay đổi quy tắc đó.".into(), false),
        Mapping::CleanupFailed => ("Không xác nhận được trạng thái hoặc việc dọn quy tắc cổng 443. Hãy kiểm tra các quy tắc chuyển tiếp trên router.".into(), false),
        Mapping::Mapped => ("Đã tự mở cổng 443 trên router.".into(), false),
        Mapping::Direct => (format!("Máy có IP công khai trực tiếp. Mở cổng 443 trên tường lửa của máy và chuyển về cổng {port}."), false),
        Mapping::NoGateway => ("Router không hỗ trợ hoặc đang tắt UPnP. Hãy mở cổng bằng tay theo hướng dẫn bên dưới.".into(), true),
        Mapping::PermanentOnly => ("Router chỉ cho mở cổng vĩnh viễn nên Tube2Pod không tự mở. Hãy mở cổng bằng tay theo hướng dẫn bên dưới.".into(), true),
        Mapping::Conflict => ("Cổng 443 trên router đã được một quy tắc khác dùng. Nếu bạn đã tự chuyển tiếp 443 về máy này, có thể bỏ qua thông báo này.".into(), true),
        Mapping::Failed(_) => ("Không tự mở được cổng trên router. Hãy mở cổng bằng tay theo hướng dẫn bên dưới.".into(), true),
    };
    (message, manual)
}

async fn render(
    state: &AppState,
    token: CsrfToken,
    notice: Option<String>,
) -> AppResult<Html<String>> {
    use crate::services::tunnel::runtime::TunnelState;
    let events = crate::db::publish_events::recent(&state.pool, 5)
        .await?
        .into_iter()
        .filter_map(|event| {
            Some(
                match event.kind.as_str() {
                    "TUNNEL_STARTED" => "Đã bật tunnel",
                    "TUNNEL_DISCONNECTED" => "Mất kết nối tunnel",
                    "TUNNEL_RECONNECTING" => "Đang kết nối lại",
                    "TUNNEL_RECOVERED" => "Đã kết nối lại, địa chỉ giữ nguyên",
                    "PUBLIC_URL_CHANGED" => "Địa chỉ đổi",
                    "RSS_URL_CHANGED" => "Link feed đổi",
                    "PUBLISHING_UNAVAILABLE" => "Không chia sẻ được",
                    "NOTIFICATION_DELIVERY_FAILED" => "Chưa gửi được thông báo tới điện thoại",
                    _ => return None,
                }
                .to_owned(),
            )
        })
        .collect();
    let _mode_guard = MODE_LOCK.lock().await;
    let tunnel = state.tunnel.status();
    let tunnel_state = match tunnel.state {
        TunnelState::Off => "Đang tắt",
        TunnelState::Installing => "Đang cài đặt",
        TunnelState::Starting => "Đang khởi động",
        TunnelState::Verifying => "Đang kiểm tra kết nối",
        TunnelState::Online => "Đã kết nối",
        TunnelState::Reconnecting { .. } => "Đang kết nối lại",
        TunnelState::Unavailable => "Không chia sẻ được",
    };
    let tunnel_notice = match tunnel.state {
        TunnelState::Reconnecting { retry_at } => {
            tunnel
                .last_error
                .map(|reason| match DateTime::from_timestamp(retry_at, 0) {
                    Some(at) => format!(
                        "{reason} Tube2Pod sẽ thử lại lúc {}.",
                        at.with_timezone(&Local).format("%H:%M")
                    ),
                    None => reason,
                })
        }
        TunnelState::Unavailable => tunnel.last_error,
        _ => None,
    };
    let status = state.sharing.status();
    let transition = tunnel.enabled && status.enabled;
    let tunnel_refresh = tunnel.enabled
        && matches!(
            tunnel.state,
            TunnelState::Installing
                | TunnelState::Starting
                | TunnelState::Verifying
                | TunnelState::Reconnecting { .. }
        );
    let direct = DirectHealth {
        enabled: status.enabled,
        verified: matches!(status.cert, CertState::Verified { not_after, .. } if not_after > now_ts()),
        expired: matches!(status.cert, CertState::Verified { not_after, .. } if not_after <= now_ts()),
        pending: matches!(status.cert, CertState::Pending),
        port_in_use: status.port_in_use,
        cleanup_failed: status.network.mapping == Mapping::CleanupFailed,
        port: state.cfg.bind_sharing.port(),
    };
    let band = state
        .cfg
        .public_base_url
        .is_none()
        .then(|| status_band(tunnel.enabled, tunnel.state, &direct));
    let steps = tunnel_steps(tunnel.enabled, tunnel.state);
    let network = match local_time(status.network.checked_at) {
        Some(at) => format!("Đã kiểm tra mạng lúc {at}."),
        None => "Đang chờ kiểm tra mạng.".into(),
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
    let (mapping, manual) = mapping_message(&status.network.mapping, bind.port());
    let nat = match status.network.nat {
        NatState::Cgnat | NatState::PrivateWan => Some("Router không có IP công khai (có thể nhà mạng dùng CGNAT hoặc có hai lớp NAT). Người ngoài có thể không vào được; hãy hỏi nhà mạng về IPv4 công khai.".into()),
        NatState::Mismatch { .. } => Some("IP router báo khác với IP Internet nhìn thấy. Nếu máy đang dùng VPN, có thể bỏ qua.".into()),
        _ => None,
    };
    let lan_host = if !status.enabled {
        String::new()
    } else if bind.ip().is_unspecified() {
        status
            .network
            .lan
            .map(|ip| ip.to_string())
            .or_else(|| lan::address().ok().map(|ip| ip.to_string()))
            .unwrap_or_else(|| "Địa chỉ mạng nội bộ của máy".into())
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
            band,
            steps,
            transition,
            tunnel_refresh,
            tunnel_enabled: tunnel.enabled,
            tunnel_state,
            tunnel_notice,
            tunnel_origin: if tunnel.state == TunnelState::Online {
                tunnel.origin.map(|url| url.to_string())
            } else {
                None
            },
            events,
            configured_origin: state.cfg.public_base_url.as_ref().map(Url::to_string),
            enabled: status.enabled,
            saved: status.address.is_some() || state.cfg.data_dir.join("sharing").is_dir(),
            domain: status.address.map(|ip| ip.to_string()).unwrap_or_default(),
            lan_host,
            port,
            port_in_use: status.port_in_use,
            network,
            mapping,
            cleanup_failed: status.network.mapping == Mapping::CleanupFailed,
            nat,
            manual,
            change: state
                .address_change()
                .map(|(source, change)| change_notice(source, &change)),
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
    render(&state, token, None).await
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
    Form(form): Form<ActionForm>,
) -> AppResult<Redirect> {
    authorize(&state, &token, &headers, &form._csrf)?;
    mode_action(async move {
        state.tunnel.disable(&state.pool).await?;
        state.sharing.enable(state.clone()).await
    })
    .await?;
    Ok(Redirect::to(PATH))
}

async fn tunnel_enable(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<ActionForm>,
) -> AppResult<Redirect> {
    authorize(&state, &token, &headers, &form._csrf)?;
    mode_action(async move {
        state.sharing.disable(&state.pool).await?;
        state.tunnel.enable(state.clone()).await
    })
    .await?;
    Ok(Redirect::to(PATH))
}

async fn tunnel_disable(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<ActionForm>,
) -> AppResult<Redirect> {
    authorize(&state, &token, &headers, &form._csrf)?;
    mode_action(async move { state.tunnel.disable(&state.pool).await }).await?;
    Ok(Redirect::to(PATH))
}

async fn tunnel_forget(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<ActionForm>,
) -> AppResult<Redirect> {
    authorize(&state, &token, &headers, &form._csrf)?;
    mode_action(async move { state.tunnel.forget(&state.pool, &state.cfg.data_dir).await }).await?;
    Ok(Redirect::to(PATH))
}

#[derive(Deserialize)]
struct DismissForm {
    #[serde(default)]
    _csrf: String,
    #[serde(default)]
    back: String,
    #[serde(default)]
    change: String,
}

async fn dismiss_change(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<DismissForm>,
) -> AppResult<Redirect> {
    csrf::verify(&token, &headers, &form._csrf)?;
    if let Ok(change) = serde_json::from_str(&form.change) {
        state.sharing.dismiss_change(&state.pool, change).await?;
    }
    Ok(Redirect::to(safe_back(&form.back)))
}

async fn tunnel_dismiss_change(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<DismissForm>,
) -> AppResult<Redirect> {
    csrf::verify(&token, &headers, &form._csrf)?;
    if let Ok(change) = serde_json::from_str(&form.change) {
        state.tunnel.dismiss_change(&state.pool, change).await?;
    }
    Ok(Redirect::to(safe_back(&form.back)))
}

fn safe_back(back: &str) -> &str {
    if back == PATH
        || (back.starts_with("/shows/")
            && !back.contains('\\')
            && back.parse::<axum::http::uri::PathAndQuery>().is_ok()
            && axum::http::HeaderValue::from_str(back).is_ok())
    {
        back
    } else {
        PATH
    }
}

async fn disable(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<ActionForm>,
) -> AppResult<Redirect> {
    authorize(&state, &token, &headers, &form._csrf)?;
    mode_action(async move { state.sharing.disable(&state.pool).await }).await?;
    Ok(Redirect::to(PATH))
}

async fn forget(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<ActionForm>,
) -> AppResult<Redirect> {
    authorize(&state, &token, &headers, &form._csrf)?;
    mode_action(async move { state.sharing.forget(&state.pool, &state.cfg.data_dir).await })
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
    render(&state, token, Some(notice)).await
}

#[cfg(test)]
mod tests {
    use crate::{
        db::{now_ts, settings},
        services::sharing::{
            runtime::tests::{deliver_cert_event, fixture},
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

    fn snapshot(env: &str, html: &str) {
        if let Ok(path) = std::env::var(env) {
            let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
            std::fs::write(
                path,
                html.replace("/assets/", &format!("file://{}/", assets.display())),
            )
            .unwrap();
        }
    }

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
        settings::set_many(
            &state.pool,
            &[
                ("sharing_public_ip", "1.1.1.1"),
                ("sharing_retry_at", &(now_ts() + 600).to_string()),
            ],
        )
        .await
        .unwrap();
        state
    }

    async fn enable(state: &AppState) -> StatusCode {
        let response = admin_router(state.clone())
            .oneshot(
                Request::post("/settings/sharing/enable")
                    .header("host", "localhost")
                    .header("origin", "http://localhost")
                    .header("cookie", format!("t2p_csrf={CSRF}"))
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("_csrf={CSRF}")))
                    .unwrap(),
            )
            .await
            .unwrap();
        if response.status() == StatusCode::SEE_OTHER {
            assert_eq!(response.headers()["location"], "/settings/sharing");
        }
        response.status()
    }

    #[tokio::test]
    async fn sharing_page_shows_tunnel_consent_text() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        let (code, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Feed, MP3 và ảnh bìa sẽ đi qua Cloudflare; Cloudflare không cam kết dịch vụ này và có thể giới hạn audio; mỗi lần địa chỉ đổi bạn phải theo dõi lại trong Apple Podcasts"));
        assert!(html.contains("Nội dung đi qua Cloudflare và không được mã hoá ở đó. Cloudflare không cam kết dịch vụ này và có thể giới hạn audio. Mỗi lần địa chỉ đổi, bạn phải theo dõi lại feed trong Apple Podcasts."));
        assert!(html.contains("Chưa chia sẻ — chỉ máy này xem được podcast"));
        assert!(html.contains("Bật tunnel"));
        assert!(html.contains("Bật chia sẻ qua IP nhà"));
        snapshot("T2P_SHARING_SNAPSHOT_OFF", &html);
    }

    #[tokio::test]
    async fn tunnel_forget_asks_for_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(html.contains("data-confirm=\"Xoá thông tin tunnel đã lưu trên máy này?\""));
    }

    #[tokio::test]
    async fn configured_origin_hides_mode_cards() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), Some("https://pod.example.com")).await;
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(!html.contains("sharing-band"));
        assert!(!html.contains("Qua tunnel"));
        assert!(!html.contains("Bật tunnel"));
        assert!(html.contains("Đang dùng địa chỉ cấu hình sẵn"));
    }

    #[tokio::test]
    async fn direct_sharing_band_and_switch_label() {
        use crate::services::sharing::network::{Discovery, FakeNetwork, Mapping};
        let dir = tempfile::tempdir().unwrap();
        let mut state = fixture(dir.path(), "127.0.0.1:0", None).await;
        state.sharing = Default::default();
        state.sharing.set_network(FakeNetwork::new(vec![Discovery {
            ip: None,
            mapping: Mapping::NoGateway,
            lan: Some([192, 168, 7, 9].into()),
            ..Default::default()
        }]));
        state.sharing.enable(state.clone()).await.unwrap();
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(html.contains("Đang kiểm tra từ Internet"));
        assert!(html.contains("Chuyển sang tunnel"));
        assert!(html.contains("Chia sẻ qua IP nhà sẽ tắt."));
        snapshot("T2P_SHARING_SNAPSHOT_DIRECT", &html);
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn expired_certificate_is_not_live() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        assert_eq!(enable(&state).await, StatusCode::SEE_OTHER);
        deliver_cert_event(
            &state,
            CertEvent::Issued {
                fresh_validation: true,
                not_after: now_ts() - 1,
                renew_at: now_ts() - 2,
            },
        )
        .await;
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(html.contains("Chứng chỉ HTTPS đã hết hạn."));
        assert!(!html.contains("Đang chia sẻ qua IP nhà"));
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn contradictory_modes_hide_cards_and_copy() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin =
            url::Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route("/healthz", axum::routing::get(|| async { "ok" })),
            )
            .await
            .unwrap();
        });
        state
            .tunnel
            .set_launcher(std::sync::Arc::new(OnlineLauncher(origin)));
        assert_eq!(enable(&state).await, StatusCode::SEE_OTHER);
        state.tunnel.enable(state.clone()).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while state.tunnel.status().state
                != crate::services::tunnel::runtime::TunnelState::Online
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(html.contains("Đang chuyển chế độ chia sẻ"));
        assert!(!html.contains("Đang bật</span>"));
        assert!(!html.contains("data-copy=\"tunnel-url\""));
        server.abort();
        state.tunnel.shutdown().await;
        state.sharing.shutdown().await;
    }

    struct PendingLauncher;
    #[async_trait::async_trait]
    impl crate::services::tunnel::launcher::Launcher for PendingLauncher {
        async fn start(
            &self,
        ) -> anyhow::Result<Box<dyn crate::services::tunnel::launcher::Running>> {
            std::future::pending().await
        }
    }

    fn fake_tunnel(state: &AppState) {
        state
            .tunnel
            .set_launcher(std::sync::Arc::new(PendingLauncher));
    }

    #[tokio::test]
    async fn tunnel_enable_disables_direct_sharing_first() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        fake_tunnel(&state);
        assert_eq!(enable(&state).await, StatusCode::SEE_OTHER);
        sqlx::query("CREATE TRIGGER ensure_direct_off BEFORE INSERT ON settings WHEN NEW.key = 'tunnel_enabled' AND NEW.value = '1' AND (SELECT value FROM settings WHERE key = 'sharing_enabled') != '0' BEGIN SELECT RAISE(ABORT, 'direct still enabled'); END").execute(&state.pool).await.unwrap();
        assert_eq!(
            request(
                &state,
                "POST",
                "/settings/sharing/tunnel/enable",
                &format!("_csrf={CSRF}")
            )
            .await
            .0,
            StatusCode::SEE_OTHER
        );
        assert_eq!(
            settings::get(&state.pool, "sharing_enabled")
                .await
                .unwrap()
                .as_deref(),
            Some("0")
        );
        assert_eq!(
            settings::get(&state.pool, "tunnel_enabled")
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
        state.tunnel.shutdown().await;
    }

    #[tokio::test]
    async fn direct_enable_disables_tunnel_first() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        fake_tunnel(&state);
        state.tunnel.enable(state.clone()).await.unwrap();
        sqlx::query("CREATE TRIGGER ensure_tunnel_off BEFORE INSERT ON settings WHEN NEW.key = 'sharing_enabled' AND NEW.value = '1' AND (SELECT value FROM settings WHERE key = 'tunnel_enabled') != '0' BEGIN SELECT RAISE(ABORT, 'tunnel still enabled'); END").execute(&state.pool).await.unwrap();
        assert_eq!(enable(&state).await, StatusCode::SEE_OTHER);
        assert_eq!(
            settings::get(&state.pool, "sharing_enabled")
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            settings::get(&state.pool, "tunnel_enabled")
                .await
                .unwrap()
                .as_deref(),
            Some("0")
        );
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn concurrent_switches_leave_only_one_mode_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        fake_tunnel(&state);
        let form = format!("_csrf={CSRF}");
        let (a, b) = tokio::join!(
            enable(&state),
            request(&state, "POST", "/settings/sharing/tunnel/enable", &form)
        );
        assert_eq!(a, StatusCode::SEE_OTHER);
        assert_eq!(b.0, StatusCode::SEE_OTHER);
        let direct = settings::get(&state.pool, "sharing_enabled").await.unwrap();
        let tunnel = settings::get(&state.pool, "tunnel_enabled").await.unwrap();
        assert_ne!(
            direct.as_deref() == Some("1"),
            tunnel.as_deref() == Some("1")
        );
        state.tunnel.shutdown().await;
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn cancelled_switch_holds_lock_until_completion() {
        let started = std::sync::Arc::new(tokio::sync::Notify::new());
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task = tokio::spawn({
            let started = started.clone();
            let release = release.clone();
            let finished = finished.clone();
            async move {
                super::mode_action(async move {
                    started.notify_one();
                    release.notified().await;
                    finished.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                })
                .await
                .unwrap();
            }
        });
        started.notified().await;
        task.abort();
        let next = tokio::spawn({
            let finished = finished.clone();
            async move {
                super::mode_action(async move {
                    assert!(finished.load(std::sync::atomic::Ordering::SeqCst));
                    Ok(())
                })
                .await
                .unwrap();
            }
        });
        tokio::task::yield_now().await;
        assert!(!next.is_finished());
        release.notify_one();
        next.await.unwrap();
    }

    #[tokio::test]
    async fn tunnel_routes_reject_non_loopback_and_missing_csrf() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        fake_tunnel(&state);
        for action in ["enable", "disable", "forget", "dismiss-change"] {
            let path = format!("/settings/sharing/tunnel/{action}");
            assert_eq!(
                request(&state, "POST", &path, "").await.0,
                StatusCode::FORBIDDEN
            );
            let response = admin_router(state.clone())
                .oneshot(
                    Request::post(&path)
                        .header("host", "external.example")
                        .header("cookie", format!("t2p_csrf={CSRF}"))
                        .header("content-type", "application/x-www-form-urlencoded")
                        .body(Body::from(format!("_csrf={CSRF}")))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    }

    #[tokio::test]
    async fn sharing_page_lists_recent_events_in_vietnamese() {
        use crate::db::publish_events::{record, EventKind};
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        for kind in [
            EventKind::TunnelStarted,
            EventKind::TunnelDisconnected,
            EventKind::TunnelReconnecting,
            EventKind::TunnelRecovered,
            EventKind::PublicUrlChanged,
            EventKind::RssUrlChanged,
            EventKind::PublishingUnavailable,
            EventKind::NotificationDeliveryFailed,
        ] {
            record(
                &state.pool,
                kind,
                Some("https://secret.example"),
                Some(987654321),
                "none",
            )
            .await
            .unwrap();
        }
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        let list = html
            .split("<ul class=\"sharing-activity\">")
            .nth(1)
            .unwrap()
            .split("</ul>")
            .next()
            .unwrap();
        assert_eq!(list, "<li>Chưa gửi được thông báo tới điện thoại</li><li>Không chia sẻ được</li><li>Link feed đổi</li><li>Địa chỉ đổi</li><li>Đã kết nối lại, địa chỉ giữ nguyên</li>");
        assert!(!html.contains("TUNNEL_DISCONNECTED"));
        assert!(!html.contains("secret.example"));
        assert!(!html.contains("987654321"));
        sqlx::query("DELETE FROM publish_events WHERE id IN (SELECT id FROM publish_events ORDER BY id DESC LIMIT 3)").execute(&state.pool).await.unwrap();
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        let list = html
            .split("<ul class=\"sharing-activity\">")
            .nth(1)
            .unwrap()
            .split("</ul>")
            .next()
            .unwrap();
        assert_eq!(list, "<li>Địa chỉ đổi</li><li>Đã kết nối lại, địa chỉ giữ nguyên</li><li>Đang kết nối lại</li><li>Mất kết nối tunnel</li><li>Đã bật tunnel</li>");
    }

    struct OnlineLauncher(url::Url);
    struct OnlineProcess(url::Url);
    #[async_trait::async_trait]
    impl crate::services::tunnel::launcher::Launcher for OnlineLauncher {
        async fn start(
            &self,
        ) -> anyhow::Result<Box<dyn crate::services::tunnel::launcher::Running>> {
            Ok(Box::new(OnlineProcess(self.0.clone())))
        }
    }
    #[async_trait::async_trait]
    impl crate::services::tunnel::launcher::Running for OnlineProcess {
        fn origin(&self) -> &url::Url {
            &self.0
        }
        async fn exited(&mut self) -> anyhow::Result<()> {
            std::future::pending().await
        }
        async fn stop(self: Box<Self>) {}
    }

    #[tokio::test]
    async fn online_tunnel_shows_connected_status_and_address() {
        use crate::db::publish_events::{record, EventKind};
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin =
            url::Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route("/healthz", axum::routing::get(|| async { "ok" })),
            )
            .await
            .unwrap()
        });
        state
            .tunnel
            .set_launcher(std::sync::Arc::new(OnlineLauncher(origin.clone())));
        state.tunnel.enable(state.clone()).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while state.tunnel.status().state
                != crate::services::tunnel::runtime::TunnelState::Online
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        record(
            &state.pool,
            EventKind::NotificationDeliveryFailed,
            None,
            None,
            "none",
        )
        .await
        .unwrap();
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(html.contains("Đang chia sẻ qua tunnel"));
        assert!(html.contains("data-copy=\"tunnel-url\""));
        assert!(html.contains("Đã công khai địa chỉ"));
        assert!(html.contains("Chuyển sang IP nhà"));
        assert!(
            html.contains("Tunnel sẽ tắt và địa chỉ tunnel ngừng hoạt động. Chuyển sang IP nhà?")
        );
        assert!(html.contains(origin.as_str()));
        assert!(html.contains("Chưa gửi được thông báo tới điện thoại"));
        snapshot("T2P_SHARING_SNAPSHOT", &html);
        state.tunnel.shutdown().await;
        server.abort();
    }

    struct FailingLauncher {
        reconnect: bool,
        origin: url::Url,
    }

    #[async_trait::async_trait]
    impl crate::services::tunnel::launcher::Launcher for FailingLauncher {
        async fn start(
            &self,
        ) -> anyhow::Result<Box<dyn crate::services::tunnel::launcher::Running>> {
            if self.reconnect {
                Ok(Box::new(ExitedProcess(self.origin.clone())))
            } else {
                anyhow::bail!("launcher failed")
            }
        }
    }

    struct ExitedProcess(url::Url);

    #[async_trait::async_trait]
    impl crate::services::tunnel::launcher::Running for ExitedProcess {
        fn origin(&self) -> &url::Url {
            &self.0
        }
        async fn exited(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        async fn stop(self: Box<Self>) {}
    }

    #[tokio::test]
    async fn failed_tunnel_states_show_warning_and_notice_without_address() {
        use crate::services::tunnel::runtime::TunnelState;
        for reconnect in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let state = app(dir.path(), None).await;
            let origin = url::Url::parse("https://hidden.example.com").unwrap();
            state
                .tunnel
                .set_launcher(std::sync::Arc::new(FailingLauncher {
                    reconnect,
                    origin: origin.clone(),
                }));
            state.tunnel.enable(state.clone()).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let status = state.tunnel.status();
                    if matches!(status.state, TunnelState::Reconnecting { .. }) && reconnect
                        || status.state == TunnelState::Unavailable && !reconnect
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            let notice = state.tunnel.status().last_error.unwrap();
            let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
            assert!(html.contains("sharing-band sharing-band--warn"));
            assert!(html.contains(if reconnect {
                "Tunnel đang kết nối lại"
            } else {
                "Tunnel không chia sẻ được"
            }));
            assert!(html.contains(&format!("<p role=\"status\">{notice}")));
            assert!(!html.contains(origin.as_str()));
            assert!(!html.contains("id=\"tunnel-url\""));
            assert!(!html.contains("data-copy=\"tunnel-url\""));
            state.tunnel.shutdown().await;
        }
    }

    #[tokio::test]
    async fn feed_page_shows_tunnel_change_notice() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        fake_tunnel(&state);
        let change = crate::services::sharing::runtime::AddressChange {
            from: "https://old.trycloudflare.com".into(),
            to: Some("https://new.trycloudflare.com".into()),
            at: 1_700_000_000,
        };
        settings::set_many(
            &state.pool,
            &[("tunnel_change", &serde_json::to_string(&change).unwrap())],
        )
        .await
        .unwrap();
        state.tunnel.enable(state.clone()).await.unwrap();
        let show = crate::db::shows::create(
            &state.pool,
            crate::db::shows::NewShow {
                title: "Test".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let (_, html) = request(&state, "GET", &format!("/shows/{}?tab=feed", show.id), "").await;
        let time = super::local_time(change.at).unwrap();
        assert!(html.contains(&format!("Địa chỉ đã đổi từ {} sang {} lúc {}. Hãy mở app Tube2Pod hoặc theo dõi lại feed mới trong Apple Podcasts.", change.from, change.to.as_deref().unwrap(), time)));
        assert!(html.contains("/settings/sharing/tunnel/dismiss-change"));
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("_csrf", CSRF)
            .append_pair("back", &format!("/shows/{}?tab=feed", show.id))
            .append_pair("change", &serde_json::to_string(&change).unwrap())
            .finish();
        assert_eq!(
            request(
                &state,
                "POST",
                "/settings/sharing/tunnel/dismiss-change",
                &form
            )
            .await
            .0,
            StatusCode::SEE_OTHER
        );
        assert!(state.address_change().is_none());
        state.tunnel.shutdown().await;
    }

    #[test]
    fn status_lines_follow_network_state() {
        use crate::services::sharing::network::Mapping;
        for (mapping, message, manual) in [
            (Mapping::Mapped, "Đã tự mở cổng 443 trên router.", false),
            (Mapping::Direct, "Máy có IP công khai trực tiếp. Mở cổng 443 trên tường lửa của máy và chuyển về cổng 8443.", false),
            (Mapping::NoGateway, "Router không hỗ trợ hoặc đang tắt UPnP. Hãy mở cổng bằng tay theo hướng dẫn bên dưới.", true),
            (Mapping::PermanentOnly, "Router chỉ cho mở cổng vĩnh viễn nên Tube2Pod không tự mở. Hãy mở cổng bằng tay theo hướng dẫn bên dưới.", true),
            (Mapping::Conflict, "Cổng 443 trên router đã được một quy tắc khác dùng. Nếu bạn đã tự chuyển tiếp 443 về máy này, có thể bỏ qua thông báo này.", true),
            (Mapping::Failed("failure".into()), "Không tự mở được cổng trên router. Hãy mở cổng bằng tay theo hướng dẫn bên dưới.", true),
        ] { assert_eq!(super::mapping_message(&mapping, 8443), (message.into(), manual)); }
    }

    #[tokio::test]
    async fn configured_origin_shows_saved_direct_address_change() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), Some("https://custom.example")).await;
        settings::set(
            &state.pool,
            "sharing_address_change",
            r#"{"from":"https://old.example","to":"https://1.1.1.1","at":1}"#,
        )
        .await
        .unwrap();
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let (code, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("https://old.example"));
        assert!(html.contains("/settings/sharing/dismiss-change"));
    }

    #[tokio::test]
    async fn address_change_notice_until_dismissed() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        let change = crate::services::sharing::runtime::AddressChange {
            from: "https://old.example".into(),
            to: Some("https://1.1.1.1".into()),
            at: 1_700_000_000,
        };
        settings::set_many(
            &state.pool,
            &[(
                "sharing_address_change",
                &serde_json::to_string(&change).unwrap(),
            )],
        )
        .await
        .unwrap();
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let show = crate::db::shows::create(
            &state.pool,
            crate::db::shows::NewShow {
                title: "Test".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let path = format!("/shows/{}?tab=feed", show.id);
        let expected = format!("Địa chỉ đã đổi từ https://old.example sang https://1.1.1.1 lúc {}. Link cũ không còn dùng được, hãy gửi link mới cho người nghe.", chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap().with_timezone(&chrono::Local).format("%d/%m/%Y %H:%M"));
        for path in ["/settings/sharing", &path] {
            let (_, html) = request(&state, "GET", path, "").await;
            assert!(html.contains(&expected));
            assert!(html.contains(
                "name=\"change\" value=\"{&quot;from&quot;:&quot;https://old.example&quot;"
            ));
        }
        let send = |back: &str| {
            let state = state.clone();
            let back = back.to_owned();
            let change = change.clone();
            async move {
                let form = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("_csrf", CSRF)
                    .append_pair("back", &back)
                    .append_pair("change", &serde_json::to_string(&change).unwrap())
                    .finish();
                admin_router(state)
                    .oneshot(
                        Request::post("/settings/sharing/dismiss-change")
                            .header("host", "localhost")
                            .header("origin", "http://localhost")
                            .header("cookie", format!("t2p_csrf={CSRF}"))
                            .header("content-type", "application/x-www-form-urlencoded")
                            .body(Body::from(form))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
            }
        };
        let response = send(&path).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()["location"], path);
        for path in ["/settings/sharing", &path] {
            assert!(!request(&state, "GET", path, "").await.1.contains(&expected));
        }
        let response = send("https://evil.example").await;
        assert_eq!(response.headers()["location"], "/settings/sharing");
    }

    #[tokio::test]
    async fn rendered_network_states_and_bind_destination() {
        use crate::services::sharing::{
            network::{Discovery, FakeNetwork, Mapping},
            public_ip::NatState,
        };
        let cases = [
            (Mapping::Mapped, NatState::Public, "Đã tự mở cổng 443 trên router.", false),
            (Mapping::Existing, NatState::Public, "Router đã có quy tắc cổng 443 trỏ tới cổng chia sẻ; Tube2Pod không thay đổi quy tắc đó.", false),
            (Mapping::CleanupFailed, NatState::Unknown, "Không xác nhận được trạng thái hoặc việc dọn quy tắc cổng 443. Hãy kiểm tra các quy tắc chuyển tiếp trên router.", false),
            (Mapping::Direct, NatState::Public, "Máy có IP công khai trực tiếp. Mở cổng 443 trên tường lửa của máy và chuyển về cổng 0.", false),
            (Mapping::NoGateway, NatState::Cgnat, "Router không hỗ trợ hoặc đang tắt UPnP. Hãy mở cổng bằng tay theo hướng dẫn bên dưới.", true),
            (Mapping::PermanentOnly, NatState::PrivateWan, "Router chỉ cho mở cổng vĩnh viễn nên Tube2Pod không tự mở. Hãy mở cổng bằng tay theo hướng dẫn bên dưới.", true),
            (Mapping::Conflict, NatState::Mismatch { wan: [1,1,1,1].into(), seen: [9,9,9,9].into() }, "Cổng 443 trên router đã được một quy tắc khác dùng. Nếu bạn đã tự chuyển tiếp 443 về máy này, có thể bỏ qua thông báo này.", true),
            (Mapping::Failed("error".into()), NatState::Unknown, "Không tự mở được cổng trên router. Hãy mở cổng bằng tay theo hướng dẫn bên dưới.", true),
        ];
        for (mapping, nat, message, manual) in cases {
            for bind in ["127.0.0.1:0", "0.0.0.0:0"] {
                let dir = tempfile::tempdir().unwrap();
                let mut state = fixture(dir.path(), bind, None).await;
                state.sharing = Default::default();
                state.sharing.set_network(FakeNetwork::new(vec![Discovery {
                    ip: Some([1, 1, 1, 1].into()),
                    lan: Some([192, 168, 7, 9].into()),
                    mapping: mapping.clone(),
                    nat: nat.clone(),
                    ..Default::default()
                }]));
                state.sharing.enable(state.clone()).await.unwrap();
                let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
                assert!(html.contains(message), "{mapping:?}: {html}");
                assert_eq!(html.contains("Mở cổng trên router"), manual);
                if manual {
                    let expected = if bind.starts_with("127") {
                        "127.0.0.1:0"
                    } else {
                        "192.168.7.9:0"
                    };
                    assert!(html.contains(expected), "expected {expected}: {html}");
                }
                let nat_message = match nat { NatState::Cgnat | NatState::PrivateWan => Some("Router không có IP công khai (có thể nhà mạng dùng CGNAT hoặc có hai lớp NAT). Người ngoài có thể không vào được; hãy hỏi nhà mạng về IPv4 công khai."), NatState::Mismatch { .. } => Some("IP router báo khác với IP Internet nhìn thấy. Nếu máy đang dùng VPN, có thể bỏ qua."), _ => None };
                if let Some(message) = nat_message {
                    assert!(html.contains(message));
                }
                state.sharing.shutdown().await;
            }
        }
    }

    #[tokio::test]
    async fn first_enable_retains_discovered_network_status() {
        use crate::services::sharing::network::{Discovery, FakeNetwork, Mapping};
        let dir = tempfile::tempdir().unwrap();
        let mut state = fixture(dir.path(), "127.0.0.1:0", None).await;
        state.sharing = Default::default();
        state.sharing.set_network(FakeNetwork::new(vec![Discovery {
            ip: Some([1, 1, 1, 1].into()),
            mapping: Mapping::NoGateway,
            lan: Some([192, 168, 7, 9].into()),
            ..Default::default()
        }]));
        state.sharing.enable(state.clone()).await.unwrap();
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(html.contains(
            "Router không hỗ trợ hoặc đang tắt UPnP. Hãy mở cổng bằng tay theo hướng dẫn bên dưới."
        ));
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn stale_dismissal_preserves_new_notice_and_malformed_redirect_falls_back() {
        use crate::services::sharing::runtime::AddressChange;
        let dir = tempfile::tempdir().unwrap();
        let mut state = app(dir.path(), None).await;
        let old = AddressChange {
            from: "https://old.example".into(),
            to: None,
            at: 1_700_000_000,
        };
        settings::set_many(
            &state.pool,
            &[(
                "sharing_address_change",
                &serde_json::to_string(&old).unwrap(),
            )],
        )
        .await
        .unwrap();
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        let upgrade = "Địa chỉ cũ https://old.example không còn dùng. Bấm Bật chia sẻ để nhận link mới, rồi gửi link mới cho người nghe. Có thể xoá tên miền phụ trong tài khoản Duck DNS.";
        assert!(html.contains(upgrade));
        let show = crate::db::shows::create(
            &state.pool,
            crate::db::shows::NewShow {
                title: "Test".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let (_, feed) = request(&state, "GET", &format!("/shows/{}?tab=feed", show.id), "").await;
        assert!(feed.contains(upgrade));
        let newer = AddressChange {
            from: "https://1.1.1.1".into(),
            to: Some("https://9.9.9.9".into()),
            at: 1_700_000_001,
        };
        settings::set_many(
            &state.pool,
            &[(
                "sharing_address_change",
                &serde_json::to_string(&newer).unwrap(),
            )],
        )
        .await
        .unwrap();
        state.sharing = Default::default();
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let stale_form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("_csrf", CSRF)
            .append_pair("back", "/settings/sharing")
            .append_pair("change", &serde_json::to_string(&old).unwrap())
            .finish();
        assert_eq!(
            request(
                &state,
                "POST",
                "/settings/sharing/dismiss-change",
                &stale_form
            )
            .await
            .0,
            StatusCode::SEE_OTHER
        );
        assert_eq!(state.sharing.status().change, Some(newer.clone()));
        assert_eq!(
            settings::get(&state.pool, "sharing_address_change")
                .await
                .unwrap()
                .unwrap(),
            serde_json::to_string(&newer).unwrap()
        );
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("_csrf", CSRF)
            .append_pair("back", "/shows/1\u{7f}")
            .append_pair("change", &serde_json::to_string(&old).unwrap())
            .finish();
        let res = admin_router(state.clone())
            .oneshot(
                Request::post("/settings/sharing/dismiss-change")
                    .header("host", "localhost")
                    .header("origin", "http://localhost")
                    .header("cookie", format!("t2p_csrf={CSRF}"))
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(form))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()["location"], "/settings/sharing");
        assert_eq!(state.sharing.status().change, Some(newer));
    }

    #[tokio::test]
    async fn enable_requires_csrf() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        for path in ["enable", "disable", "forget", "recheck"] {
            let (code, _) = request(&state, "POST", &format!("/settings/sharing/{path}"), "").await;
            assert_eq!(code, StatusCode::FORBIDDEN, "{path}");
        }
        assert!(settings::get(&state.pool, "sharing_enabled")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn enable_renders_ip_and_forget_removes_saved_sharing() {
        let dir = tempfile::tempdir().unwrap();
        let state = app(dir.path(), None).await;
        let (code, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Tube2Pod sẽ mở cổng 443 trên router và công khai feed, file MP3 và ảnh bìa qua IP nhà bạn"));
        assert!(!html.contains("name=\"subdomain\""));
        assert!(!html.contains("name=\"token\""));
        assert_eq!(enable(&state).await, StatusCode::SEE_OTHER);
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(!html.contains(TOKEN));
        assert!(html.contains("https://1.1.1.1"));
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
            tunnel: Default::default(),
            ..state
        };
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let (_, html) = request(&state, "GET", "/settings/sharing", "").await;
        assert!(!html.contains(TOKEN));
        assert!(html.contains("data-confirm"));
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
        assert!(settings::get(&state.pool, "sharing_public_ip")
            .await
            .unwrap()
            .is_none());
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
            &[("sharing_enabled", "1"), ("sharing_public_ip", "1.1.1.1")],
        )
        .await
        .unwrap();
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
