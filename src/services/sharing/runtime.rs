use super::{
    duckdns, store,
    tls::{self, CertEvent, CertFailure},
};
use crate::{
    db::{now_ts, settings},
    error::{AppError, AppResult},
    state::AppState,
    web::public::public_router,
};
use axum::{
    extract::Request,
    http::{header, StatusCode, Version},
    middleware::{self, Next},
    response::IntoResponse,
    Router,
};
use axum_server::Handle;
use sqlx::{Executor, Sqlite, SqlitePool};
use std::{
    io,
    net::{SocketAddr, TcpListener},
    path::Path,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    sync::{mpsc, Mutex, Notify, OwnedMutexGuard},
    task::JoinHandle,
    time::Instant,
};
use url::Url;

pub use super::tls::retry_delay;

const ENABLED: &str = "sharing_enabled";
const SUBDOMAIN: &str = "sharing_subdomain";
const VERIFIED: &str = "sharing_verified_at";
const EXPIRY: &str = "sharing_cert_not_after";
const FAILURES: &str = "sharing_cert_failures";
const RETRY_AT: &str = "sharing_retry_at";
const DNS_INTERVAL: Duration = Duration::from_secs(300);

#[derive(Clone, Default)]
pub struct Status {
    pub enabled: bool,
    pub domain: Option<String>,
    pub dns: DnsState,
    pub cert: CertState,
    pub port_in_use: bool,
}

#[derive(Clone, Default)]
pub enum DnsState {
    #[default]
    Unknown,
    Updated {
        at: i64,
    },
    Failed(String),
}

#[derive(Clone, Default)]
pub enum CertState {
    #[default]
    Pending,
    Verified {
        at: i64,
        not_after: i64,
    },
    Failed {
        kind: CertFailure,
        retry_at: i64,
    },
}

#[derive(Default)]
struct Metadata {
    status: Status,
    verified_at: i64,
    failures: u32,
    retry_at: i64,
}

#[derive(Default)]
pub struct Runtime {
    meta: RwLock<Metadata>,
    // Serialize settings and worker lifecycle changes, not status reads.
    workers: Arc<Mutex<Option<Workers>>>,
    // Pause certificate writes during reconfiguration. Once committed, the
    // retiring worker can still record failures, but not proof for the old domain.
    accept_certificates: Mutex<bool>,
}

struct Workers {
    dns: JoinHandle<()>,
    recheck_dns: Arc<Notify>,
    https: Option<(Handle<SocketAddr>, JoinHandle<()>)>,
}

impl Runtime {
    pub fn public_origin(&self) -> Option<Url> {
        let meta = self.meta.read().unwrap();
        let domain = meta
            .status
            .domain
            .as_deref()
            .filter(|_| meta.status.enabled)?;
        Url::parse(&format!("https://{domain}")).ok()
    }

    pub fn status(&self) -> Status {
        self.meta.read().unwrap().status.clone()
    }

    pub async fn start_if_enabled(self: &Arc<Self>, state: AppState) -> AppResult<()> {
        let mut workers = self.workers.lock().await;
        if state.cfg.public_base_url.is_some()
            || workers.is_some()
            || settings::get(&state.pool, ENABLED).await?.as_deref() != Some("1")
        {
            return Ok(());
        }
        let Some(subdomain) = settings::get(&state.pool, SUBDOMAIN)
            .await?
            .and_then(|name| duckdns::normalize_subdomain(&name).ok())
        else {
            return Ok(());
        };
        let token =
            store::load_token(&state.cfg.data_dir).filter(|token| duckdns::valid_token(token));
        let client = dns_client()?;
        let metadata = read_metadata(&state.pool, &subdomain).await?;
        *workers = Some(
            self.start(&state, subdomain, token, false, client, metadata)
                .await,
        );
        Ok(())
    }

