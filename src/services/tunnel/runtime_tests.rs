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
use tokio::{
    sync::{mpsc, Notify},
    task::JoinHandle,
    time,
};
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
    posted: Notify,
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
        sqlx::query(
            "INSERT INTO devices (id, label, credential) VALUES ('phone', 'Phone', 'fixture')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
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
                    sink.posted.notify_one();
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
        self.event_after(kind, delivery, 0).await
    }

    async fn event_after(&self, kind: &str, delivery: &str, after: i64) -> publish_events::Event {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(event) = publish_events::recent(&self.state.pool, 20)
                .await
                .unwrap()
                .into_iter()
                .find(|e| e.id > after && e.kind == kind && e.delivery == delivery)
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

    async fn assert_no_more_posts(&self, expected: &[u64]) {
        // Recovery commits before the HTTP worker runs. Let that worker run and
        // watch the sink, rather than taking a snapshot at the recovery event.
        let changed = time::timeout(Duration::from_millis(100), async {
            loop {
                if self.revs() != expected {
                    return;
                }
                self.endpoints.posted.notified().await;
            }
        });
        assert!(
            changed.await.is_err(),
            "unexpected revisions: {:?}",
            self.revs()
        );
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

async fn settle() {
    let until = std::time::Instant::now() + Duration::from_millis(200);
    while std::time::Instant::now() < until {
        tokio::task::yield_now().await;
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
async fn mobile_connection_does_not_advertise_a_revision_before_activation() {
    use crate::{
        db::devices,
        mobile_api::{router, MobileState, RouteKind},
        relay::{
            client,
            registration::{save_home, RelayRegistration},
        },
    };
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tokio::sync::oneshot;
    use tower::ServiceExt;

    let mut f = Fixture::new(true).await;
    let path = f.dir.path().join("relay.json");
    save_home(
        &path,
        &RelayRegistration {
            id: "test".into(),
            public_origin: "https://relay.example/".into(),
            admin_uri: "https://relay-admin.example/".into(),
            credential: "fixture".into(),
        },
    )
    .await
    .unwrap();
    tokio::fs::write(path.with_extension("enabled"), b"1")
        .await
        .unwrap();
    let addr = "127.0.0.1:0".parse().unwrap();
    f.state.relay = Arc::new(
        client::Runtime::load(
            Some("https://127.0.0.1:1/".parse().unwrap()),
            path,
            addr,
            addr,
        )
        .await
        .unwrap(),
    );
    let (ticket, _) = devices::issue(&f.state.pool, 0).await.unwrap();
    let device = devices::redeem(&f.state.pool, &ticket, "test phone", 1)
        .await
        .unwrap();
    let mobile = router(
        MobileState {
            app: f.state.clone(),
            server_id: Arc::new("server".into()),
        },
        RouteKind::Lan,
    );
    let connection = || async {
        let response = mobile
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/connection")
                    .header("authorization", format!("Bearer {}", device.credential))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice::<serde_json::Value>(
            &to_bytes(response.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap()
    };
    f.pause();
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    f.exit();
    f.event("TUNNEL_RECONNECTING", "none").await;
    let (committed, at_commit) = oneshot::channel();
    let (resume, paused) = oneshot::channel();
    *f.state.tunnel.activation_pause.lock().await = Some((committed, paused));
    advance_past(Duration::from_secs(1)).await;
    time::resume();
    time::timeout(Duration::from_secs(5), at_commit)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        settings::get(&f.state.pool, "tunnel_rev")
            .await
            .unwrap()
            .as_deref(),
        Some("2")
    );
    let activating = time::timeout(Duration::from_secs(5), connection())
        .await
        .unwrap();
    assert_eq!(activating["public_origin"], "https://relay.example");
    assert!(activating["tunnel_rev"].is_null(), "{activating}");
    assert_eq!(activating["tunnel_notify_floor"], 1);
    assert_eq!(activating["tunnel_notifications_enabled"], true);
    assert_eq!(f.revs(), [1]);

    resume.send(()).unwrap();
    f.wait_for(|| f.revs() == [1, 2]).await;
    let active = connection().await;
    assert_eq!(
        active["public_origin"],
        f.launcher.origins[1].origin().ascii_serialization()
    );
    assert_eq!(active["tunnel_rev"], 2);

    f.state.tunnel.disable(&f.state.pool).await.unwrap();
    let offline = connection().await;
    assert_eq!(offline["public_origin"], "https://relay.example");
    assert!(offline["tunnel_rev"].is_null(), "{offline}");
    assert_eq!(offline["tunnel_notify_floor"], 2);
    assert_eq!(offline["tunnel_notifications_enabled"], false);

    let mut restarted = f.state.clone();
    restarted.tunnel = Arc::new(super::Runtime::default());
    restarted
        .tunnel
        .start_if_enabled(restarted.clone())
        .await
        .unwrap();
    let mobile = router(
        MobileState {
            app: restarted,
            server_id: Arc::new("server".into()),
        },
        RouteKind::Lan,
    );
    let response = mobile
        .oneshot(
            Request::builder()
                .uri("/v1/connection")
                .header("authorization", format!("Bearer {}", device.credential))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let restored: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(restored["tunnel_notify_floor"], 2);
    assert!(restored["tunnel_rev"].is_null());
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
    time::resume();
    f.wait_for(|| f.state.tunnel.status().state == TunnelState::Online)
        .await;
    f.assert_no_more_posts(&[1]).await;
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
    f.wait_for(|| f.state.tunnel.status().state == TunnelState::Online)
        .await;
    f.assert_no_more_posts(&[1]).await;
    assert_eq!(f.launcher.starts.load(SeqCst), 2);
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn tunnel_only_published_feed_goes_online_on_enable_and_reconnect() {
    let mut f = Fixture::new(true).await;
    let path = super::tests::publish_episode(&f.state).await;
    assert_eq!(
        super::verify::probe(&f.state.pool)
            .await
            .unwrap()
            .unwrap()
            .feed_path,
        path
    );
    assert!(f.state.effective_public_base_url().unwrap().is_none());
    f.pause();
    f.enable().await;
    f.wait_for(|| f.state.tunnel.status().state == TunnelState::Online)
        .await;
    for (i, origin) in f.launcher.origins.iter().enumerate() {
        if i != 0 {
            f.exit();
            f.event("TUNNEL_RECONNECTING", "none").await;
            assert!(f.state.effective_public_base_url().unwrap().is_none());
            advance_past(Duration::from_secs(1)).await;
            f.wait_for(|| f.state.tunnel.status().state == TunnelState::Online)
                .await;
        }
        assert_eq!(
            f.state.effective_public_base_url().unwrap().as_ref(),
            Some(origin)
        );
        assert_eq!(
            settings::get(&f.state.pool, "tunnel_origin").await.unwrap(),
            Some(origin.origin().ascii_serialization()),
        );
        assert_eq!(
            settings::get(&f.state.pool, "tunnel_rev").await.unwrap(),
            Some((i + 1).to_string())
        );
    }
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
async fn repeated_process_exits_double_backoff_up_to_five_minutes() {
    let mut f = Fixture::new(false).await;
    f.pause();
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    let mut last = 0;
    for (attempt, delay) in [1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300]
        .into_iter()
        .enumerate()
    {
        f.exit();
        last = f.event_after("TUNNEL_RECONNECTING", "none", last).await.id;
        time::advance(Duration::from_millis(delay * 1000 - 1)).await;
        assert_eq!(f.launcher.starts.load(SeqCst), attempt + 1);
        advance_past(Duration::from_millis(1)).await;
        f.wait_for(|| f.state.tunnel.status().state == TunnelState::Online)
            .await;
        assert_eq!(f.launcher.starts.load(SeqCst), attempt + 2);
    }
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn verify_failure_marks_unavailable_and_does_not_commit() {
    let mut f = Fixture::new(false).await;
    let path = super::tests::publish_episode(&f.state).await;
    let feed = f.launcher.origins[0].join(&path).unwrap();
    let client = super::tests::local_client();
    f.endpoints.unhealthy.store(true, SeqCst);
    f.pause();
    f.enable().await;
    f.wait_for(|| f.endpoints.health_checks.load(SeqCst) == 1)
        .await;
    assert_eq!(f.state.tunnel.public_origin(), None);
    assert_eq!(
        client.get(feed.clone()).send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .get(feed.clone())
            .header("host", "unrelated.example.test")
            .header(
                "x-forwarded-host",
                &feed[url::Position::BeforeHost..url::Position::AfterPort]
            )
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND,
    );
    time::advance(Duration::from_secs(119)).await;
    // Yield back to the verifier; do not require an extra HTTP request here.
    // Its previous response may still have been in flight at the clock jump.
    tokio::task::yield_now().await;
    assert_eq!(f.state.tunnel.status().state, TunnelState::Verifying);
    advance_past(Duration::from_secs(1)).await;
    f.event("PUBLISHING_UNAVAILABLE", "none").await;
    assert_eq!(f.state.tunnel.status().state, TunnelState::Unavailable);
    assert_eq!(f.state.tunnel.public_origin(), None);
    assert_eq!(
        settings::get(&f.state.pool, "tunnel_origin").await.unwrap(),
        None
    );
    assert_eq!(
        client.get(feed).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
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
    for checks in 2..=3 {
        advance_past(Duration::from_secs(60)).await;
        f.wait_for(|| f.endpoints.health_checks.load(SeqCst) == checks)
            .await;
        assert_eq!(f.state.tunnel.status().state, TunnelState::Online);
    }
    // A full threshold after the first response is guaranteed by now:
    // the second request cannot begin before the first response is processed.
    advance_past(Duration::from_secs(121)).await;
    f.event("TUNNEL_RECONNECTING", "none").await;
    f.endpoints.unhealthy.store(false, SeqCst);
    advance_past(Duration::from_secs(1)).await;
    f.event("TUNNEL_RECOVERED", "none").await;
    assert_eq!(f.launcher.starts.load(SeqCst), 2);
    f.state.tunnel.shutdown().await;
}

#[test]
fn health_failure_streak_reaches_threshold_at_exact_boundary() {
    use super::runtime::health_threshold_reached;
    let mut first = None;
    let at = time::Instant::now();
    let threshold = Duration::from_secs(60);
    assert!(!health_threshold_reached(&mut first, at, threshold));
    assert!(!health_threshold_reached(
        &mut first,
        at + Duration::from_millis(59_999),
        threshold
    ));
    assert!(health_threshold_reached(
        &mut first,
        at + threshold,
        threshold
    ));
}

#[tokio::test]
async fn transient_health_failure_resets_the_one_minute_streak() {
    let mut f = Fixture::new(false).await;
    Arc::make_mut(&mut f.state.cfg).tunnel_health_fail = Duration::from_secs(60);
    f.pause();
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    for (checks, unhealthy) in [(2, true), (3, false), (4, true), (5, false)] {
        f.endpoints.unhealthy.store(unhealthy, SeqCst);
        advance_past(Duration::from_secs(61)).await;
        f.wait_for(|| f.endpoints.health_checks.load(SeqCst) == checks)
            .await;
        // The counter moves when the request arrives; let the client read the
        // response before the next jump, or its 10 s timeout fires first.
        settle().await;
        assert_eq!(f.state.tunnel.status().state, TunnelState::Online);
    }
    assert_eq!(f.launcher.starts.load(SeqCst), 1);
    f.state.tunnel.shutdown().await;
    assert!(!publish_events::recent(&f.state.pool, 20)
        .await
        .unwrap()
        .iter()
        .any(|e| e.kind == "TUNNEL_DISCONNECTED"));
}

#[tokio::test]
async fn failed_delivery_retries_then_succeeds() {
    let mut f = Fixture::new(false).await;
    f.pause();
    f.endpoints.fail_delivery.store(true, SeqCst);
    f.enable().await;
    let mut failure = f.event("NOTIFICATION_DELIVERY_FAILED", "none").await;
    assert_eq!(f.event("PUBLIC_URL_CHANGED", "failed").await.attempts, 1);
    assert!(f.state.tunnel.public_origin().is_some());
    for (attempt, delay) in [60, 300, 900, 3600].into_iter().enumerate() {
        if attempt == 3 {
            f.endpoints.fail_delivery.store(false, SeqCst);
        }
        time::advance(Duration::from_secs(delay - 1)).await;
        assert_eq!(f.revs().len(), attempt + 1);
        advance_past(Duration::from_secs(1)).await;
        if attempt < 3 {
            failure = f
                .event_after("NOTIFICATION_DELIVERY_FAILED", "none", failure.id)
                .await;
        }
    }
    assert_eq!(f.event("PUBLIC_URL_CHANGED", "delivered").await.attempts, 5);
    assert_eq!(f.revs(), [1; 5]);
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
async fn saved_tunnel_does_not_start_with_configured_public_origin() {
    let mut f = Fixture::new(false).await;
    Arc::make_mut(&mut f.state.cfg).public_base_url =
        Some("https://custom.example".parse().unwrap());
    settings::set(&f.state.pool, "tunnel_enabled", "1")
        .await
        .unwrap();
    f.state
        .tunnel
        .start_if_enabled(f.state.clone())
        .await
        .unwrap();
    tokio::task::yield_now().await;
    assert_eq!(f.launcher.starts.load(SeqCst), 0);
    assert!(f.revs().is_empty());
    assert!(!f.state.tunnel.status().enabled);
}

#[tokio::test]
async fn forget_preserves_revision_for_enrolled_devices() {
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
    assert_eq!(count, 2);
    assert_eq!(
        settings::get(&f.state.pool, "tunnel_announced_rev")
            .await
            .unwrap()
            .as_deref(),
        Some("1")
    );
    assert_eq!(
        settings::get(&f.state.pool, "tunnel_rev")
            .await
            .unwrap()
            .as_deref(),
        Some("1")
    );
    let next = url::Url::parse("https://next.trycloudflare.com").unwrap();
    assert!(matches!(
        super::registry::commit_origin(&f.state.pool, &next)
            .await
            .unwrap(),
        super::registry::Commit::Changed { rev: 2, .. }
    ));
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

#[tokio::test]
async fn event_write_failure_rolls_back_origin_and_delivery() {
    let mut f = Fixture::new(false).await;
    sqlx::query("CREATE TRIGGER reject_rss BEFORE INSERT ON publish_events WHEN NEW.kind = 'RSS_URL_CHANGED' BEGIN SELECT RAISE(ABORT, 'fixture'); END")
        .execute(&f.state.pool).await.unwrap();
    f.pause();
    f.enable().await;
    f.event("TUNNEL_RECONNECTING", "none").await;
    assert_eq!(
        settings::get(&f.state.pool, "tunnel_origin").await.unwrap(),
        None
    );
    assert_eq!(
        settings::get(&f.state.pool, "tunnel_rev").await.unwrap(),
        None
    );
    assert!(!publish_events::recent(&f.state.pool, 20)
        .await
        .unwrap()
        .iter()
        .any(|e| e.kind == "PUBLIC_URL_CHANGED"));
    assert!(f.revs().is_empty());
    sqlx::query("DROP TRIGGER reject_rss")
        .execute(&f.state.pool)
        .await
        .unwrap();
    advance_past(Duration::from_secs(1)).await;
    assert_eq!(
        f.event("PUBLIC_URL_CHANGED", "delivered").await.rev,
        Some(1)
    );
    assert_eq!(f.event("RSS_URL_CHANGED", "none").await.rev, Some(1));
    assert_eq!(f.revs(), [1]);
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn startup_resumes_a_committed_pending_delivery() {
    let f = Fixture::new(false).await;
    let pool = &f.state.pool;
    // Model shutdown after the database commit but before the first POST.
    super::registry::commit_origin(pool, &f.launcher.origins[0])
        .await
        .unwrap();
    settings::set(pool, "tunnel_enabled", "1").await.unwrap();
    f.state
        .tunnel
        .start_if_enabled(f.state.clone())
        .await
        .unwrap();
    assert_eq!(f.event("PUBLIC_URL_CHANGED", "delivered").await.attempts, 1);
    assert_eq!(f.revs(), [1]);
    f.state.tunnel.shutdown().await;
}

const RATE_LIMIT_STDERR: &str = "2026-12-05T23:35:00Z ERR quick tunnel provisioning failed with status 429: [10000] Tunnelstore request failed";

fn failing_cloudflared(dir: &std::path::Path, stderr: &str) -> super::launcher::Cloudflared {
    let binary = crate::test_tools::tool(dir, "cloudflared", "quicktunnel-fail");
    std::fs::write(binary.with_extension("stderr"), stderr).unwrap();
    super::launcher::Cloudflared {
        binary,
        target: "127.0.0.1:8401".parse().unwrap(),
        home: dir.join("tunnel"),
    }
}

#[tokio::test]
async fn child_stderr_is_classified_but_never_logged_verbatim() {
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use chrono::{DateTime, Local};
    use tower::ServiceExt;

    let mut f = Fixture::new(false).await;
    let log_path = f.dir.path().join("tube2pod.log");
    // Avoid caching this callsite's interest from a parallel test with no subscriber.
    let _other_dispatch = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let _subscriber = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::fs::File::create(&log_path).unwrap())
            .finish(),
    );
    let token = "0123456789abcdef0123456789abcdef0123456789a";
    let topic = "t2p-6p6nP9JGa92KLXKmVk0YWA";
    let stderr = format!(
        "stale stderr\n{:8192}\nstartup diagnostic\n{RATE_LIMIT_STDERR} {topic}\nERR https://example.test/feed/{token}\nERR feed token={token}\n",
        ""
    );
    f.state
        .tunnel
        .set_launcher(Arc::new(failing_cloudflared(f.dir.path(), &stderr)));
    f.pause();
    f.enable().await;
    f.event("TUNNEL_RECONNECTING", "none").await;

    let status = f.state.tunnel.status();
    let reason = "Cloudflare tạm từ chối cấp địa chỉ (giới hạn tần suất).";
    assert_eq!(status.last_error.as_deref(), Some(reason));
    let TunnelState::Reconnecting { retry_at } = status.state else {
        panic!("expected a scheduled retry");
    };
    let time = DateTime::from_timestamp(retry_at, 0)
        .unwrap()
        .with_timezone(&Local)
        .format("%H:%M");
    let response = crate::web::admin_router(f.state.clone())
        .oneshot(
            Request::get("/settings/sharing")
                .header("host", "localhost")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = String::from_utf8(
        to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        html.contains(&format!("{reason} Tube2Pod sẽ thử lại lúc {time}.")),
        "{html}"
    );
    assert!(!html.contains("Tunnelstore"));
    let logs = std::fs::read_to_string(log_path).unwrap();
    for text in [
        topic,
        token,
        "example.test",
        "Tunnelstore request failed",
        "startup diagnostic",
        "stale stderr",
    ] {
        assert!(!logs.contains(text), "forwarded child stderr: {text}");
    }
    assert!(
        logs.lines().any(|line| line.contains(" WARN ")
            && line.contains("cloudflared stopped")
            && line.contains("status=Some(")
            && line.contains("provisioning=Some(RateLimited)")),
        "{logs}"
    );
    f.state.tunnel.shutdown().await;
}

struct FailingProvisioningLauncher {
    child: super::launcher::Cloudflared,
    starts: AtomicUsize,
}

#[async_trait]
impl Launcher for FailingProvisioningLauncher {
    async fn start(&self) -> anyhow::Result<Box<dyn Running>> {
        self.starts.fetch_add(1, SeqCst);
        self.child.start().await
    }
}

#[tokio::test]
async fn provisioning_failures_back_off_for_15_30_then_60_minutes() {
    for stderr in [
        RATE_LIMIT_STDERR,
        "ERR failed to request quick Tunnel: Post https://example.test/tunnel: i/o timeout",
    ] {
        let mut f = Fixture::new(false).await;
        let launcher = Arc::new(FailingProvisioningLauncher {
            child: failing_cloudflared(f.dir.path(), stderr),
            starts: AtomicUsize::new(0),
        });
        f.state.tunnel.set_launcher(launcher.clone());
        f.pause();
        f.enable().await;

        let mut last = 0;
        for (attempt, delay) in [900, 1800, 3600, 3600].into_iter().enumerate() {
            last = f.event_after("TUNNEL_RECONNECTING", "none", last).await.id;
            let status = f.state.tunnel.status();
            let TunnelState::Reconnecting { retry_at } = status.state else {
                panic!("expected a scheduled provisioning retry");
            };
            assert!(retry_at - status.since >= delay - 1, "{status:?}");
            let events = publish_events::recent(&f.state.pool, 20).await.unwrap();
            assert_eq!(events[1].kind, "PUBLISHING_UNAVAILABLE");
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event.kind == "PUBLISHING_UNAVAILABLE")
                    .count(),
                attempt + 1,
            );
            assert!(!events
                .iter()
                .any(|event| event.kind == "TUNNEL_DISCONNECTED"));
            time::advance(Duration::from_millis(delay as u64 * 1000 - 1)).await;
            assert_eq!(launcher.starts.load(SeqCst), attempt + 1);
            advance_past(Duration::from_millis(1)).await;
            f.wait_for(|| launcher.starts.load(SeqCst) == attempt + 2)
                .await;
        }
        f.state.tunnel.shutdown().await;
        time::resume();
    }
}

#[cfg(unix)]
fn script_launcher(dir: &std::path::Path, body: &str) -> super::launcher::Cloudflared {
    use std::os::unix::fs::PermissionsExt;
    let binary = dir.join("fake-cloudflared");
    std::fs::write(&binary, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    super::launcher::Cloudflared {
        binary,
        target: "127.0.0.1:8401".parse().unwrap(),
        home: dir.join("tunnel"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn exit_before_discovery_records_disconnected_then_reconnects() {
    let mut f = Fixture::new(false).await;
    f.state
        .tunnel
        .set_launcher(Arc::new(script_launcher(f.dir.path(), "exit 7")));
    f.pause();
    f.enable().await;
    let retry = f.event("TUNNEL_RECONNECTING", "none").await;
    let events = publish_events::recent(&f.state.pool, 20).await.unwrap();
    assert_eq!(events[1].kind, "TUNNEL_DISCONNECTED");
    assert!(events[1].id < retry.id);
    assert!(events
        .iter()
        .all(|event| event.kind != "PUBLISHING_UNAVAILABLE"));
    f.state.tunnel.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn disable_awaits_sigterm_handler_during_discovery() {
    let f = Fixture::new(false).await;
    let launcher = script_launcher(
        f.dir.path(),
        r#"
trap 'sleep 0.1; touch terminated; exit 0' TERM
touch ready
while :; do sleep 1; done
"#,
    );
    let home = launcher.home.clone();
    f.state.tunnel.set_launcher(Arc::new(launcher));
    f.enable().await;
    f.wait_for(|| home.join("ready").exists()).await;
    f.state.tunnel.disable(&f.state.pool).await.unwrap();
    assert!(home.join("terminated").exists());
    assert_eq!(f.state.tunnel.status().state, TunnelState::Off);
}

#[cfg(unix)]
#[tokio::test]
async fn spawn_rejects_a_symlinked_home_outside_the_data_root() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let launcher = script_launcher(dir.path(), "touch escaped; exit 1");
    std::os::unix::fs::symlink(outside.path(), &launcher.home).unwrap();
    assert!(launcher.start().await.is_err());
    assert!(!outside.path().join("escaped").exists());
}

async fn move_saved_deadline(f: &Fixture, key: &str, remaining_secs: i64) {
    let json = settings::get(&f.state.pool, "tunnel_delivery_schedule")
        .await
        .unwrap()
        .expect("persisted notification schedule");
    let mut schedule: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(schedule[key].is_i64(), "missing saved {key}");
    let refresh = schedule["refresh_at"].as_i64().unwrap();
    if key == "retry_at" {
        // The first retry is one minute after this periodic send, not after
        // the final retry slot implied by the lifetime attempt count.
        assert_eq!(
            schedule[key].as_i64().unwrap() - (refresh - 21_600_000),
            60_000
        );
    } else {
        assert_eq!(
            refresh,
            f.event("PUBLIC_URL_CHANGED", "delivered").await.created_at * 1000 + 21_600_000
        );
    }
    // Model elapsed wall time during downtime, separately from paused Tokio time.
    schedule[key] = (chrono::Utc::now().timestamp_millis() + remaining_secs * 1000).into();
    settings::set(
        &f.state.pool,
        "tunnel_delivery_schedule",
        &schedule.to_string(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn supervisor_restart_keeps_remaining_refresh_delay() {
    let mut f = Fixture::new(false).await;
    f.pause();
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    f.state.tunnel.shutdown().await;
    move_saved_deadline(&f, "refresh_at", 120).await;
    f.state
        .tunnel
        .start_if_enabled(f.state.clone())
        .await
        .unwrap();
    f.wait_for(|| f.state.tunnel.status().state == TunnelState::Online)
        .await;
    time::advance(Duration::from_secs(119)).await;
    assert_eq!(f.revs(), [1]);
    advance_past(Duration::from_secs(1)).await;
    f.wait_for(|| f.revs() == [1, 1]).await;
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn supervisor_restart_uses_retry_cycle_not_lifetime_attempts() {
    let mut f = Fixture::new(false).await;
    f.pause();
    f.enable().await;
    let event = f.event("PUBLIC_URL_CHANGED", "delivered").await;
    // Model older successful periodic sends without waiting through them.
    sqlx::query("UPDATE publish_events SET attempts = 8 WHERE id = ?")
        .bind(event.id)
        .execute(&f.state.pool)
        .await
        .unwrap();
    f.endpoints.fail_delivery.store(true, SeqCst);
    advance_past(Duration::from_secs(6 * 3600)).await;
    f.event("NOTIFICATION_DELIVERY_FAILED", "none").await;
    assert_eq!(f.event("PUBLIC_URL_CHANGED", "failed").await.attempts, 9);
    f.state.tunnel.shutdown().await;
    move_saved_deadline(&f, "retry_at", 20).await;
    f.endpoints.fail_delivery.store(false, SeqCst);
    f.state
        .tunnel
        .start_if_enabled(f.state.clone())
        .await
        .unwrap();
    f.wait_for(|| f.state.tunnel.status().state == TunnelState::Online)
        .await;
    time::advance(Duration::from_secs(19)).await;
    assert_eq!(f.revs(), [1, 1]);
    advance_past(Duration::from_secs(1)).await;
    assert_eq!(
        f.event("PUBLIC_URL_CHANGED", "delivered").await.attempts,
        10
    );
    assert_eq!(f.revs(), [1, 1, 1]);
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn reconnect_records_failed_acknowledgement_without_reposting() {
    let mut f = Fixture::new(false).await;
    sqlx::query("CREATE TRIGGER reject_delivery BEFORE UPDATE OF delivery ON publish_events BEGIN SELECT RAISE(ABORT, 'fixture'); END").execute(&f.state.pool).await.unwrap();
    f.enable().await;
    f.wait_for(|| f.revs() == [1]).await;
    f.assert_no_more_posts(&[1]).await;
    assert_eq!(f.event("PUBLIC_URL_CHANGED", "pending").await.attempts, 0);
    f.pause();
    f.exit();
    f.event("TUNNEL_RECONNECTING", "none").await;
    sqlx::query("DROP TRIGGER reject_delivery")
        .execute(&f.state.pool)
        .await
        .unwrap();
    advance_past(Duration::from_secs(1)).await;
    assert_eq!(f.event("PUBLIC_URL_CHANGED", "delivered").await.attempts, 1);
    assert_eq!(f.revs(), [1]);
    f.state.tunnel.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn discovery_times_out_and_forces_kill_after_term_grace() {
    let mut f = Fixture::new(false).await;
    let launcher = script_launcher(
        f.dir.path(),
        r#"
trap 'touch term' TERM
touch ready
while :; do sleep 1; done
"#,
    );
    let home = launcher.home.clone();
    f.pause();
    let launch = tokio::spawn(async move { launcher.start().await });
    f.wait_for(|| home.join("ready").exists()).await;
    time::advance(Duration::from_secs(59)).await;
    assert!(!home.join("term").exists());
    assert!(!launch.is_finished());
    advance_past(Duration::from_secs(1)).await;
    f.wait_for(|| home.join("term").exists()).await;
    time::advance(Duration::from_millis(4999)).await;
    assert!(!launch.is_finished());
    advance_past(Duration::from_millis(1)).await;
    f.wait_for(|| launch.is_finished()).await;
    let Err(error) = launch.await.unwrap() else {
        panic!("hostname discovery should time out")
    };
    assert!(error
        .to_string()
        .contains("timed out waiting for cloudflared hostname"));
}

#[tokio::test]
async fn connection_rewrites_from_ip_to_tunnel() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let f = Fixture::new(false).await;
    settings::set(
        &f.state.pool,
        "sharing_previous_origins",
        r#"["https://old.example","https://legacy1.example","https://legacy2.example","https://legacy3.example","https://legacy4.example","https://legacy5.example","https://legacy6.example","https://legacy7.example","https://legacy8.example","https://legacy9.example"]"#,
    )
    .await
    .unwrap();
    settings::set(
        &f.state.pool,
        "tunnel_previous_origins",
        r#"["https://old.example"]"#,
    )
    .await
    .unwrap();
    f.state.sharing.enable(f.state.clone()).await.unwrap();
    f.state.sharing.disable(&f.state.pool).await.unwrap();
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    let (ticket, _) = crate::db::devices::issue(&f.state.pool, 0).await.unwrap();
    let token = crate::db::devices::redeem(&f.state.pool, &ticket, "phone", 1)
        .await
        .unwrap()
        .credential;
    let mobile = crate::mobile_api::MobileState {
        app: f.state.clone(),
        server_id: Arc::new("server".into()),
    };
    let response = crate::mobile_api::router(mobile, crate::mobile_api::RouteKind::Lan)
        .oneshot(
            Request::builder()
                .uri("/v1/connection")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        json["public_origin"],
        f.launcher.origins[0].origin().ascii_serialization()
    );
    assert_eq!(
        json["previous_public_origins"],
        serde_json::json!([
            "https://old.example",
            "https://1.1.1.1",
            "https://legacy1.example",
            "https://legacy2.example",
            "https://legacy3.example",
            "https://legacy4.example",
            "https://legacy5.example",
            "https://legacy6.example",
            "https://legacy7.example",
            "https://legacy8.example",
            "https://legacy9.example"
        ])
    );
    f.state.tunnel.shutdown().await;
}

#[tokio::test]
async fn origin_precedence_override_tunnel_ip_relay() {
    use crate::relay::registration::{save_home, RelayRegistration};
    let mut f = Fixture::new(false).await;
    let path = f.dir.path().join("relay.json");
    save_home(
        &path,
        &RelayRegistration {
            id: "test".into(),
            public_origin: "https://relay.example/".into(),
            admin_uri: "https://admin.example/".into(),
            credential: "test".into(),
        },
    )
    .await
    .unwrap();
    tokio::fs::write(path.with_extension("enabled"), b"1")
        .await
        .unwrap();
    let addr = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    f.state.relay = Arc::new(
        crate::relay::client::Runtime::load(
            Some(format!("https://{addr}").parse().unwrap()),
            path,
            addr,
            addr,
        )
        .await
        .unwrap(),
    );
    let origin = |s: &AppState| {
        s.effective_public_base_url()
            .unwrap()
            .unwrap()
            .origin()
            .ascii_serialization()
    };
    assert_eq!(origin(&f.state), "https://relay.example");
    f.state.sharing.enable(f.state.clone()).await.unwrap();
    assert_eq!(origin(&f.state), "https://1.1.1.1");
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    assert_eq!(
        origin(&f.state),
        f.launcher.origins[0].origin().ascii_serialization()
    );
    Arc::make_mut(&mut f.state.cfg).public_base_url =
        Some("https://custom.example/".parse().unwrap());
    assert_eq!(origin(&f.state), "https://custom.example");
    assert!(f.state.address_change().is_none());
    f.state.tunnel.shutdown().await;
    f.state.sharing.shutdown().await;
    f.state.relay.set_enabled(false).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn production_launcher_uses_bound_public_port() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut state = sharing::runtime::tests::fixture(dir.path(), "127.0.0.1:0", None).await;
    let binary = dir.path().join("fake-cloudflared");
    tokio::fs::write(&binary, "#!/bin/sh\nprintf '%s\\n' \"$@\" > args\nexit 1\n")
        .await
        .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    Arc::make_mut(&mut state.cfg).cloudflared_path = binary;
    Arc::make_mut(&mut state.cfg).bind_public = "127.0.0.1:0".into();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bound = listener.local_addr().unwrap();
    state.tunnel = Arc::new(super::Runtime::with_target(bound));
    state.tunnel.enable(state.clone()).await.unwrap();
    let args = dir.path().join("tunnel/args");
    let contents = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(contents) = tokio::fs::read_to_string(&args).await {
                if contents.lines().any(|arg| arg == format!("http://{bound}")) {
                    break contents;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        contents.lines().any(|arg| arg == format!("http://{bound}")),
        "{contents}"
    );
    state.tunnel.shutdown().await;
}

#[tokio::test]
async fn notices_follow_winning_origin() {
    let mut f = Fixture::new(false).await;
    settings::set(
        &f.state.pool,
        "sharing_address_change",
        r#"{"from":"https://old.example","to":"https://1.1.1.1","at":1}"#,
    )
    .await
    .unwrap();
    f.state.sharing.enable(f.state.clone()).await.unwrap();
    assert!(matches!(
        f.state.address_change(),
        Some((Source::Direct, _))
    ));
    f.enable().await;
    f.event("PUBLIC_URL_CHANGED", "delivered").await;
    assert!(
        f.state.address_change().is_none(),
        "direct notice must not leak while tunnel wins"
    );
    Arc::make_mut(&mut f.state.cfg).public_base_url =
        Some("https://custom.example".parse().unwrap());
    assert!(matches!(
        f.state.address_change(),
        Some((Source::Direct, _))
    ));
    Arc::make_mut(&mut f.state.cfg).public_base_url = None;
    f.state.tunnel.shutdown().await;
    assert!(matches!(
        f.state.address_change(),
        Some((Source::Direct, _))
    ));
    f.state.sharing.shutdown().await;
}
