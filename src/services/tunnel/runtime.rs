use super::{
    launcher::{stop_requested, Cloudflared, ExitedBeforeDiscovery, Launcher, Running},
    registry::{commit_origin, Commit},
    verify::{probe, verify},
};
use crate::{
    config::Config,
    db::{
        now_ts,
        publish_events::{self, record, EventKind},
        settings,
    },
    error::AppResult,
    services::{
        notify::{self, Delivery, Payload},
        sharing::runtime::AddressChange,
    },
    setup::tools::install_cloudflared,
    state::AppState,
};
use reqwest::Client;
use sqlx::SqlitePool;
use std::{
    path::Path,
    sync::{Arc, RwLock, Weak},
    time::Duration,
};
use tokio::{
    sync::{watch, Mutex, OwnedMutexGuard},
    task::JoinHandle,
    time::{self, Instant},
};
use url::Url;

const HEALTH_INTERVAL: Duration = Duration::from_secs(60);
const REPUBLISH_INTERVAL: Duration = Duration::from_secs(6 * 3600);
const DELIVERY_RETRIES: [u64; 4] = [60, 300, 900, 3600];
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default)]
pub struct TunnelStatus {
    pub enabled: bool,
    pub state: TunnelState,
    pub origin: Option<Url>,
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
    history: Vec<String>,
}

#[derive(Default)]
pub struct Runtime {
    // One lock orders commands, registry commits and visible state transitions.
    transition: Arc<Mutex<Option<Worker>>>,
    meta: RwLock<Metadata>,
    #[cfg(test)]
    launcher: RwLock<Option<Arc<dyn Launcher>>>,
}

struct Worker {
    stop: watch::Sender<bool>,
    join: JoinHandle<()>,
}

impl Runtime {
    pub async fn start_if_enabled(self: &Arc<Self>, state: AppState) -> AppResult<()> {
        self.start(state, false).await
    }

    pub async fn enable(self: &Arc<Self>, state: AppState) -> AppResult<()> {
        self.start(state, true).await
    }