    pub async fn enable(
        self: &Arc<Self>,
        state: AppState,
        subdomain: String,
        token: String,
    ) -> AppResult<()> {
        if state.cfg.public_base_url.is_some() {
            return Err(AppError::Conflict("Đang dùng địa chỉ cấu hình sẵn.".into()));
        }
        let subdomain = duckdns::normalize_subdomain(&subdomain)
            .map_err(|message| AppError::BadRequest(message.into()))?;
        if !duckdns::valid_token(&token) {
            return Err(AppError::BadRequest("Token Duck DNS không hợp lệ.".into()));
        }
        let client = dns_client()?;
        let workers = self.workers.clone().lock_owned().await;
        let runtime = self.clone();
        // Once accepted, finish the settings and worker transition even if the caller disconnects.
        tokio::spawn(async move {
            runtime
                .enable_locked(state, subdomain, token, client, workers)
                .await
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    async fn enable_locked(
        self: &Arc<Self>,
        state: AppState,
        subdomain: String,
        token: String,
        client: reqwest::Client,
        mut workers: OwnedMutexGuard<Option<Workers>>,
    ) -> AppResult<()> {
        let mut accept_certificates = self.accept_certificates.lock().await;
        let mut tx = state.pool.begin().await?;
        let old: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
            .bind(SUBDOMAIN)
            .fetch_optional(&mut *tx)
            .await?;
        // Verification is specific to the hostname; the rate limit is not.
        let same_domain = old.as_deref() == Some(subdomain.as_str());
        if !same_domain {
            sqlx::query("DELETE FROM settings WHERE key IN (?1, ?2)")
                .bind(VERIFIED)
                .bind(EXPIRY)
                .execute(&mut *tx)
                .await?;
        }
        settings::set_many_in_tx(&mut tx, &[(ENABLED, "1"), (SUBDOMAIN, &subdomain)]).await?;
        let mut metadata = read_metadata(&mut *tx, &subdomain).await?;
        let backup = store::replace_token(&state.cfg.data_dir, &token)?;
        if let Err(error) = tx.commit().await {
            store::restore_token(&state.cfg.data_dir, backup).map_err(|rollback| {
                anyhow::anyhow!("Không lưu được cấu hình chia sẻ ({error}) và không khôi phục được token Duck DNS ({rollback}).")
            })?;
            return Err(error.into());
        }
        drop(backup);
        *accept_certificates = same_domain;
        drop(accept_certificates);
        let had_workers = workers.is_some();
        Self::stop_workers(&mut workers).await;
        if had_workers {
            // Use the final state after the event queue is drained. A same-domain
            // issuance can clear an earlier backoff, so do not take the maximum.
            let retired = self.meta.read().unwrap();
            metadata.failures = retired.failures;
            metadata.retry_at = retired.retry_at;
            if same_domain {
                metadata.verified_at = retired.verified_at;
                metadata.status.cert = retired.status.cert.clone();
            } else if metadata.retry_at > now_ts() {
                metadata.status.cert = retry_status(metadata.retry_at);
            }
        }
        *workers = Some(
            self.start(&state, subdomain, Some(token), true, client, metadata)
                .await,
        );
        Ok(())
    }

    async fn start(
        self: &Arc<Self>,
        state: &AppState,
        subdomain: String,
        token: Option<String>,
        update_now: bool,
        client: reqwest::Client,
        metadata: Metadata,
    ) -> Workers {
        let domain = metadata
            .status
            .domain
            .clone()
            .expect("sharing domain set at startup");
        *self.meta.write().unwrap() = metadata;
        let endpoint = state.cfg.duckdns_update_url.clone();
        let mut dns_delay = Duration::ZERO;
        if update_now {
            dns_delay = self
                .update_dns(&client, &endpoint, &subdomain, token.as_deref())
                .await;
        }
        let recheck_dns = Arc::new(Notify::new());
        let notify = recheck_dns.clone();
        let runtime = self.clone();
        let dns = tokio::spawn(async move {
            loop {
                if !dns_delay.is_zero() {
                    tokio::select! {
                        _ = tokio::time::sleep(dns_delay) => {},
                        _ = notify.notified() => {},
                    }
                }
                dns_delay = runtime
                    .update_dns(&client, &endpoint, &subdomain, token.as_deref())
                    .await;
            }
        });
        *self.accept_certificates.lock().await = true;
        let https = self.start_https(state, domain);
        Workers {
            dns,
            recheck_dns,
            https,
        }
    }

    async fn update_dns(
        &self,
        client: &reqwest::Client,
        endpoint: &Url,
        subdomain: &str,
        token: Option<&str>,
    ) -> Duration {
        use duckdns::DnsError;
        let (dns, interval) = match token {
            None => (
                DnsState::Failed("Chưa có token Duck DNS hợp lệ.".into()),
                DNS_INTERVAL,
            ),
            Some(token) => match duckdns::update(client, endpoint, subdomain, token).await {
                Ok(()) => (DnsState::Updated { at: now_ts() }, DNS_INTERVAL),
                Err(error) => {
                    // Retry transient network errors sooner, but never in a tight loop.
                    let delay = if matches!(error, DnsError::Network(_)) {
                        Duration::from_secs(60)
                    } else {
                        DNS_INTERVAL
                    };
                    (DnsState::Failed(error.to_string()), delay)
                }
            },
        };
        self.meta.write().unwrap().status.dns = dns;
        interval
    }

    fn start_https(
        self: &Arc<Self>,
        state: &AppState,
        domain: String,
    ) -> Option<(Handle<SocketAddr>, JoinHandle<()>)> {
        let listener = TcpListener::bind(state.cfg.bind_sharing).and_then(|listener| {
            listener.set_nonblocking(true)?;
            Ok(listener)
        });
        let listener = match listener {
            Ok(listener) => listener,
            Err(error) => {
                let busy = error.kind() == io::ErrorKind::AddrInUse;
                self.meta.write().unwrap().status.port_in_use = busy;
                if !busy {
                    tracing::warn!(%error, "Không mở được cổng chia sẻ HTTPS.");
                    self.listener_failed();
                }
                return None;
            }
        };
        self.meta.write().unwrap().status.port_in_use = false;
        let handle = Handle::new();
        let (tx, mut rx) = mpsc::channel(4);
        let (retry_at, failures) = {
            let meta = self.meta.read().unwrap();
            (meta.retry_at, meta.failures)
        };
        let start_after = Instant::now() + remaining(retry_at).min(Duration::from_secs(21_600));
        let server = tls::serve_https_listener(
            domain.clone(),
            state.cfg.data_dir.join("sharing/acme"),
            state.cfg.acme_directory.clone(),
            tls::Listener {
                socket: listener,
                handle: handle.clone(),
                start_after,
                failures,
            },
            sharing_router(state.clone(), domain),
            tx,
        );
        let runtime = self.clone();
        let pool = state.pool.clone();
        let worker = tokio::spawn(async move {
            tokio::pin!(server);
            let outcome = loop {
                tokio::select! {
                    biased;
                    Some(event) = rx.recv() => runtime.record_cert_event(&pool, event).await,
                    result = &mut server => break result,
                }
            };
            while let Ok(event) = rx.try_recv() {
                runtime.record_cert_event(&pool, event).await;
            }
            if let Err(error) = outcome {
                tracing::warn!(%error, "Không chạy được máy chủ chia sẻ HTTPS.");
                runtime.listener_failed();
            }
        });
        Some((handle, worker))
    }

    fn listener_failed(&self) {
        let mut meta = self.meta.write().unwrap();
        meta.status.cert = CertState::Failed {
            kind: CertFailure::Other("Không mở được kết nối HTTPS.".into()),
            retry_at: meta.retry_at,
        };
    }

    async fn record_cert_event(&self, pool: &SqlitePool, event: CertEvent) {
        let accepting = self.accept_certificates.lock().await;
        if !*accepting && !matches!(&event, CertEvent::Failed { .. }) {
            return;
        }
        if let Err(error) = self.apply_cert_event(pool, event).await {
            tracing::error!(%error, "Không lưu được trạng thái chứng chỉ HTTPS.");
        }
    }

    async fn apply_cert_event(&self, pool: &SqlitePool, event: CertEvent) -> AppResult<()> {
        let (verified, expiry, retry) = {
            let mut meta = self.meta.write().unwrap();
            match event {
                CertEvent::Failed { kind } => {
                    meta.failures = meta.failures.saturating_add(1);
                    meta.retry_at = now_ts() + retry_delay(meta.failures).as_secs() as i64;
                    meta.status.cert = CertState::Failed {
                        kind,
                        retry_at: meta.retry_at,
                    };
                    (None, None, Some((meta.failures, meta.retry_at)))
                }
                CertEvent::Issued {
                    not_after,
                    fresh_validation,
                } => {
                    if fresh_validation {
                        meta.verified_at = now_ts();
                    }
                    meta.failures = 0;
                    meta.retry_at = 0;
                    meta.status.cert = cert_status(meta.verified_at, not_after);
                    (
                        fresh_validation.then_some(meta.verified_at),
                        Some(not_after),
                        Some((0, 0)),
                    )
                }
                CertEvent::Restored { not_after } => {
                    if meta.verified_at > 0 || meta.retry_at <= now_ts() {
                        meta.status.cert = cert_status(meta.verified_at, not_after);
                    }
                    (None, Some(not_after), None)
                }
            }
        };
        let verified = verified.map(|value| value.to_string());
        let expiry = expiry.map(|value| value.to_string());
        let retry = retry.map(|(failures, at)| (failures.to_string(), at.to_string()));
        let mut pairs = Vec::new();
        if let Some(verified) = &verified {
            pairs.push((VERIFIED, verified.as_str()));
        }
        if let Some(expiry) = &expiry {
            pairs.push((EXPIRY, expiry.as_str()));
        }
        if let Some((failures, at)) = &retry {
            pairs.extend([(FAILURES, failures.as_str()), (RETRY_AT, at.as_str())]);
        }
        settings::set_many(pool, &pairs).await
    }

    pub async fn recheck(self: &Arc<Self>, state: AppState) -> Result<(), Duration> {
        let mut guard = self.workers.lock().await;
        if let Some(workers) = guard.as_ref() {
            workers.recheck_dns.notify_one();
        }
        let wait = remaining(self.meta.read().unwrap().retry_at);
        if !wait.is_zero() {
            return Err(wait);
        }
        if let Some(workers) = guard.as_mut() {
            if workers
                .https
                .as_ref()
                .is_none_or(|(_, task)| task.is_finished())
            {
                if let Some(domain) = self.status().domain {
                    workers.https = self.start_https(&state, domain);
                }
            }
            // A live certificate worker already retries at the deadline and renews valid certs.
        }
        Ok(())
    }

    pub async fn disable(&self, pool: &SqlitePool) -> AppResult<()> {
        let mut workers = self.workers.lock().await;
        settings::set_many(pool, &[(ENABLED, "0")]).await?;
        Self::stop_workers(&mut workers).await;
        self.meta.write().unwrap().status.enabled = false;
        Ok(())
    }

    pub async fn forget(&self, pool: &SqlitePool, data_dir: &Path) -> AppResult<()> {
        let mut workers = self.workers.lock().await;
        settings::set_many(pool, &[(ENABLED, "0")]).await?;
        Self::stop_workers(&mut workers).await;
        *self.meta.write().unwrap() = Metadata::default();
        store::forget(data_dir)?;
        sqlx::query("DELETE FROM settings WHERE key IN (?1, ?2, ?3, ?4, ?5, ?6)")
            .bind(ENABLED)
            .bind(SUBDOMAIN)
            .bind(VERIFIED)
            .bind(EXPIRY)
            .bind(FAILURES)
            .bind(RETRY_AT)
            .execute(pool)
            .await?;
        Ok(())
    }

    /// Stop work for process shutdown without changing the user's preference.
    pub async fn shutdown(&self) {
        Self::stop_workers(&mut *self.workers.lock().await).await;
    }

    async fn stop_workers(workers: &mut Option<Workers>) {
        if let Some(workers) = workers.take() {
            workers.dns.abort();
            if let Some((handle, task)) = workers.https {
                handle.shutdown();
                let _ = task.await;
            }
            let _ = workers.dns.await;
        }
    }
}

fn dns_client() -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connection_verbose(false)
        .build()
        .map_err(|_| anyhow::anyhow!("Không tạo được kết nối Duck DNS.").into())
}

async fn read_metadata<'e>(
    db: impl Executor<'e, Database = Sqlite>,
    subdomain: &str,
) -> AppResult<Metadata> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM settings WHERE key IN (?1, ?2, ?3, ?4)")
            .bind(VERIFIED)
            .bind(EXPIRY)
            .bind(FAILURES)
            .bind(RETRY_AT)
            .fetch_all(db)
            .await?;
    let read = |key| {
        rows.iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.parse::<i64>().ok())
            .unwrap_or(0)
    };
    let verified_at = read(VERIFIED);
    let retry_at = read(RETRY_AT);
    let cert = if verified_at <= 0 && retry_at > now_ts() {
        retry_status(retry_at)
    } else {
        cert_status(verified_at, read(EXPIRY))
    };
    Ok(Metadata {
        status: Status {
            enabled: true,
            domain: Some(format!("{subdomain}.duckdns.org")),
            cert,
            ..Status::default()
        },
        verified_at,
        failures: read(FAILURES).clamp(0, i64::from(u32::MAX)) as u32,
        retry_at,
    })
}

