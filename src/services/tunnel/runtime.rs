use super::{
    delivery::DeliverySchedule,
    launcher::{stop_requested, Cloudflared, ExitedBeforeDiscovery, Launcher, Running},
    registry::{commit_origin, Commit},
    verify::{probe, verify},
};
use crate::{
    config::Config,
    db::{
        now_ts,
        publish_events::{record, EventKind},
        settings,
    },
    error::AppResult,
    services::{notify, sharing::runtime::AddressChange},
    setup::tools::install_cloudflared,
    state::AppState,
};
use reqwest::Client;
use sqlx::SqlitePool;
use std::{
    net::SocketAddr,
    path::Path,
    sync::{Arc, RwLock, Weak},
    time::Duration,
};
use tokio::{
    sync::{watch, Mutex, OwnedMutexGuard},
    task::JoinHandle,
    time::{self, Instant},
};
use url::{Position, Url};

const ANNOUNCED_REV_KEY: &str = "tunnel_announced_rev";
const HEALTH_INTERVAL: Duration = Duration::from_secs(60);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);
const PROCESS_BACKOFF_CAP: i64 = 5 * 60;
const PROVISIONING_BACKOFF_MIN: i64 = 15 * 60;
const PROVISIONING_BACKOFF_CAP: i64 = 60 * 60;

#[derive(Clone, Debug, Default)]
pub struct TunnelStatus {
    pub enabled: bool,
    pub state: TunnelState,
    pub origin: Option<Url>,
    rev: Option<u64>,
    pub change: Option<AddressChange>,
    pub last_error: Option<String>,
    pub since: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TunnelState {
    #[default]
    Off,
    Installing,
    Starting,
    Verifying,
    Online,
    Reconnecting {
        retry_at: i64,
    },
    Unavailable,
}

#[derive(Default)]
struct Metadata {
    status: TunnelStatus,
    verification_origin: Option<Url>,
    // Keep the cache policy restricted until the child has stopped.
    restrict_cache: bool,
    history: Vec<String>,
    notify_floor: Option<u64>,
}

pub(crate) struct Publication {
    pub enabled: bool,
    pub active: Option<(Url, Vec<String>, u64)>,
    pub notify_floor: Option<u64>,
}

#[derive(Default)]
pub struct Runtime {
    target: Option<SocketAddr>,
    // One lock orders commands, registry commits and visible state transitions.
    transition: Arc<Mutex<Option<Worker>>>,
    meta: RwLock<Metadata>,
    #[cfg(test)]
    launcher: RwLock<Option<Arc<dyn Launcher>>>,
    #[cfg(test)]
    pub(super) activation_pause: Mutex<Option<ActivationPause>>,
}

#[cfg(test)]
type ActivationPause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

struct Worker {
    stop: watch::Sender<bool>,
    join: JoinHandle<()>,
}

impl Runtime {
    pub fn with_target(target: SocketAddr) -> Self {
        Self {
            target: Some(target),
            ..Self::default()
        }
    }

    pub async fn start_if_enabled(self: &Arc<Self>, state: AppState) -> AppResult<()> {
        self.start(state, false).await
    }

    #[allow(dead_code, reason = "sharing controls use this runtime API")]
    pub async fn enable(self: &Arc<Self>, state: AppState) -> AppResult<()> {
        self.start(state, true).await
    }

    async fn start(self: &Arc<Self>, state: AppState, enable: bool) -> AppResult<()> {
        let mut worker = self.transition.lock().await;
        if let Some(existing) = worker.as_mut() {
            if !*existing.stop.borrow() && !existing.join.is_finished() {
                return Ok(());
            }
            self.stop_worker(&mut worker).await;
        }
        let AppState { pool, cfg, .. } = state;
        let announced = match settings::get(&pool, ANNOUNCED_REV_KEY).await? {
            Some(rev) => Some(rev.parse::<u64>().map_err(anyhow::Error::from)?),
            // Older databases only tracked persisted delivery attempts.
            None => sqlx::query_scalar::<_, Option<i64>>(
                "SELECT MAX(rev) FROM publish_events WHERE kind = 'PUBLIC_URL_CHANGED' AND attempts > 0",
            )
            .fetch_one(&pool)
            .await?
            .and_then(|rev| u64::try_from(rev).ok()),
        };
        let notify_floor = {
            let mut meta = self.meta.write().unwrap();
            meta.notify_floor = meta.notify_floor.max(announced);
            meta.notify_floor
        };
        if !enable && cfg.public_base_url.is_some() {
            return Ok(());
        }
        if !enable && settings::get(&pool, "tunnel_enabled").await?.as_deref() != Some("1") {
            return Ok(());
        }
        let history = load_history(&pool).await?;
        let change = load_change(&pool).await?;
        let client = http_builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(anyhow::Error::from)?;
        let publisher = notify::publisher_client(http_builder()).map_err(anyhow::Error::from)?;
        if enable {
            settings::set_many(&pool, &[("tunnel_enabled", "1")]).await?;
        }
        record(&pool, EventKind::TunnelStarted, None, None, "none").await?;
        *self.meta.write().unwrap() = Metadata {
            status: TunnelStatus {
                enabled: true,
                state: TunnelState::Starting,
                change,
                since: now_ts(),
                ..Default::default()
            },
            restrict_cache: true,
            history,
            notify_floor,
            ..Default::default()
        };
        let (stop, cancelled) = watch::channel(false);
        let supervisor = Supervisor {
            runtime: Arc::downgrade(self),
            target: self.target,
            cfg,
            pool,
            client,
            publisher,
            cancelled,
            #[cfg(test)]
            launcher: self.launcher.read().unwrap().clone(),
        };
        *worker = Some(Worker {
            stop,
            join: tokio::spawn(supervisor.run()),
        });
        Ok(())
    }

