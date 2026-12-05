use super::{
    network::{Discovery, Igd, Mapping, Network},
    public_ip::NatState,
    store,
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
use serde::{Deserialize, Serialize};
use sqlx::{Executor, Sqlite, SqlitePool, Transaction};
use std::{
    future::Future,
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock, RwLock,
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch, Mutex, Notify, OwnedMutexGuard},
    task::JoinHandle,
    time::Instant,
};
use url::Url;

pub use super::tls::retry_delay;

const ENABLED: &str = "sharing_enabled";
const IP_ACME_CACHE: &str = "sharing/ip-acme";
const LEGACY_SUBDOMAIN: &str = "sharing_subdomain";
const LEGACY_CLEANUP_PENDING: &str = "sharing_legacy_cleanup_pending";
const PUBLIC_IP: &str = "sharing_public_ip";
const PREVIOUS_ORIGINS: &str = "sharing_previous_origins";
const ADDRESS_CHANGE: &str = "sharing_address_change";
const VERIFIED: &str = "sharing_verified_at";
const ISSUED: &str = "sharing_cert_issued_at";
const EXPIRY: &str = "sharing_cert_not_after";
const FAILURES: &str = "sharing_cert_failures";
const RETRY_AT: &str = "sharing_retry_at";
const ACME_SCOPE: &str = "sharing_acme_scope";
const ACME_SCHEDULE_PREFIX: &str = "sharing_acme_schedule_";
const CHECK_INTERVAL: Duration = Duration::from_secs(300);
const CONFIRM_INTERVAL: Duration = Duration::from_secs(60);
// Leave time for one in-flight request to finish, then reconcile even a lost Add response.
const ROUTER_DRAIN: Duration = Duration::from_secs(3);
const ROUTER_CLEANUP: Duration = Duration::from_secs(7);
pub(crate) const SHUTDOWN_BUDGET: Duration = Duration::from_secs(16);
const MAX_PREVIOUS: usize = 10;

#[derive(Clone, Default)]
pub struct Status {
    pub enabled: bool,
    pub address: Option<Ipv4Addr>,
    pub network: NetworkState,
    pub change: Option<AddressChange>,
    pub cert: CertState,
    pub port_in_use: bool,
    pub expires_at: i64,
    pub renew_at: i64,
}

#[derive(Clone, Default)]
pub struct NetworkState {
    pub checked_at: i64,
    pub lan: Option<Ipv4Addr>,
    pub mapping: Mapping,
    pub nat: NatState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AddressChange {
    pub from: String,
    pub to: Option<String>,
    pub at: i64,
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
    previous_origins: Vec<String>,
    verified_at: i64,
    issued_at: i64,
    failures: u32,
    retry_at: i64,
}

impl Metadata {
    fn public_origin(&self) -> Option<Url> {
        let ip = self.status.address.filter(|_| self.status.enabled)?;
        Url::parse(&format!("https://{ip}")).ok()
    }

    fn manual_cooldown(&self) -> Duration {
        // Use the verification timestamp only as a fallback for older settings.
        let issued_at = self.issued_at.max(self.verified_at);
        if issued_at > 0 {
            tls::manual_cooldown(issued_at, self.status.expires_at)
        } else {
            Duration::ZERO
        }
    }
}

#[derive(Default)]
pub struct Runtime {
    meta: Arc<RwLock<Metadata>>,
    // Serialize settings and worker lifecycle changes, not status reads.
    workers: Arc<Mutex<Option<Workers>>>,
    // Serialize certificate writes with reconfiguration and reject retired IP events.
    accept_certificates: Mutex<bool>,
    network: OnceLock<Arc<dyn Network>>,
    shutting_down: watch::Sender<bool>,
    #[cfg(test)]
    cache_write_pause: std::sync::Mutex<Option<Arc<tls::tests::CacheWritePause>>>,
}

/// Wakes the network loop and lets a caller wait for the refresh it requested.
#[derive(Default)]
struct NetworkRefresh {
    wake: Notify,
    requested: std::sync::atomic::AtomicU64,
    finished: tokio::sync::watch::Sender<DiscoveryDecision>,
    // Order check publication against address commits without holding up discovery I/O.
    publication: Mutex<()>,
    stop: Notify,
    retiring: AtomicBool,
    // Serialize lease writes with listener failure reconciliation.
    bound: Mutex<Option<SocketAddr>>,
    latest_probe: RwLock<Option<Discovery>>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct DiscoveryDecision {
    sequence: u64,
    covered: u64,
    candidate: Option<Ipv4Addr>,
}

impl NetworkRefresh {
    /// Called by the network loop just before an update; the update covers every
    /// request made up to this point.
    fn begin(&self) -> u64 {
        self.requested.load(std::sync::atomic::Ordering::SeqCst)
    }

    async fn publish(&self, covered: u64, candidate: Option<Ipv4Addr>) -> DiscoveryDecision {
        let _publication = self.publication.lock().await;
        let sequence = self.finished.borrow().sequence + 1;
        let decision = DiscoveryDecision {
            sequence,
            covered,
            candidate,
        };
        self.finished.send_replace(decision);
        decision
    }

    /// Wait for discovery that began after this request, not an in-flight poll.
    async fn refresh(&self) -> Option<DiscoveryDecision> {
        let ticket = self
            .requested
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let mut finished = self.finished.subscribe();
        self.wake.notify_one();
        let result = tokio::time::timeout(
            // A request can wait out one in-flight poll before its own discovery.
            Duration::from_secs(40),
            finished.wait_for(|done| done.covered >= ticket),
        )
        .await
        .ok()?
        .ok()?;
        Some(*result)
    }
}

struct Workers {
    network: JoinHandle<()>,
    recheck_network: Arc<NetworkRefresh>,
    https: Option<Https>,
    socket: Option<TcpListener>,
}

struct Https {
    handle: Handle<SocketAddr>,
    task: JoinHandle<()>,
    recheck: Arc<tls::Recheck>,
}

impl Runtime {
    pub fn public_origin(&self) -> Option<Url> {
        self.meta.read().unwrap().public_origin()
    }

    pub(crate) fn public_origin_with_history(&self) -> Option<(Url, Vec<String>)> {
        let meta = self.meta.read().unwrap();
        Some((meta.public_origin()?, meta.previous_origins.clone()))
    }

    pub(crate) fn retired_and_previous_origins(&self) -> Vec<String> {
        let meta = self.meta.read().unwrap();
        let latest = meta.status.address.map(|ip| format!("https://{ip}"));
        distinct_origins(
            latest
                .into_iter()
                .chain(meta.previous_origins.iter().cloned()),
        )
    }

    pub fn previous_origins(&self) -> Vec<String> {
        self.meta.read().unwrap().previous_origins.clone()
    }

