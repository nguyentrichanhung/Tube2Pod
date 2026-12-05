use super::{
    registry::{commit_origin, Commit},
    verify::{probe, verify, Probe, VerifyError},
};
use axum::{routing::get, Router};
use std::{sync::Arc, time::Duration};
use url::Url;

#[tokio::test]
async fn commit_origin_is_atomic_and_monotonic() {
    let pool = crate::db::test_pool().await;
    let origin = |i| Url::parse(&format!("https://host{i}.example")).unwrap();
    assert!(matches!(
        commit_origin(&pool, &origin(0)).await.unwrap(),
        Commit::Changed {
            rev: 1,
            change: None
        }
    ));
    assert_eq!(
        crate::db::settings::get(&pool, "tunnel_change")
            .await
            .unwrap(),
        None
    );
    match commit_origin(&pool, &origin(1)).await.unwrap() {
        Commit::Changed {
            rev: 2,
            change: Some(change),
        } => assert_eq!(change.from, origin(0).origin().ascii_serialization()),
        _ => panic!("unexpected commit"),
    }
    assert!(matches!(
        commit_origin(&pool, &origin(1)).await.unwrap(),
        Commit::Unchanged
    ));
    for i in 2..14 {
        commit_origin(&pool, &origin(i)).await.unwrap();
    }
    let history: Vec<String> = serde_json::from_str(
        &crate::db::settings::get(&pool, "tunnel_previous_origins")
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(history.len(), 10);
}

pub(super) async fn serve(router: Router) -> (Url, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (url, task)
}

#[tokio::test]
async fn verify_checks_feed_head_and_range() {
    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route(
            "/feed/x.xml",
            get(|| async { "<rss><enclosure url=\"http://old.invalid/audio/x\"/></rss>" }),
        )
        .route("/audio/x", get(|| async { "1234" }));
    let (origin, server) = serve(app).await;
    let result = verify(
        &reqwest::Client::new(),
        &origin,
        Some(Probe {
            feed_path: "/feed/x.xml".into(),
        }),
        Duration::from_millis(100),
    )
    .await;
    assert_eq!(result, Err(VerifyError::Range));
    server.abort();
}

#[tokio::test]
async fn verify_retries_until_ready() {
    let started = std::time::Instant::now();
    let (origin, server) = serve(Router::new().route(
        "/healthz",
        get(move || async move {
            if started.elapsed() < Duration::from_secs(2) {
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            } else {
                axum::http::StatusCode::OK
            }
        }),
    ))
    .await;
    assert_eq!(
        verify(
            &reqwest::Client::new(),
            &origin,
            None,
            Duration::from_secs(10)
        )
        .await,
        Ok(())
    );
    server.abort();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    assert_eq!(
        verify(
            &reqwest::Client::new(),
            &origin,
            None,
            Duration::from_millis(100)
        )
        .await,
        Err(VerifyError::Timeout)
    );
}

#[tokio::test]
async fn verify_without_published_show_checks_health_only() {
    let pool = crate::db::test_pool().await;
    assert!(probe(&pool).await.unwrap().is_none());
    let dir = tempfile::tempdir().unwrap();
    let cfg = crate::config::Config::from_lookup(|key| {
        if key == "DATA_DIR" {
            Some(dir.path().display().to_string())
        } else {
            None
        }
    })
    .unwrap();
    let state = crate::state::AppState {
        pool,
        cfg: Arc::new(cfg),
        notify: Default::default(),
        relay: Default::default(),
        sharing: Default::default(),
        tunnel: Default::default(),
    };
    let (origin, server) = serve(crate::web::public::public_router(state)).await;
    assert_eq!(
        verify(
            &reqwest::Client::new(),
            &origin,
            None,
            Duration::from_secs(1)
        )
        .await,
        Ok(())
    );
    server.abort();
}

#[tokio::test]
async fn verify_published_feed_on_public_router() {
    use crate::db::{
        episodes::{self, NewEpisode},
        shows::{self, NewShow},
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cfg = crate::config::Config::from_lookup(|key| match key {
        "DATA_DIR" => Some(dir.path().display().to_string()),
        "PUBLIC_BASE_URL" => Some("https://old.example.test".into()),
        _ => None,
    })
    .unwrap();
    let pool = crate::db::test_pool().await;
    let show = shows::create(
        &pool,
        NewShow {
            title: "Show".into(),
            description: "Description".into(),
            category: "Technology".into(),
            owner_name: "Owner".into(),
            owner_email: "owner@example.test".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let show = shows::set_cover(&pool, show.id, "cover.jpg", false, false)
        .await
        .unwrap();
    let show = shows::set_feed_enabled(&pool, show.id, true).await.unwrap();
    let episode = episodes::create(
        &pool,
        NewEpisode {
            show_id: show.id,
            video_id: "v1".into(),
            source_url: "https://example.test".into(),
            source_title: "Episode".into(),
            source_channel: "".into(),
            source_duration_s: None,
            source_thumbnail_url: None,
            source_upload_date: None,
            language: "vi".into(),
            source_audio_track: None,
            source_description: None,
        },
    )
    .await
    .unwrap();
    let path = cfg
        .data_dir
        .join("audio")
        .join(format!("{}-1.mp3", episode.uuid));
    tokio::fs::create_dir_all(path.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&path, b"123456").await.unwrap();
    episodes::set_audio(
        &pool,
        &episode.uuid,
        path.to_str().unwrap(),
        6,
        1,
        "hash",
        1,
    )
    .await
    .unwrap();
    episodes::fixture_finish(
        &pool,
        &episode.uuid,
        crate::models::stage::PUBLISHED,
        crate::models::status::PUBLISHED,
        true,
    )
    .await
    .unwrap();
    let selected = probe(&pool).await.unwrap().unwrap();
    assert_eq!(selected.feed_path, format!("/feed/{}.xml", show.feed_token));
    let state = crate::state::AppState {
        pool,
        cfg: Arc::new(cfg),
        notify: Default::default(),
        relay: Default::default(),
        sharing: Default::default(),
        tunnel: Default::default(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::web::public::public_router(state))
            .await
            .unwrap();
    });
    assert_eq!(
        verify(
            &reqwest::Client::new(),
            &origin,
            Some(selected),
            Duration::from_secs(3)
        )
        .await,
        Ok(())
    );
    server.abort();
}

#[tokio::test]
async fn registry_rolls_back_all_settings_on_failure() {
    let pool = crate::db::test_pool().await;
    let first = Url::parse("https://first.example").unwrap();
    commit_origin(&pool, &first).await.unwrap();
    sqlx::query("CREATE TRIGGER fail_change BEFORE INSERT ON settings WHEN NEW.key = 'tunnel_change' BEGIN SELECT RAISE(ABORT, 'failed'); END")
        .execute(&pool).await.unwrap();
    assert!(
        commit_origin(&pool, &Url::parse("https://second.example").unwrap())
            .await
            .is_err()
    );
    assert_eq!(
        crate::db::settings::get(&pool, "tunnel_origin")
            .await
            .unwrap()
            .as_deref(),
        Some("https://first.example")
    );
    assert_eq!(
        crate::db::settings::get(&pool, "tunnel_rev")
            .await
            .unwrap()
            .as_deref(),
        Some("1")
    );
    assert_eq!(
        crate::db::settings::get(&pool, "tunnel_previous_origins")
            .await
            .unwrap()
            .as_deref(),
        Some("[]")
    );
}