fn retry_status(retry_at: i64) -> CertState {
    CertState::Failed {
        kind: CertFailure::Other("Chưa cấp được chứng chỉ HTTPS.".into()),
        retry_at,
    }
}

fn remaining(at: i64) -> Duration {
    Duration::from_secs(at.saturating_sub(now_ts()).max(0) as u64)
}

fn cert_status(at: i64, not_after: i64) -> CertState {
    if at > 0 {
        CertState::Verified { at, not_after }
    } else {
        CertState::Pending
    }
}

pub fn sharing_router(state: AppState, domain: String) -> Router {
    let with_port = format!("{domain}:443");
    public_router(state).layer(middleware::from_fn(move |request: Request, next: Next| {
        let matched = |value: &str| {
            value.eq_ignore_ascii_case(&domain) || value.eq_ignore_ascii_case(&with_port)
        };
        let mut hosts = request.headers().get_all(header::HOST).iter();
        let host = hosts.next();
        let authority = request.uri().authority();
        let valid = hosts.next().is_none()
            && authority.is_none_or(|value| matched(value.as_str()))
            && match host {
                Some(value) => value.to_str().is_ok_and(matched),
                None => request.version() == Version::HTTP_2 && authority.is_some(),
            };
        async move {
            if valid {
                next.run(request).await
            } else {
                StatusCode::NOT_FOUND.into_response()
            }
        }
    }))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::{body::Body, http::Request, routing::get};
    use tower::ServiceExt;

    const TOKEN: &str = "11111111-2222-3333-4444-555555555555";

    pub(crate) async fn fixture(dir: &Path, bind: &str, origin: Option<&str>) -> AppState {
        let dns = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/update", dns.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(dns, Router::new().route("/update", get(|| async { "OK" })))
                .await
                .unwrap();
        });
        let cfg = crate::config::Config::from_lookup(|key| match key {
            "DATA_DIR" => Some(dir.to_string_lossy().into_owned()),
            "BIND_SHARING" => Some(bind.into()),
            "DUCKDNS_UPDATE_URL" => Some(endpoint.clone()),
            // A non-HTTP URL is rejected locally; the test never contacts a CA.
            "ACME_DIRECTORY" => Some(format!("file://{}/absent", dir.display())),
            "PUBLIC_BASE_URL" => origin.map(str::to_owned),
            _ => None,
        })
        .unwrap();
        AppState {
            pool: crate::db::test_pool().await,
            cfg: Arc::new(cfg),
            notify: Default::default(),
            relay: Default::default(),
            sharing: Default::default(),
        }
    }

    async fn seed(state: &AppState, extra: &[(&str, &str)]) {
        store::save_token(&state.cfg.data_dir, TOKEN).unwrap();
        settings::set_many(
            &state.pool,
            &[("sharing_enabled", "1"), ("sharing_subdomain", "mypod")],
        )
        .await
        .unwrap();
        settings::set_many(&state.pool, extra).await.unwrap();
    }

    #[test]
    fn retry_delay_doubles_and_caps_at_six_hours() {
        for (failures, minutes) in [
            (1, 15),
            (2, 30),
            (3, 60),
            (4, 120),
            (5, 240),
            (6, 360),
            (9, 360),
        ] {
            assert_eq!(retry_delay(failures), Duration::from_secs(minutes * 60));
        }
    }

    #[tokio::test]
    async fn sharing_router_only_serves_public_routes() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let router = sharing_router(state, "mypod.duckdns.org".into());
        for (path, host, status) in [
            ("/settings", "mypod.duckdns.org", 404),
            ("/shows", "mypod.duckdns.org", 404),
            ("/uninstall", "mypod.duckdns.org", 404),
            ("/api/queue", "mypod.duckdns.org", 404),
            ("/v1/shows", "mypod.duckdns.org", 404),
            ("/connection", "mypod.duckdns.org", 404),
            ("/healthz", "mypod.duckdns.org", 200),
            ("/healthz", "MYPOD.duckdns.org:443", 200),
            ("/healthz", "mypod.duckdns.org:80", 404),
            ("/healthz", "evil.example", 404),
            ("/healthz", "", 404),
        ] {
            let request = Request::builder()
                .uri(path)
                .header("host", host)
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                router
                    .clone()
                    .oneshot(request)
                    .await
                    .unwrap()
                    .status()
                    .as_u16(),
                status,
                "{path} {host}"
            );
        }
        let req = Request::builder()
            .version(axum::http::Version::HTTP_2)
            .uri("https://mypod.duckdns.org/healthz")
            .body(Body::empty())
            .unwrap();
        assert_eq!(router.oneshot(req).await.unwrap().status(), 200);
    }

    #[tokio::test]
    async fn recheck_respects_retry_window() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let deadline = now_ts() + 600;
        state.sharing.meta.write().unwrap().retry_at = deadline;
        state.sharing.meta.write().unwrap().status.cert = CertState::Failed {
            kind: CertFailure::Unreachable,
            retry_at: deadline,
        };
        for _ in 0..5 {
            assert!(
                state.sharing.recheck(state.clone()).await.unwrap_err() > Duration::from_secs(0)
            );
        }
    }

    #[tokio::test]
    async fn port_in_use_is_reported_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let state = fixture(dir.path(), &addr.to_string(), None).await;
        state
            .sharing
            .enable(state.clone(), "mypod".into(), TOKEN.into())
            .await
            .unwrap();
        let status = state.sharing.status();
        assert!(status.port_in_use);
        assert!(matches!(status.dns, DnsState::Updated { .. }));
        state.sharing.forget(&state.pool, dir.path()).await.unwrap();
        assert!(!dir.path().join("sharing").exists());
        assert!(!state.sharing.status().enabled);
        assert!(state.sharing.public_origin().is_none());
    }

    #[tokio::test]
    async fn failed_enable_keeps_token_and_running_listener() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let deadline = (now_ts() + 3600).to_string();
        seed(&state, &[(RETRY_AT, &deadline)]).await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let listener = state
            .sharing
            .workers
            .lock()
            .await
            .as_ref()
            .unwrap()
            .https
            .as_ref()
            .unwrap()
            .0
            .clone();
        let addr = tokio::time::timeout(Duration::from_secs(2), listener.listening())
            .await
            .unwrap()
            .unwrap();

        // The statement succeeds, but the deferred foreign key rejects COMMIT.
        sqlx::raw_sql(
            "PRAGMA foreign_keys = ON;
            CREATE TABLE parent (id INTEGER PRIMARY KEY);
            CREATE TABLE child (id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
            CREATE TRIGGER reject_replacement AFTER UPDATE ON settings
            WHEN NEW.key = 'sharing_subdomain' AND NEW.value = 'otherpod'
            BEGIN INSERT INTO child VALUES (1); END;",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        let result = state
            .sharing
            .enable(
                state.clone(),
                "otherpod".into(),
                "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into(),
            )
            .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("FOREIGN KEY constraint failed"));
        let saved_domain = settings::get(&state.pool, SUBDOMAIN).await.unwrap();
        let saved_token = store::load_token(dir.path());
        let listener_alive = tokio::net::TcpStream::connect(addr).await.is_ok();
        let origin = state.sharing.public_origin().unwrap();
        state.sharing.shutdown().await;
        assert_eq!(saved_domain.as_deref(), Some("mypod"));
        assert!(
            saved_token.as_deref() == Some(TOKEN),
            "failed enable replaced the saved token"
        );
        assert!(
            listener_alive,
            "failed enable stopped the previous listener"
        );
        assert_eq!(origin.as_str(), "https://mypod.duckdns.org/");
    }

    #[tokio::test]
    async fn cancelled_enable_finishes_after_dns_returns() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let dns = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        Arc::make_mut(&mut state.cfg).duckdns_update_url =
            format!("http://{}/update", dns.local_addr().unwrap())
                .parse()
                .unwrap();
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let gate = (entered.clone(), release.clone());
        let dns_task = tokio::spawn(async move {
            axum::serve(
                dns,
                Router::new().route(
                    "/update",
                    get(move || {
                        let (entered, release) = gate.clone();
                        async move {
                            entered.notify_one();
                            release.notified().await;
                            "OK"
                        }
                    }),
                ),
            )
            .await
            .unwrap();
        });
        settings::set(&state.pool, RETRY_AT, &(now_ts() + 3600).to_string())
            .await
            .unwrap();
        let app = state.clone();
        let enable = tokio::spawn(async move {
            app.sharing
                .enable(app.clone(), "mypod".into(), TOKEN.into())
                .await
        });
        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        assert_eq!(
            settings::get(&state.pool, ENABLED)
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
        enable.abort();
        assert!(enable.await.unwrap_err().is_cancelled());
        release.notify_one();

        let handle = {
            let workers =
                tokio::time::timeout(Duration::from_secs(3), state.sharing.workers.lock())
                    .await
                    .unwrap();
            let workers = workers
                .as_ref()
                .expect("committed enable did not install workers");
            assert!(!workers.dns.is_finished());
            workers.https.as_ref().unwrap().0.clone()
        };
        assert!(
            tokio::time::timeout(Duration::from_secs(2), handle.listening())
                .await
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            state.sharing.status().dns,
            DnsState::Updated { .. }
        ));
        state.sharing.shutdown().await;
        dns_task.abort();
    }

    #[tokio::test]
    async fn reenable_keeps_queued_issuance_only_for_same_domain() {
        for replacement in ["mypod", "otherpod"] {
            let dir = tempfile::tempdir().unwrap();
            let state = fixture(dir.path(), "127.0.0.1:0", None).await;
            let deadline = now_ts() + 3600;
            let expiry = now_ts() + 7200;
            seed(
                &state,
                &[(FAILURES, "2"), (RETRY_AT, &deadline.to_string())],
            )
            .await;
            // Keep the replacement TLS task dormant independently of the backoff.
            let socket = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut state = state;
            Arc::make_mut(&mut state.cfg).bind_sharing = socket.local_addr().unwrap();
            reenable_with_queued_event(
                &state,
                replacement,
                CertEvent::Issued {
                    not_after: expiry,
                    fresh_validation: true,
                },
            )
            .await;
            let at = settings::read_i64(&state.pool, VERIFIED, 0).await.unwrap();
            let failures = settings::read_i64(&state.pool, FAILURES, -1).await.unwrap();
            let retry_at = settings::read_i64(&state.pool, RETRY_AT, -1).await.unwrap();
            let wait = state.sharing.recheck(state.clone()).await;
            let cert = state.sharing.status().cert;
            state.sharing.shutdown().await;
            if replacement == "mypod" {
                assert!(at > 0, "queued issuance did not persist verification");
                assert_eq!((failures, retry_at), (0, 0));
                assert!(wait.is_ok());
                assert!(
                    matches!(cert, CertState::Verified { at: actual, not_after } if actual == at && not_after == expiry)
                );
            } else {
                assert_eq!((at, failures, retry_at), (0, 2, deadline));
                assert!(wait.is_err());
                assert!(!matches!(cert, CertState::Verified { .. }));
            }
        }
    }

    #[tokio::test]
    async fn reenable_honors_failure_queued_during_settings_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let ca = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        Arc::make_mut(&mut state.cfg).acme_directory =
            format!("https://{}/directory", ca.local_addr().unwrap())
                .parse()
                .unwrap();
        seed(&state, &[(FAILURES, "1")]).await;

        reenable_with_queued_event(
            &state,
            "otherpod",
            CertEvent::Failed {
                kind: CertFailure::Unreachable,
            },
        )
        .await;
        let runtime = state.sharing.clone();
        let wait = runtime.recheck(state.clone()).await;
        let early_attempt = tokio::time::timeout(Duration::from_millis(200), ca.accept()).await;
        runtime.shutdown().await;
        assert_eq!(
            settings::read_i64(&state.pool, FAILURES, 0).await.unwrap(),
            2
        );
        assert!(settings::read_i64(&state.pool, RETRY_AT, 0).await.unwrap() > now_ts());
        let wait = wait.expect_err("replacement listener ignored the queued failure");
        assert!(wait > Duration::from_secs(29 * 60));
        assert!(
            early_attempt.is_err(),
            "replacement listener contacted ACME during backoff"
        );
    }

    async fn reenable_with_queued_event(state: &AppState, replacement: &str, event: CertEvent) {
        // Stand in for the retiring listener at the certificate event boundary.
        let runtime = state.sharing.clone();
        *runtime.meta.write().unwrap() = read_metadata(&state.pool, "mypod").await.unwrap();
        *runtime.accept_certificates.lock().await = true;
        let (failed, failure) = tokio::sync::oneshot::channel();
        let (queued, waiting) = tokio::sync::oneshot::channel();
        let pool = state.pool.clone();
        let old_runtime = runtime.clone();
        let cert_worker = tokio::spawn(async move {
            failure.await.unwrap();
            let record = old_runtime.record_cert_event(&pool, event);
            tokio::pin!(record);
            assert!(futures_util::poll!(&mut record).is_pending());
            queued.send(()).unwrap();
            record.await;
        });
        *runtime.workers.lock().await = Some(Workers {
            dns: tokio::spawn(std::future::pending()),
            recheck_dns: Default::default(),
            https: Some((Handle::new(), cert_worker)),
        });

        // Hold the sole connection until enable acquires its certificate guard
        // and the retiring worker tries to record its failure behind that guard.
        let conn = state.pool.acquire().await.unwrap();
        let enable = runtime.enable(state.clone(), replacement.into(), TOKEN.into());
        tokio::pin!(enable);
        assert!(futures_util::poll!(&mut enable).is_pending());
        tokio::time::timeout(Duration::from_secs(2), async {
            while runtime.accept_certificates.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        failed.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap()
            .unwrap();
        drop(conn);
        tokio::time::timeout(Duration::from_secs(3), enable)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn recheck_updates_dns_during_certificate_backoff() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let ca = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dns = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = Arc::make_mut(&mut state.cfg);
        cfg.acme_directory = format!("https://{}/directory", ca.local_addr().unwrap())
            .parse()
            .unwrap();
        cfg.duckdns_update_url = format!("http://{}/update", dns.local_addr().unwrap())
            .parse()
            .unwrap();
        let (tx, mut requests) = mpsc::unbounded_channel();
        let dns_task = tokio::spawn(async move {
            axum::serve(
                dns,
                Router::new().route(
                    "/update",
                    get(move || {
                        let tx = tx.clone();
                        async move {
                            let _ = tx.send(());
                            "OK"
                        }
                    }),
                ),
            )
            .await
            .unwrap();
        });
        let deadline = (now_ts() + 3600).to_string();
        seed(&state, &[(FAILURES, "3"), (RETRY_AT, &deadline)]).await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), requests.recv())
                .await
                .unwrap(),
            Some(())
        );
        let wait = state.sharing.recheck(state.clone()).await.unwrap_err();
        let refresh = tokio::time::timeout(Duration::from_secs(2), requests.recv()).await;
        let early_attempt = tokio::time::timeout(Duration::from_millis(200), ca.accept()).await;
        state.sharing.shutdown().await;
        dns_task.abort();
        assert!(wait > Duration::from_secs(3000));
        assert_eq!(refresh.expect("recheck did not refresh DNS"), Some(()));
        assert!(
            early_attempt.is_err(),
            "recheck contacted ACME before the deadline"
        );
    }

    #[tokio::test]
    async fn restart_respects_persisted_retry_at() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let ca = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        Arc::make_mut(&mut state.cfg).acme_directory =
            Url::parse(&format!("https://{}/directory", ca.local_addr().unwrap())).unwrap();
        let deadline = now_ts() + 3600;
        seed(
            &state,
            &[
                ("sharing_cert_failures", "3"),
                ("sharing_retry_at", &deadline.to_string()),
            ],
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        for _ in 0..5 {
            assert!(
                state.sharing.recheck(state.clone()).await.unwrap_err() > Duration::from_secs(3000)
            );
        }
        assert!(
            matches!(state.sharing.status().cert, CertState::Failed { retry_at, .. } if retry_at == deadline)
        );
        let https = state
            .sharing
            .workers
            .lock()
            .await
            .as_ref()
            .unwrap()
            .https
            .as_ref()
            .unwrap()
            .0
            .clone();
        let addr = tokio::time::timeout(Duration::from_secs(2), https.listening())
            .await
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(200), ca.accept())
                .await
                .is_err(),
            "contacted ACME before the persisted deadline"
        );
        state.sharing.shutdown().await;
        assert!(
            tokio::net::TcpStream::connect(addr).await.is_err(),
            "listener left open"
        );
        assert_eq!(
            settings::read_i64(&state.pool, "sharing_cert_failures", 0)
                .await
                .unwrap(),
            3
        );
    }

    #[tokio::test]
    async fn restart_keeps_verified_state() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let at = now_ts() - 100;
        // Keep the real CA worker idle while simulating event delivery from TLS.
        seed(
            &state,
            &[
                ("sharing_verified_at", &at.to_string()),
                ("sharing_retry_at", &(now_ts() + 600).to_string()),
            ],
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        assert!(
            matches!(state.sharing.status().cert, CertState::Verified { at: actual, .. } if actual == at)
        );
        state.sharing.shutdown().await;
        let expiry = now_ts() + 3600;
        state
            .sharing
            .apply_cert_event(&state.pool, CertEvent::Restored { not_after: expiry })
            .await
            .unwrap();
        assert!(
            matches!(state.sharing.status().cert, CertState::Verified { at: actual, not_after } if actual == at && not_after == expiry)
        );
        assert!(
            settings::read_i64(&state.pool, "sharing_retry_at", 0)
                .await
                .unwrap()
                > now_ts()
        );
        state
            .sharing
            .apply_cert_event(
                &state.pool,
                CertEvent::Issued {
                    not_after: expiry + 1,
                    fresh_validation: false,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            settings::read_i64(&state.pool, "sharing_verified_at", 0)
                .await
                .unwrap(),
            at
        );
        assert!(
            matches!(state.sharing.status().cert, CertState::Verified { at: actual, not_after } if actual == at && not_after == expiry + 1)
        );
        assert_eq!(
            settings::read_i64(&state.pool, "sharing_retry_at", -1)
                .await
                .unwrap(),
            0
        );
        state
            .sharing
            .apply_cert_event(
                &state.pool,
                CertEvent::Issued {
                    not_after: expiry + 2,
                    fresh_validation: true,
                },
            )
            .await
            .unwrap();
        let verified = settings::read_i64(&state.pool, "sharing_verified_at", 0)
            .await
            .unwrap();
        assert!(verified > at);
        assert!(
            matches!(state.sharing.status().cert, CertState::Verified { at, not_after } if at == verified && not_after == expiry + 2)
        );
    }

    #[tokio::test]
    async fn explicit_origin_keeps_listener_closed() {
        let dir = tempfile::tempdir().unwrap();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let state = fixture(
            dir.path(),
            &addr.to_string(),
            Some("https://custom.example/"),
        )
        .await;
        seed(&state, &[]).await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        assert!(!state.sharing.status().enabled);
        assert!(!state.sharing.status().port_in_use);
        assert!(state
            .sharing
            .enable(state.clone(), "mypod".into(), TOKEN.into())
            .await
            .is_err());
        assert_eq!(
            settings::get(&state.pool, "sharing_enabled")
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
    }
}
