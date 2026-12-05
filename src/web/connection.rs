use crate::{
    db::{self, devices},
    device::{identity::Identity, lan},
    error::AppResult,
    state::AppState,
    web::csrf::{self, CsrfToken},
};
use askama::Template;
use axum::response::Html;
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    Extension, Form, Json,
};
use serde::{Deserialize, Serialize};

#[derive(sqlx::FromRow)]
struct Device {
    id: String,
    label: String,
    revoked: bool,
}

#[derive(Template)]
#[template(path = "connection.html")]
struct ConnectionTemplate {
    csrf: String,
    public_base_url: String,
    devices: Vec<Device>,
    remote_enabled: bool,
    remote_available: bool,
}

pub async fn index(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
) -> AppResult<Html<String>> {
    let devices =
        sqlx::query_as::<_, Device>("SELECT id, label, revoked FROM devices ORDER BY rowid DESC")
            .fetch_all(&state.pool)
            .await?;
    Ok(Html(
        ConnectionTemplate {
            csrf: token.0,
            public_base_url: state
                .cfg
                .public_base_url
                .as_ref()
                .map(|url| url.as_str().trim_end_matches('/').to_string())
                .unwrap_or_default(),
            devices,
            remote_enabled: state.relay.enabled(),
            remote_available: state.relay.available(),
        }
        .render()?,
    ))
}

#[derive(Deserialize)]
pub struct RemoteForm {
    _csrf: String,
    enabled: bool,
}
pub async fn remote(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<RemoteForm>,
) -> AppResult<axum::response::Redirect> {
    csrf::verify(&token, &headers, &form._csrf)?;
    state.relay.set_enabled(form.enabled).await?;
    Ok(axum::response::Redirect::to("/connection"))
}

#[derive(Serialize)]
pub struct PairEnvelopeV1 {
    version: u8,
    server_id: String,
    lan_uri: String,
    server_key: String,
    ticket: String,
    expires_at: i64,
}
#[derive(Deserialize)]
pub struct CsrfForm {
    _csrf: String,
}
#[derive(Deserialize)]
pub struct TicketStatusForm {
    _csrf: String,
    ticket: String,
}
#[derive(Deserialize)]
pub struct RenameForm {
    _csrf: String,
    label: String,
}
pub async fn ticket(
    State(state): State<AppState>,
    Extension(identity): Extension<Identity>,
    Extension(bind): Extension<std::net::SocketAddr>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> AppResult<Json<PairEnvelopeV1>> {
    csrf::verify(&token, &headers, &form._csrf)?;
    let ip = if bind.ip().is_unspecified() {
        lan::address().map_err(crate::error::AppError::Internal)?
    } else {
        bind.ip()
    };
    let (ticket, expires_at) = devices::issue(&state.pool, db::now_ts()).await?;
    Ok(Json(PairEnvelopeV1 {
        version: 1,
        server_id: identity.server_id,
        lan_uri: format!("https://{}", std::net::SocketAddr::new(ip, bind.port())),
        server_key: identity.server_key,
        ticket,
        expires_at,
    }))
}
pub async fn ticket_status(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<TicketStatusForm>,
) -> AppResult<Json<serde_json::Value>> {
    csrf::verify(&token, &headers, &form._csrf)?;
    let row: Option<(String, i64)> =
        sqlx::query_as("SELECT state, expires_at FROM pair_tickets WHERE ticket = ?")
            .bind(form.ticket)
            .fetch_optional(&state.pool)
            .await?;
    let status = match row {
        Some((state, _)) if state == "used" => "used",
        Some((state, expires)) if state == "pending" && expires > db::now_ts() => "pending",
        _ => "expired",
    };
    Ok(Json(serde_json::json!({"status": status})))
}

pub async fn rename(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<RenameForm>,
) -> AppResult<Json<serde_json::Value>> {
    csrf::verify(&token, &headers, &form._csrf)?;
    devices::rename(&state.pool, &id, &form.label).await?;
    Ok(Json(serde_json::json!({"ok":true})))
}
pub async fn revoke(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> AppResult<Json<serde_json::Value>> {
    csrf::verify(&token, &headers, &form._csrf)?;
    let _guard = crate::services::notify::DEVICE_CHANNEL_LOCK.lock().await;
    devices::revoke(&state.pool, &id).await?;
    // Sends check the live device row under this lock even if the file remains.
    if let Err(error) = crate::services::notify::remove_channel(&state.cfg.data_dir, &id) {
        tracing::warn!(kind = ?error.kind(), "could not remove revoked device's notification channel");
    }
    Ok(Json(serde_json::json!({"ok":true})))
}

#[cfg(test)]
mod tests {
    use crate::{
        services::{notify, sharing::runtime::tests::fixture},
        web::owner_connection_router,
    };
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn failed_channel_deletion_does_not_prevent_credential_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        sqlx::query(
            "INSERT INTO devices (id, label, credential) VALUES ('phone', 'Phone', 'credential')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        notify::channel_for(dir.path(), "phone").unwrap();
        let channel = dir.path().join("notify/phone.json");
        let backup = dir.path().join("channel-backup");
        std::fs::rename(&channel, &backup).unwrap();
        std::fs::create_dir(&channel).unwrap();
        let identity = crate::device::identity::Identity {
            server_id: "server".into(),
            server_key: "key".into(),
            cert: Default::default(),
            key: Default::default(),
        };
        let router = owner_connection_router(
            state.clone(),
            identity,
            "127.0.0.1:8403".parse().unwrap(),
            url::Url::parse("http://localhost:8402").unwrap(),
        );
        let csrf = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let make_request = || {
            Request::post("/connection/devices/phone/revoke")
                .header("host", "localhost:8402")
                .header("cookie", format!("t2p_csrf={csrf}"))
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("_csrf={csrf}")))
                .unwrap()
        };
        assert!(!state.tunnel.status().enabled);
        assert!(crate::db::devices::authorized(&state.pool, "credential")
            .await
            .unwrap());
        let response = router.clone().oneshot(make_request()).await.unwrap();
        assert!(
            !crate::db::devices::authorized(&state.pool, "credential")
                .await
                .unwrap(),
            "notification cleanup failure must not leave a revoked credential usable"
        );
        assert_eq!(response.status(), StatusCode::OK);
        assert!(channel.is_dir());
        std::fs::remove_dir(&channel).unwrap();
        std::fs::rename(&backup, &channel).unwrap();
        assert_eq!(
            router.oneshot(make_request()).await.unwrap().status(),
            StatusCode::OK
        );
        assert!(!crate::db::devices::authorized(&state.pool, "credential")
            .await
            .unwrap());
        assert!(notify::channels(dir.path()).unwrap().is_empty());
    }

    #[tokio::test]
    async fn revoking_device_removes_notify_channel() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        sqlx::query(
            "INSERT INTO devices (id, label, credential) VALUES ('phone', 'Phone', 'credential')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        notify::channel_for(dir.path(), "phone").unwrap();
        let csrf = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let identity = crate::device::identity::Identity {
            server_id: "server".into(),
            server_key: "key".into(),
            cert: Default::default(),
            key: Default::default(),
        };
        let res = owner_connection_router(
            state.clone(),
            identity,
            "127.0.0.1:8403".parse().unwrap(),
            url::Url::parse("http://localhost:8402").unwrap(),
        )
        .oneshot(
            Request::post("/connection/devices/phone/revoke")
                .header("host", "localhost:8402")
                .header("cookie", format!("t2p_csrf={csrf}"))
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("_csrf={csrf}")))
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(notify::channels(dir.path()).unwrap().is_empty());
    }
}
