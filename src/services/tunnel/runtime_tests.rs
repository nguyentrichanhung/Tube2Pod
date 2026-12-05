use super::{
    launcher::{Launcher, Running},
    runtime::TunnelState,
    tests::serve,
};
use crate::{
    db::{publish_events, settings},
    services::{notify, sharing},
    state::{AppState, Source},
};
use async_trait::async_trait;
use axum::{http::StatusCode, middleware, routing::post, Router};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle, time};
use url::Url;

struct FakeLauncher {
    origins: Vec<Url>,
    starts: AtomicUsize,
    stops: Arc<AtomicUsize>,
    exit: Mutex<Option<mpsc::UnboundedSender<()>>>,
}

struct FakeProcess {
    origin: Url,
    stops: Arc<AtomicUsize>,
    exit: mpsc::UnboundedReceiver<()>,
}

#[async_trait]
impl Launcher for FakeLauncher {
    async fn start(&self) -> anyhow::Result<Box<dyn Running>> {
        let i = self.starts.fetch_add(1, SeqCst);
        let (send, exit) = mpsc::unbounded_channel();
        *self.exit.lock().unwrap() = Some(send);
        Ok(Box::new(FakeProcess {
            origin: self.origins[i.min(self.origins.len() - 1)].clone(),
            stops: self.stops.clone(),
            exit,
        }))
    }
}

#[async_trait]
impl Running for FakeProcess {
    fn origin(&self) -> &Url {
        &self.origin
    }

    async fn exited(&mut self) -> anyhow::Result<()> {
        self.exit.recv().await;
        Ok(())
    }

    async fn stop(self: Box<Self>) {
        self.stops.fetch_add(1, SeqCst);
    }
}

#[derive(Default)]
struct Endpoints {
    unhealthy: AtomicBool,
    health_checks: AtomicUsize,
    fail_delivery: AtomicBool,
    posts: Mutex<Vec<notify::Payload>>,
}

struct Fixture {
    state: AppState,
    launcher: Arc<FakeLauncher>,
    endpoints: Arc<Endpoints>,
    tasks: Vec<JoinHandle<()>>,
    dir: tempfile::TempDir,
}

impl Fixture {
    async fn new(change_origin: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sharing::runtime::tests::fixture(dir.path(), "127.0.0.1:0", None).await;
        let endpoints = Arc::new(Endpoints::default());
        let health = endpoints.clone();
        let router = crate::web::public::public_router(state.clone()).layer(middleware::from_fn(
            move |req: axum::extract::Request, next: middleware::Next| {
                let health = health.clone();
                async move {
                    if req.uri().path() == "/healthz" {
                        health.health_checks.fetch_add(1, SeqCst);
                        if health.unhealthy.load(SeqCst) {
                            return axum::response::IntoResponse::into_response(
                                StatusCode::SERVICE_UNAVAILABLE,
                            );
                        }
                    }
                    next.run(req).await
                }
            },
        ));
        let (first, public) = serve(router.clone()).await;
        let mut tasks = vec![public];
        let mut origins = vec![first];
        if change_origin {
            let (second, public) = serve(router).await;
            tasks.push(public);
            origins.push(second);
        }
        let channel = Arc::new(notify::channel_for(dir.path(), "phone").unwrap());
        let sink = endpoints.clone();
        let (ntfy, ntfy_task) = serve(Router::new().route(
            &format!("/{}", channel.topic),
            post(move |body: String| {
                let sink = sink.clone();
                let channel = channel.clone();
                async move {
                    sink.posts
                        .lock()
                        .unwrap()
                        .push(notify::open(&channel, &body).unwrap());
                    if sink.fail_delivery.load(SeqCst) {
                        StatusCode::SERVICE_UNAVAILABLE
                    } else {
                        StatusCode::OK
                    }
                }
            }),
        ))
        .await;
        tasks.push(ntfy_task);
        let cfg = Arc::make_mut(&mut state.cfg);
        cfg.ntfy_url = ntfy;
        cfg.tunnel_health_fail = Duration::from_secs(120);
        let launcher = Arc::new(FakeLauncher {
            origins,
            starts: AtomicUsize::new(0),
            stops: Default::default(),
            exit: Default::default(),
        });
        state.tunnel.set_launcher(launcher.clone());
        Self {
            state,
            launcher,
            endpoints,
            tasks,
            dir,
        }
    }

    fn pause(&mut self) {
        time::pause();
        // Keep Tokio from automatically advancing past socket or SQLite I/O.
        self.tasks.push(tokio::spawn(async {
            loop {
                tokio::task::yield_now().await;
            }
        }));
    }

    async fn enable(&self) {
        self.state.tunnel.enable(self.state.clone()).await.unwrap();
    }

    async fn wait_for(&self, test: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !test() {
            assert!(
                std::time::Instant::now() < deadline,
                "{:?}",
                self.state.tunnel.status()
            );
            tokio::task::yield_now().await;
        }
    }