    #[allow(dead_code, reason = "sharing controls use this runtime API")]
    pub async fn disable(&self, pool: &SqlitePool) -> AppResult<()> {
        let mut worker = self.transition.lock().await;
        self.disable_locked(pool, &mut worker).await
    }

    #[allow(dead_code, reason = "sharing controls use this runtime API")]
    async fn disable_locked(
        &self,
        pool: &SqlitePool,
        worker: &mut Option<Worker>,
    ) -> AppResult<()> {
        settings::set_many(pool, &[("tunnel_enabled", "0")]).await?;
        self.stop_worker(worker).await;
        Ok(())
    }

    #[allow(dead_code, reason = "sharing controls use this runtime API")]
    pub async fn forget(&self, pool: &SqlitePool, data_dir: &Path) -> AppResult<()> {
        let mut worker = self.transition.lock().await;
        self.disable_locked(pool, &mut worker).await?;
        sqlx::query("DELETE FROM settings WHERE key GLOB 'tunnel_*' AND key NOT IN ('tunnel_rev', 'tunnel_announced_rev')")
            .execute(pool)
            .await?;
        {
            let mut meta = self.meta.write().unwrap();
            *meta = Metadata {
                notify_floor: meta.notify_floor,
                ..Default::default()
            };
        }
        match tokio::fs::remove_dir_all(data_dir.join("tunnel")).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    pub async fn shutdown(&self) {
        let mut worker = self.transition.lock().await;
        self.stop_worker(&mut worker).await;
    }

    async fn stop_worker(&self, worker: &mut Option<Worker>) {
        {
            let mut meta = self.meta.write().unwrap();
            meta.verification_origin = None;
            meta.status = TunnelStatus {
                since: now_ts(),
                ..Default::default()
            };
        }
        if let Some(worker) = worker.as_mut() {
            worker.stop.send_replace(true);
            if let Err(error) = (&mut worker.join).await {
                tracing::warn!(%error, "tunnel worker stopped unexpectedly");
            }
        }
        *worker = None;
        self.meta.write().unwrap().restrict_cache = false;
    }

    pub fn status(&self) -> TunnelStatus {
        self.meta.read().unwrap().status.clone()
    }

    pub(crate) fn restrict_cache(&self) -> bool {
        self.meta.read().unwrap().restrict_cache
    }

    pub(crate) fn verification_origin_for_host(&self, host: &str) -> Option<Url> {
        // Host only selects the launcher-discovered URL; it never supplies an origin.
        let meta = self.meta.read().unwrap();
        let origin = meta.verification_origin.as_ref()?;
        origin[Position::BeforeHost..Position::AfterPort]
            .eq_ignore_ascii_case(host)
            .then(|| origin.clone())
    }

    pub fn public_origin(&self) -> Option<Url> {
        self.meta.read().unwrap().status.origin.clone()
    }

    // The durable revision can advance before the verified address is visible.
    pub(crate) fn publication(&self) -> Publication {
        let meta = self.meta.read().unwrap();
        Publication {
            enabled: meta.status.enabled,
            active: meta
                .status
                .origin
                .clone()
                .zip(meta.status.rev)
                .map(|(origin, rev)| (origin, meta.history.clone(), rev)),
            notify_floor: meta.notify_floor,
        }
    }

    #[allow(dead_code, reason = "sharing controls use this runtime API")]
    pub fn previous_origins(&self) -> Vec<String> {
        self.meta.read().unwrap().history.clone()
    }

    #[allow(dead_code, reason = "sharing controls use this runtime API")]
    pub async fn dismiss_change(
        &self,
        pool: &SqlitePool,
        expected: AddressChange,
    ) -> AppResult<()> {
        let _transition = self.transition.lock().await;
        if self.meta.read().unwrap().status.change.as_ref() == Some(&expected) {
            sqlx::query("DELETE FROM settings WHERE key = 'tunnel_change'")
                .execute(pool)
                .await?;
            self.meta.write().unwrap().status.change = None;
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn set_launcher(&self, l: Arc<dyn Launcher>) {
        *self.launcher.write().unwrap() = Some(l);
    }
}

struct Supervisor {
    target: Option<SocketAddr>,
    runtime: Weak<Runtime>,
    cfg: Arc<Config>,
    pool: SqlitePool,
    client: Client,
    publisher: Client,
    cancelled: watch::Receiver<bool>,
    #[cfg(test)]
    launcher: Option<Arc<dyn Launcher>>,
}

impl Supervisor {
    async fn cancelled(&self) {
        stop_requested(self.cancelled.clone()).await;
    }

    async fn lock(&self) -> Option<(Arc<Runtime>, OwnedMutexGuard<Option<Worker>>)> {
        let runtime = self.runtime.upgrade()?;
        tokio::select! {
            biased;
            _ = self.cancelled() => None,
            guard = runtime.transition.clone().lock_owned() => Some((runtime, guard)),
        }
    }

    async fn phase(
        &self,
        state: TunnelState,
        error: Option<&str>,
        candidate: Option<&Url>,
    ) -> bool {
        let Some((runtime, _guard)) = self.lock().await else {
            return false;
        };
        let mut meta = runtime.meta.write().unwrap();
        meta.status.state = state;
        meta.status.since = now_ts();
        meta.status.origin = None;
        meta.status.rev = None;
        meta.verification_origin = candidate.cloned();
        if let Some(error) = error {
            meta.status.last_error = Some(error.to_owned());
        }
        true
    }

    async fn prepare_launcher(&self) -> anyhow::Result<Option<Arc<dyn Launcher>>> {
        #[cfg(test)]
        if let Some(launcher) = &self.launcher {
            return Ok(Some(launcher.clone()));
        }
        let target: SocketAddr = match self.target {
            Some(target) => target,
            None => self.cfg.bind_public.parse()?,
        };
        anyhow::ensure!(target.ip().is_loopback(), "public bind must be loopback");
        let mut binary = self.cfg.cloudflared_path.clone();
        if !tokio::fs::try_exists(&binary).await? {
            if !self.phase(TunnelState::Installing, None, None).await {
                return Ok(None);
            }
            // A missing override does not authorize writes outside the managed tools directory.
            binary = install_cloudflared(&self.cfg.data_dir.join("tools")).await?;
        }
        Ok(Some(Arc::new(Cloudflared {
            binary,
            target,
            home: self.cfg.data_dir.join("tunnel"),
        })))
    }

    async fn launch(&self) -> anyhow::Result<Option<Box<dyn Running>>> {
        let launcher = tokio::select! {
            biased;
            _ = self.cancelled() => return Ok(None),
            launcher = self.prepare_launcher() => launcher?,
        };
        let Some(launcher) = launcher else {
            return Ok(None);
        };
        if !self.phase(TunnelState::Starting, None, None).await {
            return Ok(None);
        }
        // The launcher owns graceful cleanup once its child has spawned.
        launcher.start_until_cancelled(self.cancelled.clone()).await
    }

    async fn run(self) {
        let mut process_backoff = 1;
        let mut provisioning_backoff = PROVISIONING_BACKOFF_MIN;
        let mut delivery = None;
        loop {
            let (process, failure) = match self.launch().await {
                Ok(Some(mut process)) => {
                    provisioning_backoff = PROVISIONING_BACKOFF_MIN;
                    let failure = self.connected(&mut *process, &mut delivery).await;
                    (Some(process), failure)
                }
                Ok(None) => break,
                Err(error) => {
                    let failure = if let Some(exit) = error.downcast_ref::<ExitedBeforeDiscovery>()
                    {
                        match exit.provisioning {
                            Some(failure) => Failure::Provisioning(failure.reason()),
                            None => Failure::Disconnected {
                                stable: false,
                                error: PROCESS_STOPPED,
                            },
                        }
                    } else {
                        tracing::warn!(%error, "could not launch cloudflared");
                        Failure::Unavailable("Không thể khởi động tunnel.")
                    };
                    (None, Some(failure))
                }
            };
            let mut retry = None;
            if let Some(failure) = failure {
                let (reconnecting, event, error, backoff, cap) = match failure {
                    Failure::Provisioning(error) => (
                        true,
                        EventKind::PublishingUnavailable,
                        error,
                        &mut provisioning_backoff,
                        PROVISIONING_BACKOFF_CAP,
                    ),
                    Failure::Unavailable(error) => (
                        false,
                        EventKind::PublishingUnavailable,
                        error,
                        &mut process_backoff,
                        PROCESS_BACKOFF_CAP,
                    ),
                    Failure::Disconnected { stable, error } => {
                        if stable {
                            process_backoff = 1;
                        }
                        (
                            true,
                            EventKind::TunnelDisconnected,
                            error,
                            &mut process_backoff,
                            PROCESS_BACKOFF_CAP,
                        )
                    }
                };
                let delay = *backoff;
                *backoff = (delay * 2).min(cap);
                let state = if reconnecting {
                    TunnelState::Reconnecting {
                        retry_at: now_ts() + delay,
                    }
                } else {
                    TunnelState::Unavailable
                };
                if self.phase(state, Some(error), None).await {
                    self.log(event, process.as_ref().map(|p| p.origin()), None)
                        .await;
                    retry = Some((reconnecting, delay));
                }
            }
            if let Some(process) = process {
                process.stop().await;
            }
            let Some((reconnecting, delay)) = retry else {
                break;
            };
            let retry_at = Instant::now() + Duration::from_secs(delay as u64);
            if reconnecting {
                self.phase(
                    TunnelState::Reconnecting {
                        retry_at: now_ts() + delay,
                    },
                    None,
                    None,
                )
                .await;
            }
            self.log(EventKind::TunnelReconnecting, None, None).await;
            tokio::select! {
                _ = self.cancelled() => break,
                _ = time::sleep_until(retry_at) => {},
            }
        }
    }

    async fn connected(
        &self,
        process: &mut dyn Running,
        delivery: &mut Option<DeliverySchedule>,
    ) -> Option<Failure> {
        let origin = process.origin().clone();
        if !self
            .phase(TunnelState::Verifying, None, Some(&origin))
            .await
        {
            return None;
        }
        let check = async {
            let probe = probe(&self.pool).await?;
            verify(&self.client, &origin, probe, Duration::from_secs(120))
                .await
                .map_err(anyhow::Error::from)?;
            Ok::<_, crate::error::AppError>(())
        };
        tokio::select! {
            biased;
            _ = self.cancelled() => return None,
            result = process.exited() => return Some(disconnected(result, false)),
            result = check => if let Err(error) = result {
                tracing::warn!(%error, "could not verify the tunnel");
                return Some(Failure::Unavailable("Không thể kiểm tra địa chỉ công khai."));
            },
        }
        match self.activate(&origin, delivery).await {
            Ok(true) => {}
            Ok(false) => return None,
            Err(error) => {
                tracing::warn!(%error, "could not save the tunnel origin");
                return Some(Failure::Unavailable("Không thể lưu địa chỉ công khai."));
            }
        }
        let started = Instant::now();
        let delivery = delivery
            .as_mut()
            .expect("verified origin has a delivery schedule");
        let mut exited = std::pin::pin!(process.exited());
        let mut health = std::pin::pin!(self.health(&origin, started));
        loop {
            let result = tokio::select! {
                biased;
                _ = self.cancelled() => return None,
                result = &mut exited => return Some(disconnected(result, started.elapsed() >= HEALTH_INTERVAL)),
                stable = &mut health => return Some(Failure::Disconnected { stable, error: "Địa chỉ công khai không phản hồi." }),
                result = async {
                    delivery.ready().await;
                    if delivery.awaiting_record() {
                        None
                    } else {
                        Some(self.announce(&delivery.payload).await)
                    }
                } => result,
            };
            if let Some(result) = result {
                delivery.received(result);
            }
            // Do not drop the result transaction on an exit or shutdown signal.
            // On an error retain the completed POST and retry its write, not its send.
            delivery.acknowledge(&self.pool).await;
        }
    }

    async fn announce(&self, payload: &notify::Payload) -> notify::Delivery {
        // Once visible, persist the fence before a POST can reach ntfy. Its acknowledgement
        // may never reach us, so delivery attempts alone cannot restore the fence on restart.
        if let Err(error) =
            settings::set_many(&self.pool, &[(ANNOUNCED_REV_KEY, &payload.rev.to_string())]).await
        {
            tracing::warn!(%error, "could not record the announced tunnel revision");
            return notify::Delivery::Failed(
                "could not record the announced tunnel revision".into(),
            );
        }
        notify::publish(
            &self.publisher,
            &self.cfg.ntfy_url,
            &self.cfg.data_dir,
            &self.pool,
            payload,
        )
        .await
    }

    async fn activate(
        &self,
        origin: &Url,
        delivery: &mut Option<DeliverySchedule>,
    ) -> AppResult<bool> {
        let Some((runtime, _guard)) = self.lock().await else {
            return Ok(false);
        };
        let origin_text = origin.origin().ascii_serialization();
        let rev = match commit_origin(&self.pool, origin).await? {
            Commit::Changed { rev, .. } => rev,
            Commit::Unchanged => {
                let rev = settings::get_or(&self.pool, "tunnel_rev", "0")
                    .await?
                    .parse()
                    .map_err(anyhow::Error::from)?;
                record(
                    &self.pool,
                    EventKind::TunnelRecovered,
                    Some(&origin_text),
                    Some(rev),
                    "none",
                )
                .await?;
                rev
            }
        };
        #[cfg(test)]
        if let Some((committed, resume)) = runtime.activation_pause.lock().await.take() {
            let _ = committed.send(());
            let _ = resume.await;
        }
        let persisted = if delivery.as_ref().is_none_or(|sent| sent.payload.rev != rev) {
            let change = load_change(&self.pool).await?;
            let history = load_history(&self.pool).await?;
            *delivery = Some(DeliverySchedule::load(&self.pool, origin_text, rev).await?);
            Some((change, history))
        } else {
            None
        };
        let mut meta = runtime.meta.write().unwrap();
        if let Some((change, history)) = persisted {
            meta.status.change = change;
            meta.history = history;
        }
        meta.verification_origin = None;
        meta.status.origin = Some(origin.clone());
        meta.status.rev = Some(rev);
        meta.notify_floor = Some(rev).max(meta.notify_floor);
        meta.status.state = TunnelState::Online;
        meta.status.since = now_ts();
        meta.status.last_error = None;
        Ok(true)
    }

    async fn health(&self, origin: &Url, started: Instant) -> bool {
        let health = origin.join("/healthz").expect("HTTP tunnel origin");
        let mut failed_since = None;
        let mut checked_healthy = false;
        let mut tick = time::interval_at(started + HEALTH_INTERVAL, HEALTH_INTERVAL);
        tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let response = self.client.get(health.clone()).send().await;
            if response.is_ok_and(|r| r.status() == reqwest::StatusCode::OK) {
                failed_since = None;
                checked_healthy = true;
            } else if health_threshold_reached(
                &mut failed_since,
                Instant::now(),
                self.cfg.tunnel_health_fail,
            ) {
                return checked_healthy;
            }
        }
    }

    async fn log(&self, event: EventKind, origin: Option<&Url>, rev: Option<u64>) {
        if let Err(error) = record(&self.pool, event, origin.map(Url::as_str), rev, "none").await {
            tracing::warn!(%error, ?event, "could not record tunnel event");
        }
    }
}

pub(super) fn health_threshold_reached(
    first_failure: &mut Option<Instant>,
    now: Instant,
    threshold: Duration,
) -> bool {
    match first_failure {
        Some(first) => now - *first >= threshold,
        None => {
            *first_failure = Some(now);
            false
        }
    }
}

enum Failure {
    Provisioning(&'static str),
    Unavailable(&'static str),
    Disconnected { stable: bool, error: &'static str },
}

const PROCESS_STOPPED: &str = "Tiến trình tunnel đã dừng.";

fn disconnected(result: anyhow::Result<()>, stable: bool) -> Failure {
    if let Err(error) = result {
        tracing::warn!(%error, "cloudflared stopped");
    }
    Failure::Disconnected {
        stable,
        error: PROCESS_STOPPED,
    }
}

fn http_builder() -> reqwest::ClientBuilder {
    let builder = Client::builder().timeout(CLIENT_TIMEOUT);
    #[cfg(test)]
    let builder = builder.no_proxy();
    builder
}

async fn load_change(pool: &SqlitePool) -> AppResult<Option<AddressChange>> {
    Ok(settings::get(pool, "tunnel_change")
        .await?
        .map(|json| serde_json::from_str(&json))
        .transpose()?)
}

async fn load_history(pool: &SqlitePool) -> AppResult<Vec<String>> {
    Ok(serde_json::from_str(
        &settings::get_or(pool, "tunnel_previous_origins", "[]").await?,
    )?)
}