    async fn start(self: &Arc<Self>, state: AppState, enable: bool) -> AppResult<()> {
        let mut worker = self.transition.lock().await;
        if let Some(existing) = worker.as_mut() {
            if !*existing.stop.borrow() && !existing.join.is_finished() {
                return Ok(());
            }
            Self::stop_worker(&mut worker).await;
        }
        let AppState { pool, cfg, .. } = state;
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
            history,
        };
        let (stop, cancelled) = watch::channel(false);
        let supervisor = Supervisor {
            runtime: Arc::downgrade(self),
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

    pub async fn disable(&self, pool: &SqlitePool) -> AppResult<()> {
        let mut worker = self.transition.lock().await;
        self.disable_locked(pool, &mut worker).await
    }

    async fn disable_locked(
        &self,
        pool: &SqlitePool,
        worker: &mut Option<Worker>,
    ) -> AppResult<()> {
        settings::set_many(pool, &[("tunnel_enabled", "0")]).await?;
        self.mark_off();
        Self::stop_worker(worker).await;
        Ok(())
    }

    pub async fn forget(&self, pool: &SqlitePool, data_dir: &Path) -> AppResult<()> {
        let mut worker = self.transition.lock().await;
        self.disable_locked(pool, &mut worker).await?;
        sqlx::query("DELETE FROM settings WHERE key GLOB 'tunnel_*'")
            .execute(pool)
            .await?;
        *self.meta.write().unwrap() = Metadata::default();
        match tokio::fs::remove_dir_all(data_dir.join("tunnel")).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    pub async fn shutdown(&self) {
        let mut worker = self.transition.lock().await;
        self.mark_off();
        Self::stop_worker(&mut worker).await;
    }

    fn mark_off(&self) {
        let mut meta = self.meta.write().unwrap();
        meta.status = TunnelStatus {
            since: now_ts(),
            ..Default::default()
        };
    }

    async fn stop_worker(worker: &mut Option<Worker>) {
        if let Some(worker) = worker.as_mut() {
            worker.stop.send_replace(true);
            if let Err(error) = (&mut worker.join).await {
                tracing::warn!(%error, "tunnel worker stopped unexpectedly");
            }
        }
        *worker = None;
    }

    pub fn status(&self) -> TunnelStatus {
        self.meta.read().unwrap().status.clone()
    }

    pub fn public_origin(&self) -> Option<Url> {
        self.meta.read().unwrap().status.origin.clone()
    }

    pub fn previous_origins(&self) -> Vec<String> {
        self.meta.read().unwrap().history.clone()
    }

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

    async fn phase(&self, state: TunnelState, error: Option<&str>) -> bool {
        let Some((runtime, _guard)) = self.lock().await else {
            return false;
        };
        let mut meta = runtime.meta.write().unwrap();
        meta.status.state = state;
        meta.status.since = now_ts();
        meta.status.origin = None;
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
        let target: std::net::SocketAddr = self.cfg.bind_public.parse()?;
        anyhow::ensure!(target.ip().is_loopback(), "public bind must be loopback");
        let mut binary = self.cfg.cloudflared_path.clone();
        if !tokio::fs::try_exists(&binary).await? {
            if !self.phase(TunnelState::Installing, None).await {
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
        if !self.phase(TunnelState::Starting, None).await {
            return Ok(None);
        }
        // The launcher owns graceful cleanup once its child has spawned.
        launcher.start_until_cancelled(self.cancelled.clone()).await
    }

    async fn run(self) {
        let mut backoff = 1;
        let mut delivery = None;
        loop {
            let (process, failure) = match self.launch().await {
                Ok(Some(mut process)) => {
                    let failure = self.connected(&mut *process, &mut delivery).await;
                    (Some(process), failure)
                }
                Ok(None) => break,
                Err(error) if error.is::<ExitedBeforeDiscovery>() => {
                    (None, Some(disconnected(Err(error), false)))
                }
                Err(error) => {
                    tracing::warn!(%error, "could not launch cloudflared");
                    (
                        None,
                        Some(Failure::Unavailable("Không thể khởi động tunnel.")),
                    )
                }
            };
            let mut retry = None;
            if let Some(failure) = failure {
                let (state, event, error) = match failure {
                    Failure::Unavailable(error) => (
                        TunnelState::Unavailable,
                        EventKind::PublishingUnavailable,
                        error,
                    ),
                    Failure::Disconnected { stable, error } => {
                        if stable {
                            backoff = 1;
                        }
                        (
                            TunnelState::Reconnecting {
                                retry_at: now_ts() + backoff,
                            },
                            EventKind::TunnelDisconnected,
                            error,
                        )
                    }
                };
                if self.phase(state, Some(error)).await {
                    self.log(event, process.as_ref().map(|p| p.origin()), None)
                        .await;
                    retry = Some(state);
                }
            }
            if let Some(process) = process {
                process.stop().await;
            }
            let Some(state) = retry else { break };
            let retry_at = Instant::now() + Duration::from_secs(backoff as u64);
            if matches!(state, TunnelState::Reconnecting { .. }) {
                self.phase(
                    TunnelState::Reconnecting {
                        retry_at: now_ts() + backoff,
                    },
                    None,
                )
                .await;
            }
            self.log(EventKind::TunnelReconnecting, None, None).await;
            tokio::select! {
                _ = self.cancelled() => break,
                _ = time::sleep_until(retry_at) => {},
            }
            backoff = (backoff * 2).min(300);
        }
    }

    async fn connected(
        &self,
        process: &mut dyn Running,
        delivery: &mut Option<DeliverySchedule>,
    ) -> Option<Failure> {
        let origin = process.origin().clone();
        if !self.phase(TunnelState::Verifying, None).await {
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
        tokio::select! {
            biased;
            _ = self.cancelled() => None,
            result = process.exited() => Some(disconnected(result, started.elapsed() >= HEALTH_INTERVAL)),
            stable = self.health(&origin, started) => Some(Failure::Disconnected { stable, error: "Địa chỉ công khai không phản hồi." }),
            _ = self.deliver(delivery) => unreachable!("delivery loop does not return"),
        }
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
        let persisted = if delivery.as_ref().is_none_or(|sent| sent.payload.rev != rev) {
            let event = sqlx::query_as::<_, DeliveryEvent>("SELECT id, created_at, delivery, attempts FROM publish_events WHERE kind = 'PUBLIC_URL_CHANGED' AND origin = ? AND rev = ? ORDER BY id DESC LIMIT 1")
                .bind(&origin_text).bind(rev as i64).fetch_optional(&self.pool).await?;
            let change = load_change(&self.pool).await?;
            let history = load_history(&self.pool).await?;
            *delivery = Some(DeliverySchedule::new(origin_text, rev, event));
            Some((change, history))
        } else {
            None
        };
        let mut meta = runtime.meta.write().unwrap();
        if let Some((change, history)) = persisted {
            meta.status.change = change;
            meta.history = history;
        }
        meta.status.origin = Some(origin.clone());
        meta.status.state = TunnelState::Online;
        meta.status.since = now_ts();
        meta.status.last_error = None;
        Ok(true)
    }

    async fn health(&self, origin: &Url, started: Instant) -> bool {
        let health = origin.join("/healthz").expect("HTTP tunnel origin");
        let mut last_success = started;
        let mut tick = time::interval_at(started + HEALTH_INTERVAL, HEALTH_INTERVAL);
        tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let response = self.client.get(health.clone()).send().await;
            if response.is_ok_and(|r| r.status() == reqwest::StatusCode::OK) {
                last_success = Instant::now();
            } else if last_success.elapsed() >= self.cfg.tunnel_health_fail {
                return last_success != started;
            }
        }
    }

    async fn log(&self, event: EventKind, origin: Option<&Url>, rev: Option<u64>) {
        if let Err(error) = record(&self.pool, event, origin.map(Url::as_str), rev, "none").await {
            tracing::warn!(%error, ?event, "could not record tunnel event");
        }
    }

    async fn deliver(&self, schedule: &mut DeliverySchedule) {
        loop {
            let next = schedule
                .retry
                .unwrap_or(schedule.refresh)
                .min(schedule.refresh);
            if next > Instant::now() {
                time::sleep_until(next).await;
            }
            let now = Instant::now();
            if schedule.refresh <= now {
                schedule.refresh = now + REPUBLISH_INTERVAL;
                schedule.failures = 0;
            }
            let result = notify::publish(
                &self.publisher,
                &self.cfg.ntfy_url,
                &self.cfg.data_dir,
                &schedule.payload,
            )
            .await;
            let (delivery, error) = match &result {
                Delivery::Delivered => ("delivered", None),
                Delivery::NoDevices => ("none", None),
                Delivery::Failed(error) => ("failed", Some(error.as_str())),
            };
            schedule.retry = error.and_then(|_| {
                let delay = DELIVERY_RETRIES.get(schedule.failures)?;
                schedule.failures += 1;
                Some(Instant::now() + Duration::from_secs(*delay))
            });
            if let Some(id) = schedule.event {
                if let Err(error) =
                    publish_events::set_delivery(&self.pool, id, delivery, error).await
                {
                    tracing::warn!(%error, "could not record tunnel notification delivery");
                }
            }
            if error.is_some() {
                if let Err(error) = record(
                    &self.pool,
                    EventKind::NotificationDeliveryFailed,
                    Some(&schedule.payload.origin),
                    Some(schedule.payload.rev),
                    "none",
                )
                .await
                {
                    tracing::warn!(%error, "could not record tunnel notification failure");
                }
            }
        }
    }
}

enum Failure {
    Unavailable(&'static str),
    Disconnected { stable: bool, error: &'static str },
}

fn disconnected(result: anyhow::Result<()>, stable: bool) -> Failure {
    if let Err(error) = result {
        tracing::warn!(%error, "cloudflared stopped");
    }
    Failure::Disconnected {
        stable,
        error: "Tiến trình tunnel đã dừng.",
    }
}

#[derive(sqlx::FromRow)]
struct DeliveryEvent {
    id: i64,
    created_at: i64,
    delivery: String,
    attempts: i64,
}

struct DeliverySchedule {
    payload: Payload,
    event: Option<i64>,
    refresh: Instant,
    retry: Option<Instant>,
    failures: usize,
}

impl DeliverySchedule {
    fn new(origin: String, rev: u64, event: Option<DeliveryEvent>) -> Self {
        let now = Instant::now();
        let (retry, failures) = match event.as_ref() {
            Some(event) if event.delivery == "pending" => (Some(now), 0),
            Some(event) if event.delivery == "failed" => {
                let failures = usize::try_from(event.attempts).unwrap_or(0);
                let retry = failures
                    .checked_sub(1)
                    .and_then(|i| DELIVERY_RETRIES.get(i))
                    .map(|seconds| now + Duration::from_secs(*seconds));
                (retry, failures)
            }
            _ => (None, 0),
        };
        Self {
            payload: Payload {
                v: 1,
                rev,
                origin,
                issued_at: event.as_ref().map_or_else(now_ts, |event| event.created_at),
            },
            event: event.map(|event| event.id),
            refresh: now + REPUBLISH_INTERVAL,
            retry,
            failures,
        }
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