    async fn event(&self, kind: &str, delivery: &str) -> publish_events::Event {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(event) = publish_events::recent(&self.state.pool, 20)
                .await
                .unwrap()
                .into_iter()
                .find(|e| e.kind == kind && e.delivery == delivery)
            {
                return event;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing {kind} ({delivery})"
            );
            tokio::task::yield_now().await;
        }
    }

    fn revs(&self) -> Vec<u64> {
        self.endpoints
            .posts
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.rev)
            .collect()
    }

    fn exit(&self) {
        self.launcher
            .exit
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .send(())
            .unwrap();
    }
}

async fn advance_past(duration: Duration) {
    // Tokio rounds timer deadlines up to millisecond boundaries.
    time::advance(duration + Duration::from_millis(1)).await;
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[tokio::test]
async fn enable_publishes_verified_origin_once() {
    let f = Fixture::new(false).await;
    f.enable().await;
    f.enable().await;
    let event = f.event("PUBLIC_URL_CHANGED", "delivered").await;
    assert_eq!(event.rev, Some(1));
    assert_eq!(f.event("RSS_URL_CHANGED", "none").await.rev, event.rev);
    assert_eq!(
        f.state.tunnel.public_origin(),
        Some(f.launcher.origins[0].clone())
    );
    assert_eq!(f.launcher.starts.load(SeqCst), 1);
    assert_eq!(f.revs(), [1]);
    assert_eq!(
        f.endpoints.posts.lock().unwrap()[0].origin,
        f.launcher.origins[0].origin().ascii_serialization()
    );
    f.state.tunnel.shutdown().await;
    assert_eq!(
        settings::get(&f.state.pool, "tunnel_enabled")
            .await
            .unwrap()
            .as_deref(),
        Some("1")
    );
}

#[tokio::test]
async fn restart_with_same_origin_does_not_notify() {
    let mut f = Fixture::new(false).await;
    f.pause();
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    f.exit();
    f.event("TUNNEL_RECONNECTING", "none").await;
    advance_past(Duration::from_secs(1)).await;
    f.event("TUNNEL_RECOVERED", "none").await;
    assert_eq!(f.revs(), [1]);
    assert_eq!(f.launcher.starts.load(SeqCst), 2);
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn start_if_enabled_recovers_saved_origin_without_an_immediate_notification() {
    let f = Fixture::new(false).await;
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    f.state.tunnel.shutdown().await;
    assert_eq!(f.state.tunnel.public_origin(), None);
    f.state
        .tunnel
        .start_if_enabled(f.state.clone())
        .await
        .unwrap();
    f.event("TUNNEL_RECOVERED", "none").await;
    assert_eq!(f.revs(), [1]);
    assert_eq!(f.launcher.starts.load(SeqCst), 2);
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn process_exit_restarts_with_backoff_and_new_origin_notifies() {
    let mut f = Fixture::new(true).await;
    f.pause();
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    f.exit();
    f.event("TUNNEL_DISCONNECTED", "none").await;
    f.event("TUNNEL_RECONNECTING", "none").await;
    assert_eq!(f.state.tunnel.public_origin(), None);
    time::advance(Duration::from_millis(999)).await;
    assert_eq!(f.launcher.starts.load(SeqCst), 1);
    advance_past(Duration::from_millis(1)).await;
    f.wait_for(|| f.revs() == [1, 2]).await;
    assert_eq!(
        f.state.tunnel.public_origin(),
        Some(f.launcher.origins[1].clone())
    );
    assert_eq!(
        f.state.tunnel.previous_origins(),
        [f.launcher.origins[0].origin().ascii_serialization()]
    );
    let (Source::Tunnel, change) = f.state.address_change().unwrap() else {
        panic!("expected tunnel notice")
    };
    let mut stale = change.clone();
    stale.at -= 1;
    f.state
        .tunnel
        .dismiss_change(&f.state.pool, stale)
        .await
        .unwrap();
    assert!(f.state.address_change().is_some());
    f.state
        .tunnel
        .dismiss_change(&f.state.pool, change)
        .await
        .unwrap();
    assert!(f.state.address_change().is_none());
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn verify_failure_marks_unavailable_and_does_not_commit() {
    let mut f = Fixture::new(false).await;
    f.endpoints.unhealthy.store(true, SeqCst);
    f.pause();
    f.enable().await;
    f.wait_for(|| f.endpoints.health_checks.load(SeqCst) == 1)
        .await;
    assert_eq!(f.state.tunnel.public_origin(), None);
    advance_past(Duration::from_secs(120)).await;
    f.event("PUBLISHING_UNAVAILABLE", "none").await;
    assert_eq!(f.state.tunnel.status().state, TunnelState::Unavailable);
    assert_eq!(f.state.tunnel.public_origin(), None);
    assert_eq!(
        settings::get(&f.state.pool, "tunnel_origin").await.unwrap(),
        None
    );
    assert!(f.revs().is_empty());
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn health_failures_restart_after_threshold() {
    let mut f = Fixture::new(false).await;
    f.pause();
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    f.endpoints.unhealthy.store(true, SeqCst);
    advance_past(Duration::from_secs(60)).await;
    f.wait_for(|| f.endpoints.health_checks.load(SeqCst) == 2)
        .await;
    assert!(f.state.tunnel.public_origin().is_some());
    assert_eq!(f.launcher.starts.load(SeqCst), 1);
    advance_past(Duration::from_secs(60)).await;
    f.event("TUNNEL_RECONNECTING", "none").await;
    f.endpoints.unhealthy.store(false, SeqCst);
    advance_past(Duration::from_secs(1)).await;
    f.event("TUNNEL_RECOVERED", "none").await;
    assert_eq!(f.launcher.starts.load(SeqCst), 2);
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn failed_delivery_retries_then_succeeds() {
    let mut f = Fixture::new(false).await;
    f.pause();
    f.endpoints.fail_delivery.store(true, SeqCst);
    f.enable().await;
    f.event("NOTIFICATION_DELIVERY_FAILED", "none").await;
    assert_eq!(f.event("PUBLIC_URL_CHANGED", "failed").await.attempts, 1);
    assert!(f.state.tunnel.public_origin().is_some());
    f.endpoints.fail_delivery.store(false, SeqCst);
    time::advance(Duration::from_secs(59)).await;
    assert_eq!(f.revs(), [1]);
    advance_past(Duration::from_secs(1)).await;
    assert_eq!(f.event("PUBLIC_URL_CHANGED", "delivered").await.attempts, 2);
    assert_eq!(f.revs(), [1, 1]);
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn republishes_current_rev_every_six_hours() {
    let mut f = Fixture::new(false).await;
    f.pause();
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    time::advance(Duration::from_secs(6 * 3600 - 1)).await;
    assert_eq!(f.revs(), [1]);
    advance_past(Duration::from_secs(1)).await;
    f.wait_for(|| f.revs() == [1, 1]).await;
    {
        let posts = f.endpoints.posts.lock().unwrap();
        assert_eq!(posts[0], posts[1]);
    }
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn disable_stops_process_and_clears_public_origin() {
    let f = Fixture::new(false).await;
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    f.state.tunnel.disable(&f.state.pool).await.unwrap();
    assert_eq!(f.launcher.stops.load(SeqCst), 1);
    assert_eq!(f.state.tunnel.public_origin(), None);
    assert!(!f.state.tunnel.status().enabled);
    assert_eq!(
        settings::get(&f.state.pool, "tunnel_enabled")
            .await
            .unwrap()
            .as_deref(),
        Some("0")
    );
    f.state
        .tunnel
        .start_if_enabled(f.state.clone())
        .await
        .unwrap();
    assert_eq!(f.launcher.starts.load(SeqCst), 1);
}

#[tokio::test]
async fn forget_removes_tunnel_settings_and_dir() {
    let f = Fixture::new(false).await;
    let home = f.dir.path().join("tunnel");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("config.yml"), "fixture").unwrap();
    settings::set_many(
        &f.state.pool,
        &[("tunnel_extra", "1"), ("tunnelWithoutUnderscore", "keep")],
    )
    .await
    .unwrap();
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    f.state
        .tunnel
        .forget(&f.state.pool, f.dir.path())
        .await
        .unwrap();
    assert_eq!(f.launcher.stops.load(SeqCst), 1);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM settings WHERE key GLOB 'tunnel_*'")
        .fetch_one(&f.state.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    assert_eq!(
        settings::get(&f.state.pool, "tunnelWithoutUnderscore")
            .await
            .unwrap()
            .as_deref(),
        Some("keep")
    );
    assert!(!home.exists());
    assert!(f.dir.path().join("notify/phone.json").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn spawn_uses_isolated_home() {
    use super::launcher::Cloudflared;
    let dir = tempfile::tempdir().unwrap();
    let bin = crate::test_tools::tool(dir.path(), "cloudflared", "quicktunnel");
    let home = dir.path().join("tunnel");
    let process = Cloudflared {
        binary: bin.clone(),
        target: "127.0.0.1:8401".parse().unwrap(),
        home: home.clone(),
    }
    .start()
    .await
    .unwrap();
    assert_eq!(
        process.origin().as_str(),
        "https://fixture.trycloudflare.com/"
    );
    process.stop().await;
    let home = std::fs::canonicalize(home).unwrap();
    let environment = std::fs::read_to_string(bin.with_extension("env")).unwrap();
    assert_eq!(
        environment.lines().collect::<Vec<_>>(),
        [home.to_str().unwrap(); 4]
    );
    let args = std::fs::read_to_string(bin.with_extension("args")).unwrap();
    assert!(args.starts_with(
        "tunnel\n--no-autoupdate\n--url\nhttp://127.0.0.1:8401\n--metrics\n127.0.0.1:"
    ));
}