    pub async fn dismiss_change(
        &self,
        pool: &SqlitePool,
        expected: AddressChange,
    ) -> AppResult<()> {
        let workers = self.lock_transition().await?;
        let meta = self.meta.clone();
        let pool = pool.clone();
        tokio::spawn(async move {
            let _workers = workers;
            if meta.read().unwrap().status.change.as_ref() != Some(&expected) {
                return Ok(());
            }
            sqlx::query("DELETE FROM settings WHERE key = ?1")
                .bind(ADDRESS_CHANGE)
                .execute(&pool)
                .await?;
            meta.write().unwrap().status.change = None;
            Ok(())
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    #[cfg(test)]
    pub(crate) fn set_network(&self, network: Arc<dyn Network>) {
        assert!(self.network.set(network).is_ok());
    }

    pub fn status(&self) -> Status {
        self.meta.read().unwrap().status.clone()
    }

    async fn transition<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
        self: &Arc<Self>,
        run: impl FnOnce(Arc<Self>, OwnedMutexGuard<Option<Workers>>) -> F,
    ) -> anyhow::Result<T> {
        // Acquire in caller order. After acceptance, the detached task owns the
        // lock through retirement and commit, even if its caller disconnects.
        let workers = self.lock_transition().await?;
        Ok(tokio::spawn(run(self.clone(), workers)).await?)
    }

    async fn lock_transition(&self) -> anyhow::Result<OwnedMutexGuard<Option<Workers>>> {
        tokio::select! {
            biased;
            _ = self.shutdown_requested() => anyhow::bail!("Tube2Pod đang dừng."),
            workers = self.workers.clone().lock_owned() => Ok(workers),
        }
    }

    pub(crate) fn begin_shutdown(&self) {
        self.shutting_down.send_replace(true);
    }

    async fn shutdown_requested(&self) {
        let _ = self
            .shutting_down
            .subscribe()
            .wait_for(|requested| *requested)
            .await;
    }

    pub async fn migrate_legacy(pool: &SqlitePool, data_dir: &Path) -> AppResult<()> {
        let mut tx = pool.begin().await?;
        let subdomain: Option<String> =
            sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
                .bind(LEGACY_SUBDOMAIN)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some(subdomain) = subdomain {
            let from = format!("https://{subdomain}.duckdns.org");
            let previous = distinct_origins(
                std::iter::once(from.clone())
                    .chain(read_metadata(&mut *tx).await?.previous_origins),
            );
            let change = AddressChange {
                from,
                to: None,
                at: now_ts(),
            };
            settings::set_many_in_tx(
                &mut tx,
                &[
                    (ENABLED, "0"),
                    (LEGACY_CLEANUP_PENDING, "1"),
                    (PREVIOUS_ORIGINS, &serde_json::to_string(&previous)?),
                    (ADDRESS_CHANGE, &serde_json::to_string(&change)?),
                ],
            )
            .await?;
            sqlx::query("DELETE FROM settings WHERE key IN (?1, ?2, ?3, ?4, ?5, ?6)")
                .bind(LEGACY_SUBDOMAIN)
                .bind(VERIFIED)
                .bind(ISSUED)
                .bind(EXPIRY)
                .bind(FAILURES)
                .bind(RETRY_AT)
                .execute(&mut *tx)
                .await?;
        } else {
            let pending: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM settings WHERE key = ?1)")
                    .bind(LEGACY_CLEANUP_PENDING)
                    .fetch_one(&mut *tx)
                    .await?;
            if !pending {
                return Ok(());
            }
        }
        // Keep cleanup durable without replaying the migration or its notice.
        tx.commit().await?;

        let sharing = data_dir.join("sharing");
        for result in [
            tokio::fs::remove_file(sharing.join("duckdns-token")).await,
            tokio::fs::remove_dir_all(sharing.join("acme")).await,
        ] {
            if let Err(error) = result {
                if error.kind() != io::ErrorKind::NotFound {
                    return Err(error.into());
                }
            }
        }
        sqlx::query("DELETE FROM settings WHERE key = ?1")
            .bind(LEGACY_CLEANUP_PENDING)
            .execute(pool)
            .await?;
        Ok(())
    }

    pub async fn start_if_enabled(self: &Arc<Self>, state: AppState) -> AppResult<()> {
        self.transition(|runtime, mut workers| async move {
            runtime
                .start_if_enabled_locked(&state, &mut workers, false)
                .await
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    async fn start_if_enabled_locked(
        self: &Arc<Self>,
        state: &AppState,
        workers: &mut Option<Workers>,
        check_now: bool,
    ) -> AppResult<()> {
        if workers.is_some() {
            return Ok(());
        }
        let mut metadata = read_metadata(&state.pool).await?;
        if !metadata.status.enabled
            || state.cfg.public_base_url.is_some()
            // Do not start IP sharing with legacy credentials or pending cleanup.
            || settings::get(&state.pool, LEGACY_SUBDOMAIN).await?.is_some()
            || settings::get(&state.pool, LEGACY_CLEANUP_PENDING).await?.is_some()
        {
            if !check_now {
                metadata.status.enabled = false;
                *self.meta.write().unwrap() = metadata;
            }
            return Ok(());
        }
        *workers = self.activate(state, metadata, check_now, check_now).await?;
        Ok(())
    }

    pub async fn enable(self: &Arc<Self>, state: AppState) -> AppResult<()> {
        if state.cfg.public_base_url.is_some() {
            return Err(AppError::Conflict("Đang dùng địa chỉ cấu hình sẵn.".into()));
        }
        self.transition(|runtime, mut workers| async move {
            {
                let _accepting = runtime.accept_certificates.lock().await;
                Self::migrate_legacy(&state.pool, &state.cfg.data_dir).await?;
                settings::set_many(&state.pool, &[(ENABLED, "1")]).await?;
            }
            if workers.is_some() {
                runtime.stop_workers(&mut workers, false).await;
            }
            // Same-IP events queued by the retiring worker remain authoritative.
            let metadata = read_metadata(&state.pool).await?;
            *workers = runtime.activate(&state, metadata, true, false).await?;
            Ok(())
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    async fn activate(
        self: &Arc<Self>,
        state: &AppState,
        mut metadata: Metadata,
        check_echo: bool,
        check_now: bool,
    ) -> AppResult<Option<Workers>> {
        if let Some(ip) = metadata.status.address {
            let mut tx = state.pool.begin().await?;
            select_acme_scope(&mut tx, Some(ip), ip, &state.cfg.acme_directory).await?;
            metadata = read_metadata(&mut *tx).await?;
            tx.commit().await?;
        }
        let network = self.network.get_or_init(|| {
            Arc::new(Igd::new(
                state.cfg.public_ip_url.clone(),
                state.cfg.bind_sharing.port(),
            ))
        });
        let discovery = tokio::select! {
            biased;
            _ = self.shutdown_requested() => return Ok(None),
            discovery = network.discover(check_echo) => discovery,
        };
        let ip = discovery.ip;
        metadata.status.network = network_state(&discovery, Mapping::Unknown);
        if let Some(ip) = ip.filter(|_| metadata.status.address.is_none()) {
            match save_address(
                &state.pool,
                &metadata.status,
                &metadata.previous_origins,
                ip,
                &state.cfg.acme_directory,
            )
            .await
            {
                Ok(saved) => metadata = saved,
                // Enable is already durable. Retry the write at the next check without
                // opening the router, starting HTTPS, or publishing an unsaved address.
                Err(error) => tracing::error!(%error, "Không lưu được địa chỉ chia sẻ mới."),
            }
        }
        let address = metadata.status.address;
        *self.meta.write().unwrap() = metadata;
        *self.accept_certificates.lock().await = true;
        Ok(Some(
            self.start(state, address, ip, check_now, None, Some(discovery))
                .await,
        ))
    }

    async fn start(
        self: &Arc<Self>,
        state: &AppState,
        address: Option<Ipv4Addr>,
        pending: Option<Ipv4Addr>,
        check_now: bool,
        mut socket: Option<TcpListener>,
        initial: Option<Discovery>,
    ) -> Workers {
        let recheck_network = Arc::new(NetworkRefresh::default());
        let listener = address.and_then(|_| self.prepare_listener(state, &mut socket));
        *recheck_network.bound.lock().await = listener
            .as_ref()
            .and_then(|socket| socket.local_addr().ok());
        if let Some(discovery) = initial {
            self.update_network(&recheck_network, discovery).await;
        }
        let https = address.zip(listener).map(|(ip, listener)| {
            self.start_https(state, ip, check_now, listener, recheck_network.clone())
        });
        let network = self.start_network(state, address, pending, recheck_network.clone());
        Workers {
            network,
            recheck_network,
            https,
            socket,
        }
    }

    fn start_network(
        self: &Arc<Self>,
        state: &AppState,
        address: Option<Ipv4Addr>,
        mut pending: Option<Ipv4Addr>,
        refresh: Arc<NetworkRefresh>,
    ) -> JoinHandle<()> {
        let runtime = self.clone();
        let app = state.clone();
        let network = self.network.get().expect("network initialized").clone();
        let mut next_check = Instant::now()
            + if pending.is_some() && address.is_some() && pending != address {
                CONFIRM_INTERVAL
            } else {
                CHECK_INTERVAL
            };
        tokio::spawn(async move {
            let mut last = 0;
            loop {
                tokio::select! {
                    biased;
                    _ = refresh.stop.notified() => break,
                    _ = runtime.shutdown_requested() => break,
                    _ = refresh.wake.notified() => {
                        if refresh.begin() == last { continue; }
                    },
                    _ = tokio::time::sleep_until(next_check) => {},
                }
                let covered = refresh.begin();
                let manual = covered > last;
                let discovery = network.discover(manual).await;
                let ip = discovery.ip;
                runtime.update_network(&refresh, discovery).await;
                let previous = std::mem::replace(&mut pending, ip);
                let candidate = ip.filter(|ip| {
                    address != Some(*ip) && (address.is_none() || previous == Some(*ip))
                });
                let decision = refresh.publish(covered, candidate).await;
                // Recheck may also consume this decision while it owns the transition lock.
                // If it timed out, the worker still hands off to the guarded transition.
                if candidate.is_some() {
                    let runtime = runtime.clone();
                    let app = app.clone();
                    let generation = refresh.clone();
                    // The transition waits for this worker to retire, not vice versa.
                    tokio::spawn(async move {
                        if let Err(error) = runtime.readdress(app, generation, decision).await {
                            tracing::error!(%error, "Không lưu được địa chỉ chia sẻ mới.");
                        }
                    });
                }
                last = covered;
                let needs_confirmation = ip.is_some() && ip != address && candidate.is_none();
                next_check = Instant::now()
                    + if needs_confirmation {
                        CONFIRM_INTERVAL
                    } else {
                        CHECK_INTERVAL
                    };
            }
        })
    }

    async fn readdress(
        self: &Arc<Self>,
        state: AppState,
        generation: Arc<NetworkRefresh>,
        decision: DiscoveryDecision,
    ) -> AppResult<()> {
        self.transition(|runtime, mut workers| async move {
            if workers
                .as_ref()
                .is_some_and(|w| Arc::ptr_eq(&w.recheck_network, &generation))
            {
                runtime
                    .readdress_locked(&state, &mut workers, &generation, decision)
                    .await?;
            }
            Ok(())
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    async fn readdress_locked(
        self: &Arc<Self>,
        state: &AppState,
        workers: &mut Option<Workers>,
        generation: &NetworkRefresh,
        decision: DiscoveryDecision,
    ) -> AppResult<()> {
        let Some(ip) = decision.candidate else {
            return Ok(());
        };
        let mut accepting = self.accept_certificates.lock().await;
        let publication = generation.publication.lock().await;
        if *generation.finished.borrow() != decision {
            return Ok(());
        }
        let status = self.status();
        if !status.enabled || status.address == Some(ip) {
            return Ok(());
        }
        let mut metadata = save_address(
            &state.pool,
            &status,
            &self.previous_origins(),
            ip,
            &state.cfg.acme_directory,
        )
        .await?;
        *accepting = false;
        drop(publication);
        drop(accepting);
        let socket = self.stop_workers(workers, true).await;
        metadata.status.network = self.status().network;
        let probe = if metadata.status.network.mapping == Mapping::ListenerUnavailable {
            generation.latest_probe.read().unwrap().clone()
        } else {
            None
        };
        *self.meta.write().unwrap() = metadata;
        *self.accept_certificates.lock().await = true;
        *workers = Some(
            self.start(state, Some(ip), None, false, socket, probe)
                .await,
        );
        Ok(())
    }

    fn prepare_listener(
        &self,
        state: &AppState,
        reservation: &mut Option<TcpListener>,
    ) -> Option<TcpListener> {
        let listener = (|| {
            if reservation.is_none() {
                let listener = TcpListener::bind(state.cfg.bind_sharing)?;
                listener.set_nonblocking(true)?;
                *reservation = Some(listener);
            }
            reservation.as_ref().unwrap().try_clone()
        })();
        match listener {
            Ok(listener) => {
                self.meta.write().unwrap().status.port_in_use = false;
                Some(listener)
            }
            Err(error) => {
                let busy = error.kind() == io::ErrorKind::AddrInUse;
                self.meta.write().unwrap().status.port_in_use = busy;
                if !busy {
                    tracing::warn!(%error, "Không mở được cổng chia sẻ HTTPS.");
                    self.listener_failed();
                }
                None
            }
        }
    }

    fn start_https(
        self: &Arc<Self>,
        state: &AppState,
        ip: Ipv4Addr,
        check_now: bool,
        listener: TcpListener,
        generation: Arc<NetworkRefresh>,
    ) -> Https {
        let handle = Handle::new();
        let (tx, mut rx) = mpsc::channel(4);
        let (retry_at, failures, cooldown) = {
            let meta = self.meta.read().unwrap();
            (meta.retry_at, meta.failures, meta.manual_cooldown())
        };
        let now = Instant::now();
        let start_after = now + remaining(retry_at).min(Duration::from_secs(21_600));
        let recheck = Arc::new(tls::Recheck::new(start_after.max(now + cooldown)));
        let server = tls::serve_https_listener(
            ip,
            state.cfg.data_dir.join(IP_ACME_CACHE),
            state.cfg.acme_directory.clone(),
            tls::Listener {
                socket: listener,
                handle: handle.clone(),
                start_after,
                order_after: start_after.max(now + cooldown),
                failures,
                check_now: check_now && cooldown.is_zero(),
                recheck: recheck.clone(),
                #[cfg(test)]
                cache_write_pause: self.cache_write_pause.lock().unwrap().take(),
            },
            sharing_router(state.clone(), ip),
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
            }
            if !generation.retiring.load(Ordering::Acquire) {
                let mut bound = generation.bound.lock().await;
                *bound = None;
                runtime.listener_failed();
                let cleaned = runtime.release_mapping().await;
                if cleaned {
                    runtime.meta.write().unwrap().status.network.mapping =
                        Mapping::ListenerUnavailable;
                }
            }
        });
        Https {
            handle,
            task: worker,
            recheck,
        }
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
        if !*accepting {
            return;
        }
        if let Err(error) = self.apply_cert_event(pool, event).await {
            tracing::error!(%error, "Không lưu được trạng thái chứng chỉ HTTPS.");
        }
    }

    async fn apply_cert_event(&self, pool: &SqlitePool, event: CertEvent) -> AppResult<()> {
        let (verified, expiry, retry, issued) = {
            let mut meta = self.meta.write().unwrap();
            match event {
                CertEvent::Failed { kind } => {
                    meta.failures = meta.failures.saturating_add(1);
                    meta.retry_at = now_ts() + retry_delay(meta.failures).as_secs() as i64;
                    meta.status.renew_at = 0;
                    meta.status.cert = CertState::Failed {
                        kind,
                        retry_at: meta.retry_at,
                    };
                    (None, None, Some((meta.failures, meta.retry_at)), None)
                }
                CertEvent::Issued {
                    not_after,
                    fresh_validation,
                    renew_at,
                } => {
                    meta.issued_at = now_ts();
                    if fresh_validation {
                        meta.verified_at = meta.issued_at;
                    }
                    meta.failures = 0;
                    meta.retry_at = 0;
                    meta.status.cert = cert_status(meta.verified_at, not_after);
                    meta.status.expires_at = not_after;
                    meta.status.renew_at = renew_at;
                    (
                        fresh_validation.then_some(meta.verified_at),
                        Some(not_after),
                        Some((0, 0)),
                        Some(meta.issued_at),
                    )
                }
                CertEvent::Restored {
                    not_after,
                    renew_at,
                } => {
                    meta.status.expires_at = not_after;
                    meta.status.renew_at = renew_at;
                    if meta.verified_at > 0 || meta.retry_at <= now_ts() {
                        meta.status.cert = cert_status(meta.verified_at, not_after);
                    }
                    (None, Some(not_after), None, None)
                }
            }
        };
        let verified = verified.map(|value| value.to_string());
        let expiry = expiry.map(|value| value.to_string());
        let issued = issued.map(|value| value.to_string());
        let retry = retry.map(|(failures, at)| (failures.to_string(), at.to_string()));
        let mut pairs = Vec::new();
        if let Some(verified) = &verified {
            pairs.push((VERIFIED, verified.as_str()));
        }
        if let Some(expiry) = &expiry {
            pairs.push((EXPIRY, expiry.as_str()));
        }
        if let Some(issued) = &issued {
            pairs.push((ISSUED, issued.as_str()));
        }
        if let Some((failures, at)) = &retry {
            pairs.extend([(FAILURES, failures.as_str()), (RETRY_AT, at.as_str())]);
        }
        settings::set_many(pool, &pairs).await
    }

    pub async fn recheck(self: &Arc<Self>, state: AppState) -> Result<(), Duration> {
        if state.cfg.public_base_url.is_some() {
            return Ok(());
        }
        self.transition(|runtime, mut workers| async move {
            runtime.recheck_locked(&state, &mut workers).await
        })
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%error, "Không kiểm tra lại được chia sẻ ra Internet.");
            Ok(())
        })
    }

    async fn recheck_locked(
        self: &Arc<Self>,
        state: &AppState,
        workers: &mut Option<Workers>,
    ) -> Result<(), Duration> {
        let certificate_wait = || {
            let meta = self.meta.read().unwrap();
            (meta.manual_cooldown(), remaining(meta.retry_at))
        };
        if let Some(refresh) = workers
            .as_ref()
            .map(|active| active.recheck_network.clone())
        {
            let mut restart = None;
            let active = workers.as_mut().expect("workers still active");
            if active
                .https
                .as_ref()
                .is_none_or(|https| https.task.is_finished())
            {
                if let Some(ip) = self.status().address {
                    if let Some(listener) = self.prepare_listener(state, &mut active.socket) {
                        *refresh.bound.lock().await = listener.local_addr().ok();
                        restart = Some((ip, listener));
                    }
                }
            }
            // Finish network discovery before asking ACME to validate.
            let refreshed = tokio::select! {
                biased;
                _ = self.shutdown_requested() => return Ok(()),
                refreshed = refresh.refresh() => refreshed,
            };
            if let Some(decision) = refreshed.filter(|decision| decision.candidate.is_some()) {
                if let Some((ip, listener)) = restart.take() {
                    workers.as_mut().unwrap().https =
                        Some(self.start_https(state, ip, false, listener, refresh.clone()));
                }
                if let Err(error) = self
                    .readdress_locked(state, workers, &refresh, decision)
                    .await
                {
                    tracing::warn!(%error, "Không lưu được địa chỉ chia sẻ mới.");
                }
                return Ok(());
            }
            let workers = workers.as_mut().expect("workers still active");
            let (cooldown, backoff) = certificate_wait();
            if refreshed.is_none() {
                if let Some((ip, listener)) = restart {
                    workers.https =
                        Some(self.start_https(state, ip, false, listener, refresh.clone()));
                }
                tracing::warn!("Chưa kiểm tra được mạng; tạm chưa xin chứng chỉ.");
                // The live worker's own deadline is exact; the saved one is in whole seconds.
                let worker_wait = workers
                    .https
                    .as_ref()
                    .filter(|https| !https.task.is_finished())
                    .map_or(Duration::ZERO, |https| https.recheck.remaining());
                let wait = cooldown.max(backoff).max(worker_wait);
                return if wait.is_zero() { Ok(()) } else { Err(wait) };
            }
            if let Some(https) = workers
                .https
                .as_ref()
                .filter(|https| !https.task.is_finished())
            {
                return if cooldown.is_zero() {
                    https.recheck.request()
                } else {
                    Err(cooldown.max(backoff))
                };
            }
            // A wait gates certificate attempts, not serving the cached certificate.
            let wait = cooldown.max(backoff);
            if let Some((ip, listener)) = restart {
                workers.https =
                    Some(self.start_https(state, ip, wait.is_zero(), listener, refresh));
            }
            if !wait.is_zero() {
                return Err(wait);
            }
        } else {
            if let Err(error) = self.start_if_enabled_locked(state, workers, true).await {
                tracing::warn!(%error, "Không khởi động được chia sẻ ra Internet.");
            }
            // A cold start can discover a persisted wait.
            let (cooldown, backoff) = certificate_wait();
            let wait = cooldown.max(backoff);
            if !wait.is_zero() {
                return Err(wait);
            }
        }
        Ok(())
    }

    pub async fn disable(self: &Arc<Self>, pool: &SqlitePool) -> AppResult<()> {
        let pool = pool.clone();
        self.transition(|runtime, mut workers| async move {
            runtime.disable_locked(&pool, &mut workers).await
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    async fn disable_locked(
        &self,
        pool: &SqlitePool,
        workers: &mut Option<Workers>,
    ) -> AppResult<()> {
        settings::set_many(pool, &[(ENABLED, "0")]).await?;
        self.meta.write().unwrap().status.enabled = false;
        self.stop_workers(workers, false).await;
        Ok(())
    }

    pub async fn forget(self: &Arc<Self>, pool: &SqlitePool, data_dir: &Path) -> AppResult<()> {
        let pool = pool.clone();
        let data_dir = data_dir.to_owned();
        self.transition(|runtime, mut workers| async move {
            runtime.disable_locked(&pool, &mut workers).await?;
            {
                let mut meta = runtime.meta.write().unwrap();
                let mapping = if meta.status.network.mapping == Mapping::CleanupFailed {
                    Mapping::CleanupFailed
                } else {
                    Mapping::Unknown
                };
                *meta = Metadata::default();
                meta.status.network.mapping = mapping;
            }
            store::forget(&data_dir)?;
            sqlx::query(
                "DELETE FROM settings WHERE key IN (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 OR key GLOB ?13",
            )
            .bind(ENABLED)
            .bind(LEGACY_SUBDOMAIN)
            .bind(LEGACY_CLEANUP_PENDING)
            .bind(PUBLIC_IP)
            .bind(PREVIOUS_ORIGINS)
            .bind(ADDRESS_CHANGE)
            .bind(VERIFIED)
            .bind(EXPIRY)
            .bind(FAILURES)
            .bind(RETRY_AT)
            .bind(ISSUED)
            .bind(ACME_SCOPE)
            .bind(format!("{ACME_SCHEDULE_PREFIX}*"))
            .execute(&pool)
            .await?;
            Ok(())
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    /// Stop work for process shutdown without changing the user's preference.
    pub async fn shutdown(self: &Arc<Self>) {
        self.begin_shutdown();
        let runtime = self.clone();
        // Like other accepted transitions, finish retirement if the caller is cancelled.
        let cleanup = tokio::spawn(async move {
            let mut workers = runtime.workers.lock().await;
            runtime.meta.write().unwrap().status.enabled = false;
            runtime.stop_workers(&mut workers, false).await;
        });
        match tokio::time::timeout(SHUTDOWN_BUDGET, cleanup).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::error!(%error, "Không dừng được chia sẻ ra Internet."),
            Err(_) => {
                tracing::warn!("Hết thời gian dừng chia sẻ ra Internet; hãy kiểm tra router.")
            }
        }
    }

    async fn release_mapping(&self) -> bool {
        let cleaned = match self.network.get() {
            Some(network) => tokio::time::timeout(ROUTER_CLEANUP, network.release())
                .await
                .unwrap_or(false),
            None => true,
        };
        let mut meta = self.meta.write().unwrap();
        if !cleaned {
            tracing::warn!("Không dọn được quy tắc chuyển tiếp cổng 443; hãy kiểm tra router.");
            meta.status.network.mapping = Mapping::CleanupFailed;
        } else if meta.status.network.mapping == Mapping::CleanupFailed {
            meta.status.network.mapping = Mapping::Unknown;
        }
        cleaned
    }

    async fn update_network(&self, refresh: &NetworkRefresh, discovery: Discovery) {
        let bound = refresh.bound.lock().await;
        let network = self.network.get().expect("network initialized");
        if !refresh.retiring.load(Ordering::Acquire) && !*self.shutting_down.borrow() {
            let maintain = network.maintain(&discovery, *bound);
            tokio::pin!(maintain);
            let mapping = tokio::select! {
                biased;
                _ = self.shutdown_requested() => tokio::time::timeout(ROUTER_DRAIN, &mut maintain)
                    .await.unwrap_or(Mapping::ListenerUnavailable),
                mapping = &mut maintain => mapping,
            };
            self.meta.write().unwrap().status.network = network_state(&discovery, mapping);
        }
        *refresh.latest_probe.write().unwrap() = Some(discovery);
    }

    async fn stop_workers(
        &self,
        workers: &mut Option<Workers>,
        keep_socket: bool,
    ) -> Option<TcpListener> {
        if let Some(mut workers) = workers.take() {
            workers
                .recheck_network
                .retiring
                .store(true, Ordering::Release);
            workers.recheck_network.stop.notify_one();
            // Keep our exact TCP socket reserved until reconciled, or hand it to the next IP.
            tokio::select! {
                biased;
                _ = &mut workers.network => {},
                _ = self.shutdown_requested() => {
                    if tokio::time::timeout(ROUTER_DRAIN, &mut workers.network).await.is_err() {
                        workers.network.abort();
                        let _ = workers.network.await;
                    }
                }
            }
            if !keep_socket {
                self.release_mapping().await;
                workers.socket = None;
            }
            if let Some(https) = workers.https {
                https.handle.shutdown();
                let _ = https.task.await;
            }
            workers.socket
        } else {
            if !keep_socket {
                self.release_mapping().await;
            }
            None
        }
    }
}

fn network_state(discovery: &Discovery, mapping: Mapping) -> NetworkState {
    NetworkState {
        checked_at: now_ts(),
        lan: discovery.lan,
        mapping,
        nat: discovery.nat.clone(),
    }
}

async fn save_address(
    pool: &SqlitePool,
    status: &Status,
    previous: &[String],
    ip: Ipv4Addr,
    directory: &Url,
) -> AppResult<Metadata> {
    let origin = format!("https://{ip}");
    let old = status.address.map(|ip| format!("https://{ip}"));
    let change = match &status.change {
        Some(change) if change.to.is_none() => Some(AddressChange {
            to: Some(origin),
            ..change.clone()
        }),
        _ => old.as_ref().map(|from| AddressChange {
            from: from.clone(),
            to: Some(origin),
            at: now_ts(),
        }),
    };

    let mut tx = pool.begin().await?;
    settings::set_many_in_tx(&mut tx, &[(PUBLIC_IP, &ip.to_string())]).await?;
    if let Some(old) = old {
        let previous = distinct_origins(std::iter::once(old).chain(previous.iter().cloned()));
        settings::set_many_in_tx(
            &mut tx,
            &[(
                PREVIOUS_ORIGINS,
                &serde_json::to_string(&previous).map_err(anyhow::Error::from)?,
            )],
        )
        .await?;
    }
    if let Some(change) = change {
        settings::set_many_in_tx(
            &mut tx,
            &[(
                ADDRESS_CHANGE,
                &serde_json::to_string(&change).map_err(anyhow::Error::from)?,
            )],
        )
        .await?;
    }
    select_acme_scope(&mut tx, status.address, ip, directory).await?;
    let mut metadata = read_metadata(&mut *tx).await?;
    tx.commit().await?;
    metadata.status.network = status.network.clone();
    Ok(metadata)
}

async fn select_acme_scope(
    tx: &mut Transaction<'_, Sqlite>,
    previous_ip: Option<Ipv4Addr>,
    ip: Ipv4Addr,
    directory: &Url,
) -> AppResult<()> {
    let id = |ip: Ipv4Addr| tls::cache_id(&[ip.to_string()], directory.as_str());
    let next = id(ip);
    let saved: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?1")
        .bind(ACME_SCOPE)
        .fetch_optional(&mut **tx)
        .await?;
    if saved.as_ref() == Some(&next) {
        return Ok(());
    }
    // Attribute older unscoped IP settings to their saved IP and the configured directory.
    let previous = saved.or_else(|| previous_ip.map(id));
    if previous.as_ref() != Some(&next) {
        // Move only the order schedule; verification belongs to the current address display.
        if let Some(previous) = previous {
            sqlx::query(
                "INSERT INTO settings (key, value, updated_at)
                 SELECT ?1, value, updated_at FROM settings WHERE key = ?2
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at
                 WHERE CAST(excluded.value AS INTEGER) > CAST(settings.value AS INTEGER)",
            )
            .bind(ISSUED)
            .bind(VERIFIED)
            .execute(&mut **tx)
            .await?;
            sqlx::query("UPDATE settings SET key = ?1 || key WHERE key IN (?2, ?3, ?4, ?5)")
                .bind(format!("{ACME_SCHEDULE_PREFIX}{previous}/"))
                .bind(ISSUED)
                .bind(EXPIRY)
                .bind(FAILURES)
                .bind(RETRY_AT)
                .execute(&mut **tx)
                .await?;
        }
        sqlx::query("DELETE FROM settings WHERE key IN (?1, ?2, ?3, ?4, ?5)")
            .bind(VERIFIED)
            .bind(ISSUED)
            .bind(EXPIRY)
            .bind(FAILURES)
            .bind(RETRY_AT)
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "UPDATE settings SET key = substr(key, length(?1) + 1) WHERE key GLOB (?1 || '*')",
        )
        .bind(format!("{ACME_SCHEDULE_PREFIX}{next}/"))
        .execute(&mut **tx)
        .await?;
    }
    settings::set_many_in_tx(tx, &[(ACME_SCOPE, &next)]).await
}

fn distinct_origins(origins: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut distinct = Vec::new();
    for origin in origins {
        if !distinct.contains(&origin) {
            distinct.push(origin);
            if distinct.len() == MAX_PREVIOUS {
                break;
            }
        }
    }
    distinct
}

async fn read_metadata<'e>(db: impl Executor<'e, Database = Sqlite>) -> AppResult<Metadata> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value FROM settings WHERE key IN (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )
    .bind(VERIFIED)
    .bind(EXPIRY)
    .bind(FAILURES)
    .bind(RETRY_AT)
    .bind(ISSUED)
    .bind(PUBLIC_IP)
    .bind(PREVIOUS_ORIGINS)
    .bind(ADDRESS_CHANGE)
    .bind(ENABLED)
    .fetch_all(db)
    .await?;
    let value = |key| rows.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let read = |key| value(key).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let verified_at = read(VERIFIED);
    let retry_at = read(RETRY_AT);
    let expires_at = read(EXPIRY);
    let cert = if verified_at <= 0 && retry_at > now_ts() {
        retry_status(retry_at)
    } else {
        cert_status(verified_at, expires_at)
    };
    Ok(Metadata {
        status: Status {
            enabled: value(ENABLED) == Some("1"),
            address: value(PUBLIC_IP).and_then(|v| v.parse().ok()),
            change: value(ADDRESS_CHANGE).and_then(|v| serde_json::from_str(v).ok()),
            cert,
            expires_at,
            ..Status::default()
        },
        previous_origins: value(PREVIOUS_ORIGINS)
            .and_then(|v| serde_json::from_str::<Vec<String>>(v).ok())
            .map(distinct_origins)
            .unwrap_or_default(),
        verified_at,
        issued_at: read(ISSUED),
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

pub fn sharing_router(state: AppState, ip: Ipv4Addr) -> Router {
    let host_ip = ip.to_string();
    let with_port = format!("{ip}:443");
    public_router(state).layer(middleware::from_fn(move |request: Request, next: Next| {
        let matched = |value: &str| value == host_ip || value == with_port;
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
    use super::super::network::{Discovery, FakeNetwork, Mapping};
    use super::*;
    use axum::{body::Body, http::Request};
    use std::net::Ipv4Addr;
    use tower::ServiceExt;

    const FIRST: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
    const SECOND: Ipv4Addr = Ipv4Addr::new(9, 9, 9, 9);

    fn fake(ips: impl IntoIterator<Item = Ipv4Addr>) -> Arc<FakeNetwork> {
        FakeNetwork::new(
            ips.into_iter()
                .map(|ip| Discovery {
                    ip: Some(ip),
                    mapping: Mapping::Mapped,
                    ..Discovery::default()
                })
                .collect(),
        )
    }

    struct GatedNetwork {
        inner: Arc<FakeNetwork>,
        call: usize,
        entered: Notify,
        resume: Notify,
    }

    impl GatedNetwork {
        fn new(inner: Arc<FakeNetwork>, call: usize) -> Arc<Self> {
            Arc::new(Self {
                inner,
                call,
                entered: Notify::new(),
                resume: Notify::new(),
            })
        }

        async fn wait_until_entered(&self) {
            tokio::time::timeout(Duration::from_secs(3), self.entered.notified())
                .await
                .unwrap();
        }
    }

    #[async_trait::async_trait]
    impl Network for GatedNetwork {
        async fn discover(&self, check_echo: bool) -> Discovery {
            if self.inner.echo_flags().len() + 1 == self.call {
                self.entered.notify_one();
                self.resume.notified().await;
            }
            self.inner.discover(check_echo).await
        }

        async fn release(&self) -> bool {
            self.inner.release().await
        }
    }

    async fn wait_for_discoveries(network: &FakeNetwork, count: usize) {
        tokio::time::timeout(POLL_LIMIT, async {
            while network.echo_flags().len() < count {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    pub(crate) async fn fixture(dir: &Path, bind: &str, origin: Option<&str>) -> AppState {
        setup(dir, bind, origin, fake([FIRST])).await
    }

    async fn setup(
        dir: &Path,
        bind: &str,
        origin: Option<&str>,
        network: Arc<dyn Network>,
    ) -> AppState {
        let mut cfg = crate::config::Config::from_lookup(|key| match key {
            "DATA_DIR" => Some(dir.to_string_lossy().into_owned()),
            // A non-HTTP URL is rejected locally; the test never contacts a CA.
            "ACME_DIRECTORY" => Some(format!("file://{}/absent", dir.display())),
            "PUBLIC_BASE_URL" => origin.map(str::to_owned),
            _ => None,
        })
        .unwrap();
        // Production config refuses port 0; tests need an OS-chosen port.
        cfg.bind_sharing = bind.parse().unwrap();
        // File DB, as in production: a cancelled query makes sqlx reopen its connection,
        // which would silently empty an in-memory database under CI load.
        let pool = crate::db::connect(&dir.join("tube2pod.db")).await.unwrap();
        crate::db::migrate(&pool).await.unwrap();
        let state = AppState {
            pool,
            cfg: Arc::new(cfg),
            notify: Default::default(),
            relay: Default::default(),
            sharing: Default::default(),
            tunnel: Default::default(),
        };
        state.sharing.set_network(network);
        state
    }

    pub(crate) async fn deliver_cert_event(state: &AppState, event: CertEvent) {
        state
            .sharing
            .apply_cert_event(&state.pool, event)
            .await
            .unwrap();
    }

    async fn seed(state: &AppState, extra: &[(&str, &str)]) {
        settings::set_many(
            &state.pool,
            &[("sharing_enabled", "1"), ("sharing_public_ip", "1.1.1.1")],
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
        let router = sharing_router(state, FIRST);
        for (path, host, status) in [
            ("/settings", "1.1.1.1", 404),
            ("/shows", "1.1.1.1", 404),
            ("/uninstall", "1.1.1.1", 404),
            ("/api/queue", "1.1.1.1", 404),
            ("/v1/shows", "1.1.1.1", 404),
            ("/connection", "1.1.1.1", 404),
            ("/healthz", "1.1.1.1", 200),
            ("/healthz", "1.1.1.1:443", 200),
            ("/healthz", "1.1.1.1:80", 404),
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
            .uri("https://1.1.1.1/healthz")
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
    async fn c1_busy_or_mismatched_listener_never_writes_a_router_rule() {
        use super::super::network::tests::{mock_gateway_at, GatewayNetwork};
        use std::sync::atomic::Ordering::SeqCst;
        for occupied in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let socket = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = socket.local_addr().unwrap();
            let lan = if occupied {
                Ipv4Addr::LOCALHOST
            } else {
                Ipv4Addr::new(127, 0, 0, 2)
            };
            let (gateway, rule, adds, server) = mock_gateway_at(None, false, addr.port()).await;
            let network = Arc::new(GatewayNetwork {
                gateway,
                igd: Igd::new("http://127.0.0.1:9".parse().unwrap(), addr.port()),
                lan,
            });
            let state = setup(dir.path(), &addr.to_string(), None, network).await;
            let socket = occupied.then_some(socket);
            state.sharing.enable(state.clone()).await.unwrap();
            next_check(&state).await;
            assert_eq!(state.sharing.status().port_in_use, occupied);
            assert_eq!(adds.load(SeqCst), 0, "occupied: {occupied}");
            assert_eq!(*rule.lock().unwrap(), None);
            state.sharing.shutdown().await;
            drop(socket);
            server.abort();
        }
    }

    #[tokio::test]
    async fn c1_listener_exit_reconciles_owned_rule_without_renewing() {
        use super::super::network::tests::{mock_gateway_at, GatewayNetwork};
        use std::sync::atomic::Ordering::SeqCst;
        let dir = tempfile::tempdir().unwrap();
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let (gateway, rule, adds, server) = mock_gateway_at(None, false, addr.port()).await;
        let network = Arc::new(GatewayNetwork {
            gateway,
            igd: Igd::new("http://127.0.0.1:9".parse().unwrap(), addr.port()),
            lan: Ipv4Addr::LOCALHOST,
        });
        let state = setup(dir.path(), &addr.to_string(), None, network).await;
        drop(socket);
        state.sharing.enable(state.clone()).await.unwrap();
        assert!(!state.sharing.status().port_in_use);
        assert_eq!(adds.load(SeqCst), 1);
        {
            let mut workers = state.sharing.workers.lock().await;
            let https = workers.as_mut().unwrap().https.as_mut().unwrap();
            https.handle.shutdown();
            (&mut https.task).await.unwrap();
            assert_eq!(
                *rule.lock().unwrap(),
                None,
                "listener exit must reconcile the lease"
            );
            workers.as_mut().unwrap().https = None;
        }
        next_check(&state).await;
        assert_eq!(adds.load(SeqCst), 1, "must not renew after listener exit");
        state.sharing.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn port_in_use_is_reported_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let state = fixture(dir.path(), &addr.to_string(), None).await;
        state.sharing.enable(state.clone()).await.unwrap();
        let status = state.sharing.status();
        assert!(status.port_in_use);
        assert_eq!(status.network.mapping, Mapping::ListenerUnavailable);
        state.sharing.forget(&state.pool, dir.path()).await.unwrap();
        assert!(!dir.path().join("sharing").exists());
        assert!(!state.sharing.status().enabled);
        assert!(state.sharing.public_origin().is_none());
    }

    #[tokio::test]
    async fn failed_address_change_keeps_ip_and_running_listener() {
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
            .handle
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
            WHEN NEW.key = 'sharing_public_ip' AND NEW.value = '9.9.9.9'
            BEGIN INSERT INTO child VALUES (1); END;",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        let result = change_address(&state, SECOND).await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("FOREIGN KEY constraint failed"));
        let saved_address = settings::get(&state.pool, PUBLIC_IP).await.unwrap();
        let listener_alive = tokio::net::TcpStream::connect(addr).await.is_ok();
        let origin = state.sharing.public_origin().unwrap();
        state.sharing.shutdown().await;
        assert_eq!(saved_address.as_deref(), Some("1.1.1.1"));
        assert!(
            listener_alive,
            "failed address change stopped the previous listener"
        );
        assert_eq!(origin.as_str(), "https://1.1.1.1/");
    }

    #[tokio::test]
    async fn cancelled_enable_finishes_after_network_returns() {
        let dir = tempfile::tempdir().unwrap();
        let network = GatedNetwork::new(fake([FIRST]), 1);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        settings::set(&state.pool, RETRY_AT, &(now_ts() + 3600).to_string())
            .await
            .unwrap();
        let app = state.clone();
        let enable = tokio::spawn(async move { app.sharing.enable(app.clone()).await });
        network.wait_until_entered().await;
        assert_eq!(
            settings::get(&state.pool, ENABLED)
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
        enable.abort();
        assert!(enable.await.unwrap_err().is_cancelled());
        network.resume.notify_one();
        assert_running(&state, FIRST).await;
        state.sharing.shutdown().await;
    }

    async fn assert_running(state: &AppState, ip: Ipv4Addr) {
        let handle = {
            let workers =
                tokio::time::timeout(Duration::from_secs(3), state.sharing.workers.lock())
                    .await
                    .unwrap();
            let workers = workers
                .as_ref()
                .expect("committed transition did not install workers");
            assert!(!workers.network.is_finished());
            workers.https.as_ref().unwrap().handle.clone()
        };
        assert!(
            tokio::time::timeout(Duration::from_secs(2), handle.listening())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(state.sharing.status().network.mapping, Mapping::Mapped);
        assert_eq!(
            settings::get(&state.pool, PUBLIC_IP).await.unwrap(),
            Some(ip.to_string())
        );
        assert_eq!(
            state.sharing.public_origin().unwrap().as_str(),
            format!("https://{ip}/")
        );
    }

    async fn change_address(state: &AppState, ip: Ipv4Addr) -> AppResult<()> {
        let runtime = state.sharing.clone();
        let generation = runtime
            .workers
            .lock()
            .await
            .as_ref()
            .unwrap()
            .recheck_network
            .clone();
        let decision = generation.publish(0, Some(ip)).await;
        runtime.readdress(state.clone(), generation, decision).await
    }

    #[tokio::test]
    async fn cancelled_ip_change_finishes_retirement() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let (release, waiting) = gate_retirement(&state).await;
        state.sharing.meta.write().unwrap().status.network.mapping = Mapping::Mapped;
        let app = state.clone();
        let change = tokio::spawn(async move { change_address(&app, SECOND).await });
        tokio::time::timeout(Duration::from_secs(3), waiting)
            .await
            .unwrap()
            .unwrap();
        change.abort();
        assert!(change.await.unwrap_err().is_cancelled());
        release.send(()).unwrap();
        assert_running(&state, SECOND).await;
        assert!(settings::get(&state.pool, VERIFIED)
            .await
            .unwrap()
            .is_none());
        assert!(!matches!(
            state.sharing.status().cert,
            CertState::Verified { .. }
        ));
        state.sharing.shutdown().await;
    }

    // Gate only worker retirement; the real transition still commits SQLite and filesystem changes.
    async fn gate_retirement(
        state: &AppState,
    ) -> (
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    ) {
        let runtime = &state.sharing;
        let (release, resume) = tokio::sync::oneshot::channel();
        let (entered, waiting) = tokio::sync::oneshot::channel();
        seed(state, &[(VERIFIED, "123"), (FAILURES, "2")]).await;
        let cache = state.cfg.data_dir.join(IP_ACME_CACHE);
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&cache).unwrap();
        std::fs::write(cache.join("cached_cert"), b"test cert").unwrap();
        *runtime.meta.write().unwrap() = read_metadata(&state.pool).await.unwrap();
        let recheck_network = Arc::new(NetworkRefresh::default());
        let retiring = recheck_network.clone();
        *runtime.workers.lock().await = Some(Workers {
            network: tokio::spawn(async move {
                struct OnStop(Option<tokio::sync::oneshot::Sender<()>>);
                impl Drop for OnStop {
                    fn drop(&mut self) {
                        let _ = self.0.take().unwrap().send(());
                    }
                }
                let _stopped = OnStop(Some(entered));
                retiring.stop.notified().await;
            }),
            recheck_network,
            socket: None,
            https: Some(Https {
                handle: Handle::new(),
                task: tokio::spawn(async {
                    let _ = resume.await;
                }),
                recheck: Arc::new(tls::Recheck::new(Instant::now())),
            }),
        });
        tokio::task::yield_now().await;
        (release, waiting)
    }

    async fn check_cancelled_stop(forget: bool, shutdown: bool) {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let (release, waiting) = gate_retirement(&state).await;
        let app = state.clone();
        let caller = tokio::spawn(async move {
            if shutdown {
                app.sharing.shutdown().await;
            } else if forget {
                app.sharing
                    .forget(&app.pool, &app.cfg.data_dir)
                    .await
                    .unwrap();
            } else {
                app.sharing.disable(&app.pool).await.unwrap();
            }
        });
        tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            settings::get(&state.pool, ENABLED)
                .await
                .unwrap()
                .as_deref(),
            Some(if shutdown { "1" } else { "0" })
        );
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        assert!(
            state.sharing.workers.try_lock().is_err(),
            "cancelled caller released the lifecycle lock during retirement"
        );
        release.send(()).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), state.sharing.workers.lock())
                .await
                .unwrap()
                .is_none()
        );
        assert!(state.sharing.public_origin().is_none());
        if forget {
            for key in [ENABLED, PUBLIC_IP, VERIFIED, EXPIRY, FAILURES, RETRY_AT] {
                assert!(
                    settings::get(&state.pool, key).await.unwrap().is_none(),
                    "{key} survived forget"
                );
            }
            assert!(!dir.path().join("sharing").exists());
            assert!(state.sharing.status().address.is_none());
        } else {
            assert_eq!(
                settings::get(&state.pool, ENABLED)
                    .await
                    .unwrap()
                    .as_deref(),
                Some(if shutdown { "1" } else { "0" })
            );
            assert_eq!(
                settings::get(&state.pool, PUBLIC_IP)
                    .await
                    .unwrap()
                    .as_deref(),
                Some("1.1.1.1")
            );
            assert!(dir.path().join(IP_ACME_CACHE).join("cached_cert").is_file());
        }
    }

    #[tokio::test]
    async fn cancelled_disable_finishes_retirement() {
        check_cancelled_stop(false, false).await;
    }

    #[tokio::test]
    async fn cancelled_forget_removes_settings_and_cache() {
        check_cancelled_stop(true, false).await;
    }

    #[tokio::test]
    async fn i4_shutdown_releases_before_a_stalled_recheck_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let network = GatedNetwork::new(fake([FIRST]), 2);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        state.sharing.enable(state.clone()).await.unwrap();
        let refresh = active_refresh(&state).await;
        let app = state.clone();
        let recheck = tokio::spawn(async move { app.sharing.recheck(app.clone()).await });
        network.wait_until_entered().await;
        let app = state.clone();
        let stop = tokio::spawn(async move { app.sharing.shutdown().await });
        tokio::time::timeout(POLL_LIMIT, async {
            while !refresh.retiring.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("shutdown waited on Recheck rather than retiring workers");
        // The router never replies. Advance its drain deadline without advancing filesystem I/O.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(4)).await;
        tokio::time::resume();
        tokio::time::timeout(Duration::from_secs(2), stop)
            .await
            .expect("shutdown did not reconcile the stalled router")
            .unwrap();
        assert_eq!(
            network.inner.releases(),
            1,
            "router reconciliation precedes shutdown return"
        );
        assert!(
            state.sharing.enable(state.clone()).await.is_err(),
            "shutdown must reject new transitions"
        );
        assert!(state.sharing.workers.lock().await.is_none());
        assert_eq!(
            settings::get(&state.pool, ENABLED)
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
        let _ = recheck.await.unwrap();
    }

    pub(crate) async fn run_stalled_sharing_child(dir: &Path) {
        let network = GatedNetwork::new(fake([FIRST]), 2);
        let state = setup(dir, "127.0.0.1:0", None, network.clone()).await;
        state.sharing.enable(state.clone()).await.unwrap();
        let app = state.clone();
        let recheck = tokio::spawn(async move { app.sharing.recheck(app.clone()).await });
        network.wait_until_entered().await;
        std::fs::write(dir.join("router-pending"), "").unwrap();
        crate::desktop_pipe_closed().await;
        std::fs::write(dir.join("pipe-closed"), "").unwrap();
        while !dir.join("proceed").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        state.sharing.shutdown().await;
        assert_eq!(network.inner.releases(), 1);
        std::fs::write(dir.join("router-released"), "").unwrap();
        let _ = recheck.await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_shutdown_finishes_without_changing_saved_preference() {
        check_cancelled_stop(false, true).await;
    }

    #[tokio::test]
    async fn enable_waits_for_cancelled_disable_to_finish() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let (release, waiting) = gate_retirement(&state).await;
        let app = state.clone();
        let disable = tokio::spawn(async move { app.sharing.disable(&app.pool).await });
        tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap()
            .unwrap();
        disable.abort();
        assert!(disable.await.unwrap_err().is_cancelled());

        let enable = state.sharing.enable(state.clone());
        tokio::pin!(enable);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut enable)
                .await
                .is_err(),
            "Enable overtook the still-retiring Disable"
        );
        assert_eq!(
            settings::get(&state.pool, ENABLED)
                .await
                .unwrap()
                .as_deref(),
            Some("0")
        );
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), enable)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            settings::get(&state.pool, ENABLED)
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            settings::get(&state.pool, PUBLIC_IP)
                .await
                .unwrap()
                .as_deref(),
            Some("1.1.1.1")
        );
        assert_eq!(
            state.sharing.public_origin().unwrap().as_str(),
            "https://1.1.1.1/"
        );
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn cancelled_startup_finishes_installing_workers() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        seed(&state, &[(RETRY_AT, &(now_ts() + 600).to_string())]).await;
        let gate = state.sharing.accept_certificates.lock().await;
        let app = state.clone();
        let start = tokio::spawn(async move { app.sharing.start_if_enabled(app.clone()).await });
        tokio::time::timeout(POLL_LIMIT, async {
            while state.sharing.public_origin().is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        start.abort();
        assert!(start.await.unwrap_err().is_cancelled());
        drop(gate);
        let workers = tokio::time::timeout(Duration::from_secs(2), state.sharing.workers.lock())
            .await
            .unwrap();
        assert!(workers.as_ref().is_some_and(|w| w.https.is_some()));
        drop(workers);
        assert_eq!(
            settings::get(&state.pool, ENABLED)
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            settings::get(&state.pool, PUBLIC_IP)
                .await
                .unwrap()
                .as_deref(),
            Some("1.1.1.1")
        );
        assert_eq!(
            state.sharing.public_origin().unwrap().as_str(),
            "https://1.1.1.1/"
        );
        state.sharing.shutdown().await;
    }

    async fn fixture_with_ca(dir: &Path) -> (AppState, tokio::net::TcpListener) {
        ca_setup(dir, fake([FIRST])).await
    }

    async fn ca_setup(
        dir: &Path,
        network: Arc<FakeNetwork>,
    ) -> (AppState, tokio::net::TcpListener) {
        let mut state = setup(dir, "127.0.0.1:0", None, network).await;
        let ca = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        Arc::make_mut(&mut state.cfg).acme_directory =
            format!("https://{}/directory", ca.local_addr().unwrap())
                .parse()
                .unwrap();
        (state, ca)
    }

    #[tokio::test]
    async fn forget_drains_paused_cache_write_before_enabling_again() {
        let dir = tempfile::tempdir().unwrap();
        // instant-acme stores credentials only after account creation succeeds.
        let (base, root, _) = super::super::acme::tests::test_ca().await;
        let mut state = fixture(dir.path(), "127.0.0.1:0", None).await;
        Arc::make_mut(&mut state.cfg).acme_directory = base.join("directory").unwrap();
        let (pause, writing, release) = tls::tests::CacheWritePause::new(root.path().to_owned());
        *state.sharing.cache_write_pause.lock().unwrap() = Some(pause);
        seed(&state, &[]).await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let old_account = tokio::time::timeout(Duration::from_secs(3), writing)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !old_account.exists(),
            "old write was not paused before touching disk"
        );
        let old_listener = state
            .sharing
            .workers
            .lock()
            .await
            .as_ref()
            .unwrap()
            .https
            .as_ref()
            .unwrap()
            .handle
            .clone();
        let old_addr = old_listener.listening().await.unwrap();
        let old = state.clone();
        let mut forget =
            tokio::spawn(async move { old.sharing.forget(&old.pool, &old.cfg.data_dir).await });
        tokio::time::timeout(POLL_LIMIT, async {
            while tokio::net::TcpStream::connect(old_addr).await.is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        // Use a different local directory URL so a new account cannot mask an old write.
        let ca = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut next = state.clone();
        Arc::make_mut(&mut next.cfg).acme_directory =
            format!("https://{}/directory", ca.local_addr().unwrap())
                .parse()
                .unwrap();
        let mut enable = tokio::spawn(async move { next.sharing.enable(next.clone()).await });
        let retired_too_soon = tokio::select! {
            _ = &mut forget => true,
            _ = &mut enable => true,
            _ = tokio::time::sleep(Duration::from_millis(200)) => false,
        };
        release.send(()).unwrap();
        assert!(
            !retired_too_soon,
            "Forget or Enable completed with the old cache write paused"
        );
        tokio::time::timeout(Duration::from_secs(3), forget)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), enable)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let new_attempt = tokio::time::timeout(Duration::from_secs(3), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(
            new_attempt.is_ok(),
            "Enable did not start the new ACME worker"
        );
        assert!(
            !old_account.exists(),
            "forgotten account was installed in the new cache"
        );
    }

    #[tokio::test]
    async fn recheck_starts_missing_worker_when_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let (state, ca) = fixture_with_ca(dir.path()).await;
        seed(&state, &[]).await;
        state.sharing.recheck(state.clone()).await.unwrap();
        let connection = tokio::time::timeout(Duration::from_secs(2), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(connection.is_ok(), "recheck did not start an ACME worker");
    }

    #[tokio::test]
    async fn recheck_starts_missing_listener_after_port_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let (mut state, ca) = fixture_with_ca(dir.path()).await;
        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
        Arc::make_mut(&mut state.cfg).bind_sharing = occupied.local_addr().unwrap();
        seed(&state, &[]).await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        assert!(state.sharing.status().port_in_use);
        drop(occupied);
        state.sharing.recheck(state.clone()).await.unwrap();
        let connection = tokio::time::timeout(Duration::from_secs(2), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(connection.is_ok(), "recheck did not restart the listener");
    }

    #[tokio::test]
    async fn recheck_restores_https_during_certificate_cooldown() {
        let dir = tempfile::tempdir().unwrap();
        let loopback = Ipv4Addr::LOCALHOST;
        let (mut state, ca) = ca_setup(dir.path(), fake([loopback])).await;
        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = occupied.local_addr().unwrap();
        Arc::make_mut(&mut state.cfg).bind_sharing = addr;
        let now = now_ts();
        seed(
            &state,
            &[
                (VERIFIED, &now.to_string()),
                (ISSUED, &now.to_string()),
                (EXPIRY, &(now + 30 * 86_400).to_string()),
            ],
        )
        .await;
        let ip = "127.0.0.1";
        settings::set(&state.pool, PUBLIC_IP, ip).await.unwrap();
        let pem = tls::tests::seed_cached_cert(
            &dir.path().join(IP_ACME_CACHE),
            &state.cfg.acme_directory,
            ip,
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        assert!(state.sharing.status().port_in_use);
        drop(occupied);

        let wait = state.sharing.recheck(state.clone()).await.unwrap_err();
        let handle = state
            .sharing
            .workers
            .lock()
            .await
            .as_ref()
            .unwrap()
            .https
            .as_ref()
            .expect("recheck did not restart HTTPS during cooldown")
            .handle
            .clone();
        tokio::time::timeout(Duration::from_secs(2), async {
            assert_eq!(handle.listening().await, Some(addr));
            while state.sharing.status().renew_at == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .add_root_certificate(reqwest::Certificate::from_pem(pem.as_bytes()).unwrap())
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let response = client
            .get(format!("https://{ip}:{}/healthz", addr.port()))
            .header(header::HOST, ip)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(wait > Duration::from_secs(86_390));
        assert!(!state.sharing.status().port_in_use);
        let order = tokio::time::timeout(Duration::from_millis(200), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(
            order.is_err(),
            "restoring HTTPS must not contact ACME during cooldown"
        );
    }

    #[tokio::test]
    async fn i3_returning_to_cached_ip_keeps_issuance_cooldown() {
        let dir = tempfile::tempdir().unwrap();
        let (state, ca) = fixture_with_ca(dir.path()).await;
        let issued = now_ts() - 3600;
        seed(
            &state,
            &[
                (VERIFIED, &issued.to_string()),
                (ISSUED, &issued.to_string()),
                (EXPIRY, &(issued + 160 * 3600).to_string()),
            ],
        )
        .await;
        tls::tests::seed_cached_cert(
            &dir.path().join(IP_ACME_CACHE),
            &state.cfg.acme_directory,
            &FIRST.to_string(),
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        change_address(&state, SECOND).await.unwrap();
        let _second_order = tokio::time::timeout(Duration::from_secs(2), ca.accept())
            .await
            .expect("a new IP must not inherit A's cooldown")
            .unwrap();
        change_address(&state, FIRST).await.unwrap();
        tokio::time::timeout(POLL_LIMIT, async {
            while state.sharing.status().renew_at == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("A's cache should be restored");
        assert!(matches!(state.sharing.status().cert, CertState::Pending));
        let wait = state.sharing.recheck(state.clone()).await;
        let early_order = tokio::time::timeout(Duration::from_millis(200), ca.accept()).await;
        state.sharing.shutdown().await;
        let wait = wait.expect_err("manual Recheck bypassed A's original issuance cooldown");
        assert!(wait.abs_diff(remaining(issued + 86_400)) < Duration::from_secs(2));
        assert!(early_order.is_err(), "ordered again before A's cooldown");
    }

    #[tokio::test]
    async fn i3_returning_to_failed_ip_keeps_its_retry_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let (state, ca) = fixture_with_ca(dir.path()).await;
        seed(&state, &[(FAILURES, "1")]).await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        // Drop A's directory connection to produce a real second failure.
        drop(
            tokio::time::timeout(Duration::from_secs(2), ca.accept())
                .await
                .unwrap()
                .unwrap(),
        );
        let deadline = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let CertState::Failed { retry_at, .. } = state.sharing.status().cert {
                    break retry_at;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!((1790..=1800).contains(&remaining(deadline).as_secs()));
        change_address(&state, SECOND).await.unwrap();
        let _second_order = tokio::time::timeout(Duration::from_secs(2), ca.accept())
            .await
            .expect("a new IP must not inherit A's backoff")
            .unwrap();
        change_address(&state, FIRST).await.unwrap();

        let early_order = tokio::time::timeout(Duration::from_millis(200), ca.accept()).await;
        let wait = state.sharing.recheck(state.clone()).await;
        assert!(
            early_order.is_err(),
            "scheduled order bypassed A's original backoff"
        );
        let wait = wait.expect_err("manual Recheck bypassed A's original backoff");
        assert!(wait.abs_diff(remaining(deadline)) < Duration::from_secs(2));
        // Approach, then pass the original deadline without issuing Recheck again.
        tokio::time::pause();
        tokio::time::advance(wait - Duration::from_secs(5)).await;
        tokio::time::resume();
        assert!(
            tokio::time::timeout(Duration::from_millis(200), ca.accept())
                .await
                .is_err()
        );
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(7)).await;
        tokio::time::resume();
        let retry = tokio::time::timeout(Duration::from_secs(2), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(
            retry.is_ok(),
            "scheduled retry did not run at A's original deadline"
        );
    }

    #[tokio::test]
    async fn i3_same_ip_on_another_acme_directory_has_its_own_backoff() {
        let dir = tempfile::tempdir().unwrap();
        let (state, ca) = fixture_with_ca(dir.path()).await;
        let deadline = now_ts() + 1800;
        seed(
            &state,
            &[(FAILURES, "2"), (RETRY_AT, &deadline.to_string())],
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        state.sharing.shutdown().await;

        let mut other = state.clone();
        other.sharing = Default::default();
        other.sharing.set_network(fake([FIRST]));
        Arc::make_mut(&mut other.cfg)
            .acme_directory
            .set_path("/other-directory");
        other.sharing.start_if_enabled(other.clone()).await.unwrap();
        let order = tokio::time::timeout(Duration::from_secs(2), ca.accept()).await;
        other.sharing.shutdown().await;
        assert!(
            order.is_ok(),
            "the new directory inherited the old directory's backoff"
        );

        let mut original = state;
        original.sharing = Default::default();
        original.sharing.set_network(fake([FIRST]));
        original
            .sharing
            .start_if_enabled(original.clone())
            .await
            .unwrap();
        let wait = original.sharing.recheck(original.clone()).await;
        original.sharing.shutdown().await;
        let wait = wait.expect_err("switching directories lost the original backoff");
        assert!(wait.abs_diff(remaining(deadline)) < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn recheck_respects_saved_backoff_without_workers() {
        let dir = tempfile::tempdir().unwrap();
        let (state, ca) = fixture_with_ca(dir.path()).await;
        seed(
            &state,
            &[(FAILURES, "2"), (RETRY_AT, &(now_ts() + 1800).to_string())],
        )
        .await;
        let wait = state.sharing.recheck(state.clone()).await;
        let early = tokio::time::timeout(Duration::from_millis(100), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(wait.unwrap_err() > Duration::from_secs(1700));
        assert!(early.is_err());
    }

    #[tokio::test]
    async fn recheck_wakes_scheduled_renewal() {
        let dir = tempfile::tempdir().unwrap();
        let (state, ca) = fixture_with_ca(dir.path()).await;
        seed(&state, &[(VERIFIED, "123")]).await;
        tls::tests::seed_cached_cert(
            &dir.path().join(IP_ACME_CACHE),
            &state.cfg.acme_directory,
            "1.1.1.1",
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        tokio::time::timeout(POLL_LIMIT, async {
            while !matches!(state.sharing.status().cert, CertState::Verified { not_after, .. } if not_after > now_ts()) {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), ca.accept())
                .await
                .is_err(),
            "cached certificate triggered an early order"
        );
        state.sharing.recheck(state.clone()).await.unwrap();
        let connection = tokio::time::timeout(Duration::from_secs(2), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(connection.is_ok(), "recheck did not wake scheduled renewal");
    }

    #[tokio::test]
    async fn recheck_without_cached_certificate_respects_manual_cooldown() {
        let dir = tempfile::tempdir().unwrap();
        let (state, ca) = fixture_with_ca(dir.path()).await;
        // Issued an hour ago, but the certificate cache is gone.
        let issued = (now_ts() - 3600).to_string();
        seed(
            &state,
            &[
                (ISSUED, &issued),
                (EXPIRY, &(now_ts() + 86_400 * 60).to_string()),
            ],
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let wait = state.sharing.recheck(state.clone()).await.unwrap_err();
        let early = tokio::time::timeout(Duration::from_millis(500), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(wait > Duration::from_secs(80_000), "{wait:?}");
        assert!(
            early.is_err(),
            "ordered a certificate during the manual cooldown"
        );
    }

    #[tokio::test]
    async fn recheck_orders_certificate_only_after_network_refresh_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST]);
        let (state, ca) = ca_setup(dir.path(), network.clone()).await;
        seed(&state, &[(VERIFIED, "123")]).await;
        tls::tests::seed_cached_cert(
            &dir.path().join(IP_ACME_CACHE),
            &state.cfg.acme_directory,
            "1.1.1.1",
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        tokio::time::timeout(POLL_LIMIT, async {
            while !matches!(state.sharing.status().cert, CertState::Verified { not_after, .. } if not_after > now_ts()) {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        wait_for_discoveries(&network, 1).await;
        let release = network.gate();
        let runtime = state.sharing.clone();
        let recheck_state = state.clone();
        let recheck = tokio::spawn(async move { runtime.recheck(recheck_state).await });
        let early = tokio::time::timeout(Duration::from_millis(300), ca.accept()).await;
        release.notify_one();
        recheck.await.unwrap().unwrap();
        let after = tokio::time::timeout(Duration::from_secs(2), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(
            early.is_err(),
            "certificate order started before network discovery finished"
        );
        assert!(
            after.is_ok(),
            "recheck did not order after network discovery finished"
        );
    }

    #[tokio::test]
    async fn rechecks_after_unverified_issuance_refresh_network_without_ordering_again() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST]);
        let (state, ca) = ca_setup(dir.path(), network.clone()).await;
        seed(&state, &[]).await;
        let not_after = now_ts() + 86_400 * 30;
        tls::tests::seed_cached_cert(
            &dir.path().join(IP_ACME_CACHE),
            &state.cfg.acme_directory,
            "1.1.1.1",
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        tokio::time::timeout(POLL_LIMIT, async {
            while state.sharing.status().renew_at == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        wait_for_discoveries(&network, 1).await;
        // The CA reused an authorization, but this IP has no saved verification.
        deliver_cert_event(
            &state,
            CertEvent::Issued {
                not_after,
                fresh_validation: false,
                renew_at: not_after - 86_400,
            },
        )
        .await;
        assert!(matches!(state.sharing.status().cert, CertState::Pending));
        let mut waits = Vec::new();
        for count in 2..=3 {
            waits.push(state.sharing.recheck(state.clone()).await);
            wait_for_discoveries(&network, count).await;
        }
        let extra_order = tokio::time::timeout(Duration::from_millis(200), ca.accept()).await;
        state.sharing.shutdown().await;
        let state = AppState {
            sharing: Default::default(),
            tunnel: Default::default(),
            ..state
        };
        state.sharing.set_network(fake([FIRST]));
        let restart_wait = state.sharing.recheck(state.clone()).await;
        assert!(matches!(state.sharing.status().cert, CertState::Pending));
        let restart_order = tokio::time::timeout(Duration::from_millis(200), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(
            extra_order.is_err(),
            "recheck contacted ACME after a successful order"
        );
        assert!(restart_order.is_err(), "cold recheck bypassed the cooldown");
        for wait in waits.into_iter().chain([restart_wait]) {
            assert!(wait.unwrap_err() > Duration::from_secs(86_390));
        }
    }

    #[tokio::test]
    async fn recheck_coalesces_while_attempt_is_in_flight() {
        let dir = tempfile::tempdir().unwrap();
        let (state, ca) = fixture_with_ca(dir.path()).await;
        seed(&state, &[]).await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let (first, _) = tokio::time::timeout(Duration::from_secs(2), ca.accept())
            .await
            .unwrap()
            .unwrap();
        // Leave the first TCP connection open but do not complete its TLS handshake.
        for _ in 0..5 {
            state.sharing.recheck(state.clone()).await.unwrap();
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(200), ca.accept())
                .await
                .is_err()
        );
        drop(first);
        tokio::time::timeout(POLL_LIMIT, async {
            while !matches!(state.sharing.status().cert, CertState::Failed { .. }) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(state.sharing.recheck(state.clone()).await.unwrap_err() > Duration::from_secs(890));
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn reenable_keeps_queued_issuance_only_for_same_ip() {
        for replacement in ["1.1.1.1", "9.9.9.9"] {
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
                    renew_at: expiry - 600,
                },
            )
            .await;
            let at = settings::read_i64(&state.pool, VERIFIED, 0).await.unwrap();
            let failures = settings::read_i64(&state.pool, FAILURES, -1).await.unwrap();
            let retry_at = settings::read_i64(&state.pool, RETRY_AT, -1).await.unwrap();
            let wait = state.sharing.recheck(state.clone()).await;
            let cert = state.sharing.status().cert;
            state.sharing.shutdown().await;
            if replacement == "1.1.1.1" {
                assert!(at > 0, "queued issuance did not persist verification");
                assert_eq!((failures, retry_at), (0, 0));
                assert!(wait.unwrap_err() > Duration::from_secs(7100));
                assert!(
                    matches!(cert, CertState::Verified { at: actual, not_after } if actual == at && not_after == expiry)
                );
            } else {
                assert_eq!((at, failures, retry_at), (0, -1, -1));
                assert!(wait.is_ok());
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
            "1.1.1.1",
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
        *runtime.meta.write().unwrap() = read_metadata(&state.pool).await.unwrap();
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
        let recheck_network = Arc::new(NetworkRefresh::default());
        let retiring = recheck_network.clone();
        *runtime.workers.lock().await = Some(Workers {
            network: tokio::spawn(async move { retiring.stop.notified().await }),
            recheck_network,
            socket: None,
            https: Some(Https {
                handle: Handle::new(),
                task: cert_worker,
                recheck: Arc::new(tls::Recheck::new(Instant::now())),
            }),
        });

        // Hold the sole connection until enable acquires its certificate guard
        // and the retiring worker tries to record its failure behind that guard.
        let conn = state.pool.acquire().await.unwrap();
        let generation = runtime
            .workers
            .lock()
            .await
            .as_ref()
            .unwrap()
            .recheck_network
            .clone();
        let enable = async {
            if replacement == "1.1.1.1" {
                runtime.enable(state.clone()).await
            } else {
                let decision = generation
                    .publish(0, Some(replacement.parse().unwrap()))
                    .await;
                runtime.readdress(state.clone(), generation, decision).await
            }
        };
        tokio::pin!(enable);
        assert!(futures_util::poll!(&mut enable).is_pending());
        tokio::time::timeout(POLL_LIMIT, async {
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
    async fn recheck_refreshes_network_during_certificate_backoff() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST]);
        let (state, ca) = ca_setup(dir.path(), network.clone()).await;
        let deadline = (now_ts() + 3600).to_string();
        seed(&state, &[(FAILURES, "3"), (RETRY_AT, &deadline)]).await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        wait_for_discoveries(&network, 1).await;
        let wait = state.sharing.recheck(state.clone()).await.unwrap_err();
        wait_for_discoveries(&network, 2).await;
        let early_attempt = tokio::time::timeout(Duration::from_millis(200), ca.accept()).await;
        state.sharing.shutdown().await;
        assert!(wait > Duration::from_secs(3000));
        assert_eq!(network.echo_flags(), [false, true]);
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
            .handle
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
            .apply_cert_event(
                &state.pool,
                CertEvent::Restored {
                    not_after: expiry,
                    renew_at: expiry - 600,
                },
            )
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
                    renew_at: expiry - 600,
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
                    renew_at: expiry - 600,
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

    async fn next_check(state: &AppState) -> Option<Ipv4Addr> {
        let refresh = active_refresh(state).await;
        let mut finished = refresh.finished.subscribe();
        let sequence = finished.borrow().sequence;
        advance_check().await;
        let decision = tokio::time::timeout(
            Duration::from_secs(3),
            finished.wait_for(|done| done.sequence > sequence),
        )
        .await
        .unwrap()
        .unwrap();
        decision.candidate
    }

    async fn advance_check() {
        tokio::time::pause();
        tokio::time::advance(CHECK_INTERVAL).await;
        tokio::time::resume();
    }

    async fn active_refresh(state: &AppState) -> Arc<NetworkRefresh> {
        state
            .sharing
            .workers
            .lock()
            .await
            .as_ref()
            .unwrap()
            .recheck_network
            .clone()
    }

    /// Ceiling for real-time polls; they return as soon as the condition holds.
    const POLL_LIMIT: Duration = Duration::from_secs(30);

    async fn wait_for_address(state: &AppState, ip: Ipv4Addr) {
        let reached = tokio::time::timeout(POLL_LIMIT, async {
            while state.sharing.status().address != Some(ip) {
                tokio::task::yield_now().await;
            }
            // Wait for the readdress transition to finish installing workers.
            drop(state.sharing.workers.lock().await);
        })
        .await;
        if reached.is_err() {
            let status = state.sharing.status();
            let decision = match state.sharing.workers.try_lock() {
                Ok(workers) => format!(
                    "{:?}",
                    workers.as_ref().map(|w| {
                        let d = w.recheck_network.finished.borrow();
                        (d.sequence, d.candidate)
                    })
                ),
                Err(_) => "workers locked (transition running)".into(),
            };
            panic!(
                "address never became {ip}: address={:?} enabled={} change={:?} decision={decision}",
                status.address, status.enabled, status.change
            );
        }
    }

    #[tokio::test]
    async fn enable_without_public_ip_keeps_listener_closed_and_reports_network() {
        let dir = tempfile::tempdir().unwrap();
        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = occupied.local_addr().unwrap();
        drop(occupied);
        let network = FakeNetwork::new(vec![Discovery {
            mapping: Mapping::NoGateway,
            ..Discovery::default()
        }]);
        let state = setup(dir.path(), &addr.to_string(), None, network).await;
        state.sharing.enable(state.clone()).await.unwrap();
        assert!(state.sharing.status().enabled);
        assert_eq!(
            state.sharing.status().network.mapping,
            Mapping::ListenerUnavailable
        );
        assert!(state.sharing.status().network.checked_at > 0);
        assert!(state.sharing.public_origin().is_none());
        assert!(TcpListener::bind(addr).is_ok());
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn enable_uses_discovered_ip_and_asks_echo_once() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        state.sharing.enable(state.clone()).await.unwrap();
        assert_eq!(
            state.sharing.public_origin().unwrap().as_str(),
            "https://1.1.1.1/"
        );
        assert_eq!(network.echo_flags(), [true]);
        next_check(&state).await;
        assert_eq!(network.echo_flags(), [true, false]);
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn ip_change_records_notice_and_previous_origin_and_resets_certificate_state() {
        let dir = tempfile::tempdir().unwrap();
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let network = fake([FIRST, SECOND, SECOND]);
        let state = setup(
            dir.path(),
            &socket.local_addr().unwrap().to_string(),
            None,
            network.clone(),
        )
        .await;
        seed(
            &state,
            &[
                (VERIFIED, "123"),
                (ISSUED, "123"),
                (EXPIRY, "456"),
                (FAILURES, "3"),
                (RETRY_AT, &(now_ts() + 3600).to_string()),
            ],
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        next_check(&state).await;
        next_check(&state).await;
        wait_for_address(&state, SECOND).await;
        let change = state.sharing.status().change.unwrap();
        assert!(change.at > 0);
        assert_eq!(
            change,
            AddressChange {
                from: "https://1.1.1.1".into(),
                to: Some("https://9.9.9.9".into()),
                at: change.at
            }
        );
        assert_eq!(state.sharing.previous_origins(), ["https://1.1.1.1"]);
        for key in [VERIFIED, EXPIRY, ISSUED, FAILURES, RETRY_AT] {
            assert!(
                settings::get(&state.pool, key).await.unwrap().is_none(),
                "{key} survived readdress"
            );
        }
        assert_eq!(
            state.sharing.public_origin().unwrap().as_str(),
            "https://9.9.9.9/"
        );
        assert!(matches!(state.sharing.status().cert, CertState::Pending));
        assert_eq!(network.echo_flags(), [false, false, false]);
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn previous_origins_keep_distinct_newest_entries_when_ips_repeat() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::db::test_pool().await;
        seed_legacy(&pool, dir.path()).await;
        Runtime::migrate_legacy(&pool, dir.path()).await.unwrap();
        let mut metadata = read_metadata(&pool).await.unwrap();
        let directory = Url::parse("file:///directory").unwrap();
        for ip in [FIRST, SECOND].into_iter().cycle().take(15) {
            metadata = save_address(
                &pool,
                &metadata.status,
                &metadata.previous_origins,
                ip,
                &directory,
            )
            .await
            .unwrap();
        }
        let expected = [
            "https://9.9.9.9",
            "https://1.1.1.1",
            "https://mypod.duckdns.org",
        ];
        assert_eq!(metadata.previous_origins, expected);
        let saved: Vec<String> = serde_json::from_str(
            &settings::get(&pool, PREVIOUS_ORIGINS)
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(saved, expected);
    }

    #[tokio::test]
    async fn previous_origins_keep_ten_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        state.sharing.enable(state.clone()).await.unwrap();
        for n in 2..=13 {
            change_address(&state, Ipv4Addr::new(1, 1, 1, n))
                .await
                .unwrap();
        }
        let expected: Vec<_> = (3..=12)
            .rev()
            .map(|n| format!("https://1.1.1.{n}"))
            .collect();
        assert_eq!(state.sharing.previous_origins(), expected);
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn flapping_ip_never_readdresses() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST, SECOND, FIRST, SECOND, FIRST]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        state.sharing.enable(state.clone()).await.unwrap();
        for _ in 0..4 {
            assert_eq!(next_check(&state).await, None);
            assert_eq!(state.sharing.status().address, Some(FIRST));
            assert_eq!(state.sharing.status().change, None);
        }
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn i1_change_just_after_routine_poll_is_confirmed_in_one_minute() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST, FIRST, SECOND, SECOND]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network).await;
        state.sharing.enable(state.clone()).await.unwrap();
        assert_eq!(next_check(&state).await, None); // Change occurs just after this poll.
        assert_eq!(next_check(&state).await, None); // First independent new reading.
        assert_eq!(state.sharing.status().address, Some(FIRST));
        let refresh = active_refresh(&state).await;
        let mut finished = refresh.finished.subscribe();
        let first = finished.borrow().sequence;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::time::resume();
        let decision = tokio::time::timeout(
            Duration::from_secs(2),
            finished.wait_for(|d| d.sequence > first),
        )
        .await
        .expect("confirmation should run 60 s after the first changed reading")
        .unwrap();
        assert_eq!(decision.candidate, Some(SECOND));
        wait_for_address(&state, SECOND).await;
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn i8_late_manual_confirmation_is_committed_once_unless_disable_wins() {
        for disable in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let network = GatedNetwork::new(fake([FIRST, SECOND, SECOND]), 3);
            let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
            state.sharing.enable(state.clone()).await.unwrap();
            assert_eq!(next_check(&state).await, None);
            let app = state.clone();
            let recheck = tokio::spawn(async move { app.sharing.recheck(app.clone()).await });
            network.wait_until_entered().await;
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(41)).await;
            tokio::time::resume();
            let _ = tokio::time::timeout(Duration::from_secs(2), recheck)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(state.sharing.status().address, Some(FIRST));
            if disable {
                let app = state.clone();
                let stop = tokio::spawn(async move { app.sharing.disable(&app.pool).await });
                tokio::time::timeout(POLL_LIMIT, async {
                    while state.sharing.status().enabled {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                network.resume.notify_one();
                stop.await.unwrap().unwrap();
                assert!(!state.sharing.status().enabled);
                assert_eq!(state.sharing.status().address, Some(FIRST));
                assert!(state.sharing.status().change.is_none());
                assert!(state.sharing.workers.lock().await.is_none());
            } else {
                network.resume.notify_one();
                wait_for_address(&state, SECOND).await;
                assert_eq!(state.sharing.previous_origins(), ["https://1.1.1.1"]);
                assert_eq!(
                    settings::get(&state.pool, PUBLIC_IP)
                        .await
                        .unwrap()
                        .as_deref(),
                    Some("9.9.9.9")
                );
            }
            state.sharing.shutdown().await;
        }
    }

    #[tokio::test]
    async fn ip_change_needs_two_consecutive_readings() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST, SECOND, SECOND]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        state.sharing.enable(state.clone()).await.unwrap();
        assert_eq!(next_check(&state).await, None);
        assert_eq!(state.sharing.status().address, Some(FIRST));
        assert_eq!(next_check(&state).await, Some(SECOND));
        wait_for_address(&state, SECOND).await;
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn recheck_discards_an_older_queued_address_change() {
        let dir = tempfile::tempdir().unwrap();
        let network = GatedNetwork::new(fake([FIRST, SECOND, SECOND, FIRST]), 3);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        seed(
            &state,
            &[
                (VERIFIED, "123"),
                (RETRY_AT, &(now_ts() + 3600).to_string()),
            ],
        )
        .await;
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let refresh = active_refresh(&state).await;
        next_check(&state).await;
        advance_check().await;
        network.wait_until_entered().await;
        let app = state.clone();
        let recheck = tokio::spawn(async move { app.sharing.recheck(app.clone()).await });
        tokio::time::timeout(POLL_LIMIT, async {
            while refresh.begin() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        network.resume.notify_one();
        // Recheck must see the fourth reading while the third reading's change is queued.
        let _ = recheck.await.unwrap();
        assert_eq!(network.inner.echo_flags(), [false, false, false, true]);
        // Give a queued erroneous transition time to acquire the lifecycle lock and commit.
        let stale =
            tokio::time::timeout(Duration::from_millis(250), wait_for_address(&state, SECOND))
                .await;
        assert!(stale.is_err(), "the older poll overwrote the newer Recheck");
        assert_eq!(
            settings::get(&state.pool, PUBLIC_IP)
                .await
                .unwrap()
                .as_deref(),
            Some("1.1.1.1")
        );
        assert_eq!(
            settings::get(&state.pool, VERIFIED)
                .await
                .unwrap()
                .as_deref(),
            Some("123")
        );
        assert!(state.sharing.status().change.is_none());
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn enable_retries_first_address_write_without_orphaning_discovery() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        sqlx::raw_sql(
            "CREATE TRIGGER reject_initial_address BEFORE INSERT ON settings
            WHEN NEW.key = 'sharing_public_ip' BEGIN SELECT RAISE(ABORT, 'reject first IP'); END;",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        state.sharing.enable(state.clone()).await.unwrap();
        assert_eq!(
            settings::get(&state.pool, ENABLED)
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
        assert!(settings::get(&state.pool, PUBLIC_IP)
            .await
            .unwrap()
            .is_none());
        assert!(state.sharing.status().enabled);
        assert_eq!(
            state.sharing.status().network.mapping,
            Mapping::ListenerUnavailable
        );
        assert!(state.sharing.public_origin().is_none());
        assert!(state
            .sharing
            .workers
            .lock()
            .await
            .as_ref()
            .is_some_and(|w| w.https.is_none() && !w.network.is_finished()));
        sqlx::raw_sql("DROP TRIGGER reject_initial_address")
            .execute(&state.pool)
            .await
            .unwrap();
        next_check(&state).await;
        wait_for_address(&state, FIRST).await;
        assert_running(&state, FIRST).await;
        state.sharing.shutdown().await;
        assert_eq!(network.releases(), 1);
    }

    #[tokio::test]
    async fn retiring_discovery_cannot_readdress_after_disable_forget_or_shutdown() {
        for action in ["disable", "forget", "shutdown"] {
            let dir = tempfile::tempdir().unwrap();
            let network = GatedNetwork::new(fake([FIRST, SECOND, SECOND]), 3);
            let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
            state.sharing.enable(state.clone()).await.unwrap();
            next_check(&state).await;
            advance_check().await;
            network.wait_until_entered().await;
            let refresh = active_refresh(&state).await;
            let app = state.clone();
            let stop = tokio::spawn(async move {
                match action {
                    "disable" => app.sharing.disable(&app.pool).await.unwrap(),
                    "forget" => app
                        .sharing
                        .forget(&app.pool, &app.cfg.data_dir)
                        .await
                        .unwrap(),
                    _ => app.sharing.shutdown().await,
                }
            });
            tokio::time::timeout(POLL_LIMIT, async {
                while state.sharing.status().enabled {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(!stop.is_finished());
            assert_eq!(network.inner.releases(), 0);
            network.resume.notify_one();
            tokio::time::timeout(Duration::from_secs(3), stop)
                .await
                .unwrap()
                .unwrap();
            assert!(state.sharing.workers.lock().await.is_none(), "{action}");
            assert_eq!(refresh.finished.borrow().candidate, Some(SECOND));
            assert_eq!(network.inner.releases(), 1, "{action}");
            assert_eq!(network.inner.echo_flags(), [true, false, false]);
            assert!(state.sharing.public_origin().is_none(), "{action}");
            assert!(
                settings::get(&state.pool, ADDRESS_CHANGE)
                    .await
                    .unwrap()
                    .is_none(),
                "{action}"
            );
            assert_eq!(
                settings::get(&state.pool, PUBLIC_IP)
                    .await
                    .unwrap()
                    .as_deref(),
                if action == "forget" {
                    None
                } else {
                    Some("1.1.1.1")
                }
            );
        }
    }

    #[tokio::test]
    async fn sharing_router_accepts_only_current_ip_host() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        for (ip, old) in [(FIRST, SECOND), (SECOND, FIRST)] {
            let router = sharing_router(state.clone(), ip);
            for (path, host, code) in [
                ("/healthz", ip.to_string(), 200),
                ("/healthz", format!("{ip}:443"), 200),
                ("/healthz", format!("{ip}:8443"), 404),
                ("/healthz", old.to_string(), 404),
                ("/settings", ip.to_string(), 404),
            ] {
                let request = Request::builder()
                    .uri(path)
                    .header(header::HOST, host)
                    .body(Body::empty())
                    .unwrap();
                assert_eq!(
                    router.clone().oneshot(request).await.unwrap().status(),
                    code
                );
            }
        }
    }

    #[tokio::test]
    async fn disable_forget_and_shutdown_release_the_mapping() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        state.sharing.enable(state.clone()).await.unwrap();
        state.sharing.disable(&state.pool).await.unwrap();
        assert_eq!(network.releases(), 1);
        state.sharing.enable(state.clone()).await.unwrap();
        change_address(&state, SECOND).await.unwrap();
        state.sharing.forget(&state.pool, dir.path()).await.unwrap();
        assert_eq!(network.releases(), 2);
        for key in [PUBLIC_IP, PREVIOUS_ORIGINS, ADDRESS_CHANGE] {
            assert!(settings::get(&state.pool, key).await.unwrap().is_none());
        }
        state.sharing.enable(state.clone()).await.unwrap();
        state.sharing.shutdown().await;
        assert_eq!(network.releases(), 3);
    }

    #[tokio::test]
    async fn dismiss_change_clears_the_notice() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        state.sharing.enable(state.clone()).await.unwrap();
        change_address(&state, SECOND).await.unwrap();
        assert!(state.sharing.status().change.is_some());
        state
            .sharing
            .dismiss_change(&state.pool, state.sharing.status().change.unwrap())
            .await
            .unwrap();
        assert!(settings::get(&state.pool, ADDRESS_CHANGE)
            .await
            .unwrap()
            .is_none());
        assert!(state.sharing.status().change.is_none());
        state.sharing.shutdown().await;
        let state = AppState {
            sharing: Default::default(),
            tunnel: Default::default(),
            ..state
        };
        state.sharing.set_network(fake([SECOND]));
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        assert!(state.sharing.status().change.is_none());
        assert_eq!(state.sharing.previous_origins(), ["https://1.1.1.1"]);
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn recheck_uses_first_public_ip_when_enable_found_none() {
        let dir = tempfile::tempdir().unwrap();
        let network = FakeNetwork::new(vec![
            Discovery::default(),
            Discovery {
                ip: Some(FIRST),
                mapping: Mapping::Mapped,
                ..Discovery::default()
            },
        ]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        state.sharing.enable(state.clone()).await.unwrap();
        assert!(state.sharing.public_origin().is_none());
        state.sharing.recheck(state.clone()).await.unwrap();
        assert_eq!(network.echo_flags(), [true, true]);
        assert_running(&state, FIRST).await;
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn enable_fills_in_migration_notice_without_replacing_it() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        let legacy = "https://mypod.duckdns.org";
        settings::set_many(
            &state.pool,
            &[
                (
                    ADDRESS_CHANGE,
                    &format!(r#"{{"from":"{legacy}","to":null,"at":123}}"#),
                ),
                (PREVIOUS_ORIGINS, &format!(r#"["{legacy}"]"#)),
            ],
        )
        .await
        .unwrap();
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        assert_eq!(state.sharing.status().change.as_ref().unwrap().to, None);
        state.sharing.enable(state.clone()).await.unwrap();
        assert_eq!(
            state.sharing.status().change,
            Some(AddressChange {
                from: legacy.into(),
                to: Some("https://1.1.1.1".into()),
                at: 123,
            })
        );
        assert_eq!(state.sharing.previous_origins(), [legacy]);
        state.sharing.shutdown().await;
    }

    async fn saved_settings(pool: &SqlitePool) -> Vec<(String, String, i64)> {
        sqlx::query_as("SELECT key, value, updated_at FROM settings ORDER BY key")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn legacy_duckdns_settings_migrate_once() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::db::test_pool().await;
        settings::set_many(
            &pool,
            &[
                (ENABLED, "1"),
                ("sharing_subdomain", "mypod"),
                (VERIFIED, "123"),
                (FAILURES, "3"),
                (ISSUED, "123"),
                (EXPIRY, "321"),
                (RETRY_AT, "456"),
            ],
        )
        .await
        .unwrap();
        let token = dir.path().join("sharing/duckdns-token");
        let cache = dir.path().join("sharing/acme");
        let unrelated = dir.path().join("sharing/keep");
        std::fs::create_dir_all(cache.join("x")).unwrap();
        std::fs::write(&token, "test token").unwrap();
        std::fs::write(&unrelated, "keep me").unwrap();
        let ip_cache = dir.path().join(IP_ACME_CACHE);
        std::fs::create_dir_all(&ip_cache).unwrap();
        let credentials = ip_cache.join("ip-account");
        std::fs::write(&credentials, "existing IP account").unwrap();

        Runtime::migrate_legacy(&pool, dir.path()).await.unwrap();
        assert_eq!(
            settings::get(&pool, ENABLED).await.unwrap().as_deref(),
            Some("0")
        );
        for key in [
            "sharing_subdomain",
            VERIFIED,
            ISSUED,
            EXPIRY,
            FAILURES,
            RETRY_AT,
        ] {
            assert!(
                settings::get(&pool, key).await.unwrap().is_none(),
                "{key} survived migration"
            );
        }
        let metadata = read_metadata(&pool).await.unwrap();
        assert_eq!(metadata.previous_origins, ["https://mypod.duckdns.org"]);
        let change = metadata.status.change.unwrap();
        assert_eq!(change.from, "https://mypod.duckdns.org");
        assert_eq!(change.to, None);
        assert!(change.at > 0);
        assert!(!token.exists());
        assert_eq!(
            std::fs::read_to_string(&credentials).as_deref().ok(),
            Some("existing IP account")
        );
        assert!(!cache.exists());
        assert_eq!(std::fs::read_to_string(&unrelated).unwrap(), "keep me");

        let migrated = saved_settings(&pool).await;
        Runtime::migrate_legacy(&pool, dir.path()).await.unwrap();
        assert_eq!(saved_settings(&pool).await, migrated);
    }

    #[tokio::test]
    async fn migration_without_legacy_settings_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::db::test_pool().await;
        settings::set_many(
            &pool,
            &[(ENABLED, "1"), (PUBLIC_IP, "1.1.1.1"), (VERIFIED, "123")],
        )
        .await
        .unwrap();
        let cache = dir.path().join(IP_ACME_CACHE);
        std::fs::create_dir_all(&cache).unwrap();
        let cert = cache.join("ip-cert");
        std::fs::write(&cert, "existing certificate").unwrap();
        let before = saved_settings(&pool).await;

        Runtime::migrate_legacy(&pool, dir.path()).await.unwrap();
        assert_eq!(saved_settings(&pool).await, before);
        assert_eq!(
            std::fs::read_to_string(&cert).unwrap(),
            "existing certificate"
        );
    }

    #[tokio::test]
    async fn first_ip_after_migration_fills_the_pending_change() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        settings::set_many(
            &state.pool,
            &[(ENABLED, "1"), ("sharing_subdomain", "mypod")],
        )
        .await
        .unwrap();
        Runtime::migrate_legacy(&state.pool, dir.path())
            .await
            .unwrap();
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        assert!(!state.sharing.status().enabled);
        assert!(network.echo_flags().is_empty());
        let pending = state.sharing.status().change.unwrap();
        assert_eq!(pending.to, None);

        state.sharing.enable(state.clone()).await.unwrap();
        assert_eq!(
            state.sharing.status().change,
            Some(AddressChange {
                to: Some("https://1.1.1.1".into()),
                ..pending
            })
        );
        assert_eq!(
            state.sharing.previous_origins(),
            ["https://mypod.duckdns.org"]
        );
        state.sharing.shutdown().await;
    }

    async fn reject_migration(pool: &SqlitePool) {
        sqlx::raw_sql("CREATE TRIGGER reject_address_change BEFORE INSERT ON settings
            WHEN NEW.key = 'sharing_address_change' BEGIN SELECT RAISE(ABORT, 'reject migration'); END;")
            .execute(pool).await.unwrap();
    }

    async fn seed_legacy(pool: &SqlitePool, data_dir: &Path) {
        settings::set_many(
            pool,
            &[
                (ENABLED, "1"),
                ("sharing_subdomain", "mypod"),
                (VERIFIED, "123"),
            ],
        )
        .await
        .unwrap();
        let sharing = data_dir.join("sharing");
        std::fs::create_dir_all(sharing.join("acme/x")).unwrap();
        std::fs::write(sharing.join("duckdns-token"), "test token").unwrap();
    }

    #[tokio::test]
    async fn migration_resumes_interrupted_cleanup_without_rewriting_settings() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::db::test_pool().await;
        seed_legacy(&pool, dir.path()).await;
        let sharing = dir.path().join("sharing");
        let token = sharing.join("duckdns-token");
        let cache = sharing.join("acme");
        let ip_cache = dir.path().join(IP_ACME_CACHE);
        std::fs::create_dir_all(&ip_cache).unwrap();
        let credentials = ip_cache.join("ip-account");
        std::fs::write(&credentials, "existing IP account").unwrap();
        // A directory at the token path makes removal fail even with elevated permissions.
        std::fs::remove_file(&token).unwrap();
        std::fs::create_dir(&token).unwrap();
        assert!(Runtime::migrate_legacy(&pool, dir.path()).await.is_err());
        assert_eq!(
            settings::get(&pool, ENABLED).await.unwrap().as_deref(),
            Some("0")
        );
        assert!(settings::get(&pool, "sharing_subdomain")
            .await
            .unwrap()
            .is_none());
        let notice_and_history = || async {
            saved_settings(&pool)
                .await
                .into_iter()
                .filter(|(key, _, _)| matches!(key.as_str(), ADDRESS_CHANGE | PREVIOUS_ORIGINS))
                .collect::<Vec<_>>()
        };
        let migrated = notice_and_history().await;
        assert_eq!(migrated.len(), 2);
        std::fs::remove_dir(&token).unwrap();
        std::fs::write(&token, "restored legacy token").unwrap();
        std::fs::create_dir_all(cache.join("x")).unwrap();

        Runtime::migrate_legacy(&pool, dir.path()).await.unwrap();
        assert!(!token.exists());
        assert!(!cache.exists());
        assert_eq!(notice_and_history().await, migrated);

        assert_eq!(
            std::fs::read_to_string(&credentials).as_deref().ok(),
            Some("existing IP account")
        );
        Runtime::migrate_legacy(&pool, dir.path()).await.unwrap();
        assert!(
            credentials.is_file(),
            "migration replay deleted IP credentials"
        );
    }

    #[tokio::test]
    async fn migration_pending_cleanup_blocks_enable() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        seed_legacy(&state.pool, dir.path()).await;
        let token = dir.path().join("sharing/duckdns-token");
        std::fs::remove_file(&token).unwrap();
        std::fs::create_dir(&token).unwrap();
        assert!(Runtime::migrate_legacy(&state.pool, dir.path())
            .await
            .is_err());
        assert!(state.sharing.enable(state.clone()).await.is_err());
        assert_eq!(
            settings::get(&state.pool, ENABLED)
                .await
                .unwrap()
                .as_deref(),
            Some("0")
        );
        assert!(network.echo_flags().is_empty());
        assert!(state.sharing.workers.lock().await.is_none());

        // Forget must also clear the pending cleanup so it cannot affect a subsequent install.
        state.sharing.forget(&state.pool, dir.path()).await.unwrap();
        assert!(saved_settings(&state.pool).await.is_empty());
    }

    #[tokio::test]
    async fn migration_keeps_legacy_files_if_the_settings_transaction_fails() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        let pool = &state.pool;
        seed_legacy(pool, dir.path()).await;
        let sharing = dir.path().join("sharing");
        reject_migration(pool).await;
        let before = saved_settings(pool).await;

        let result = Runtime::migrate_legacy(pool, dir.path()).await;
        assert!(result.unwrap_err().to_string().contains("reject migration"));
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        let result = state.sharing.enable(state.clone()).await;
        assert!(result.unwrap_err().to_string().contains("reject migration"));
        assert!(network.echo_flags().is_empty());
        assert_eq!(saved_settings(pool).await, before);
        assert!(sharing.join("duckdns-token").is_file());
        assert!(sharing.join("acme/x").is_dir());

        sqlx::raw_sql("DROP TRIGGER reject_address_change")
            .execute(pool)
            .await
            .unwrap();
        state.sharing.enable(state.clone()).await.unwrap();
        assert_eq!(network.echo_flags(), [true]);
        assert!(!sharing.join("duckdns-token").exists());
        assert_eq!(
            state.sharing.previous_origins(),
            ["https://mypod.duckdns.org"]
        );
        state.sharing.shutdown().await;

        let kept = dir.path().join(IP_ACME_CACHE).join("new-ip-cache");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, "keep me").unwrap();
        let before = saved_settings(pool).await;
        Runtime::migrate_legacy(pool, dir.path()).await.unwrap();
        assert_eq!(saved_settings(pool).await, before);
        assert!(kept.is_file());
        let state = AppState {
            sharing: Default::default(),
            tunnel: Default::default(),
            ..state
        };
        state.sharing.set_network(fake([FIRST]));
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        assert_eq!(
            state.sharing.public_origin().unwrap().as_str(),
            "https://1.1.1.1/"
        );
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn migration_does_not_recreate_forgotten_legacy_settings_on_restart() {
        let dir = tempfile::tempdir().unwrap();
        let state = fixture(dir.path(), "127.0.0.1:0", None).await;
        seed_legacy(&state.pool, dir.path()).await;
        reject_migration(&state.pool).await;
        assert!(Runtime::migrate_legacy(&state.pool, dir.path())
            .await
            .is_err());
        state.sharing.forget(&state.pool, dir.path()).await.unwrap();
        sqlx::raw_sql("DROP TRIGGER reject_address_change")
            .execute(&state.pool)
            .await
            .unwrap();

        Runtime::migrate_legacy(&state.pool, dir.path())
            .await
            .unwrap();
        assert!(saved_settings(&state.pool).await.is_empty());
        assert!(!dir.path().join("sharing").exists());
    }

    #[tokio::test]
    async fn legacy_sharing_does_not_discover_before_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let network = fake([FIRST]);
        let state = setup(dir.path(), "127.0.0.1:0", None, network.clone()).await;
        settings::set_many(
            &state.pool,
            &[(ENABLED, "1"), ("sharing_subdomain", "mypod")],
        )
        .await
        .unwrap();
        state.sharing.start_if_enabled(state.clone()).await.unwrap();
        state.sharing.recheck(state.clone()).await.unwrap();
        assert!(!state.sharing.status().enabled);
        assert!(network.echo_flags().is_empty());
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
        assert!(state.sharing.enable(state.clone()).await.is_err());
        assert_eq!(
            settings::get(&state.pool, "sharing_enabled")
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
    }
}
