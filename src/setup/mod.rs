pub mod tools;

use crate::{
    config::Config,
    launch, lock,
    uninstall::{
        helper::spawn_helper,
        program::{current_kind, InstallKind},
    },
};
use anyhow::Context;
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    routing::{get as route_get, post},
    Json, Router,
};
use serde::Serialize;
use std::{
    collections::HashMap, ffi::OsString, path::PathBuf, process::Stdio, sync::Arc, time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::Mutex,
};

#[derive(Clone)]
struct App {
    inner: Arc<Mutex<Inner>>,
    active: Arc<std::sync::Mutex<String>>,
    token: String,
    origin: String,
    cfg: Config,
    file: Option<PathBuf>,
    tools: PathBuf,
}
struct Inner {
    status: String,
    detail: String,
    child: Option<tokio::process::Child>,
    owner: Option<String>,
}
#[derive(Serialize)]
struct View {
    status: String,
    detail: String,
    active: String,
}

pub async fn desktop(args: Vec<OsString>) -> anyhow::Result<()> {
    let file = match args.as_slice() {
        [] => None,
        [flag, path] if flag == "--config" => Some(PathBuf::from(path)),
        _ => anyhow::bail!("usage: --desktop [--config PATH]"),
    };
    let values = file
        .as_ref()
        .map(|p| launch::load_file(p))
        .transpose()?
        .unwrap_or_default();
    let get = |key: &str| {
        std::env::var(key)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| values.get(key).cloned().filter(|v| !v.trim().is_empty()))
    };
    let data = launch::resolve_data_dir(get)?;
    tokio::fs::create_dir_all(&data).await?;
    let metadata = data.join("desktop-session.json");
    let _lock = match lock::acquire(&data.join("desktop.lock")) {
        Ok(lock) => lock,
        Err(_) => {
            for _ in 0..350 {
                if let Ok(content) = tokio::fs::read(&metadata).await {
                    if let Ok(session) = serde_json::from_slice::<HashMap<String, String>>(&content)
                    {
                        if let (Some(url), Some(token)) = (session.get("url"), session.get("token"))
                        {
                            if reqwest::Client::builder()
                                .no_proxy()
                                .build()?
                                .post(format!("{url}/reopen"))
                                .header("x-desktop-token", token)
                                .send()
                                .await
                                .is_ok_and(|r| r.status().is_success())
                            {
                                return Ok(());
                            }
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            anyhow::bail!("desktop session is already running but unavailable");
        }
    };
    let tool_dir = data.join("tools");
    let cfg = Config::from_lookup(|key| {
        if key == "DATA_DIR" {
            return Some(data.to_string_lossy().into_owned());
        }
        get(key).or_else(|| match key {
            "YTDLP_PATH" => Some(
                tool_dir
                    .join(format!("yt-dlp{}", std::env::consts::EXE_SUFFIX))
                    .to_string_lossy()
                    .into_owned(),
            ),
            "FFMPEG_PATH" => Some(
                tool_dir
                    .join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX))
                    .to_string_lossy()
                    .into_owned(),
            ),
            "FFPROBE_PATH" => Some(
                tool_dir
                    .join(format!("ffprobe{}", std::env::consts::EXE_SUFFIX))
                    .to_string_lossy()
                    .into_owned(),
            ),
            _ => None,
        })
    })?;
    let ready = launch::check_tools(&cfg).await.is_ok();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://localhost:{}", listener.local_addr()?.port());
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let app = App {
        active: Arc::new(std::sync::Mutex::new(String::new())),
        inner: Arc::new(Mutex::new(Inner {
            status: if ready { "starting" } else { "prepare" }.into(),
            detail: String::new(),
            child: None,
            owner: None,
        })),
        token: token.clone(),
        origin: origin.clone(),
        cfg,
        file,
        tools: tool_dir,
    };
    let router = router(app.clone());
    let info = serde_json::to_vec(&HashMap::from([("url", &origin), ("token", &token)]))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&metadata)?;
        use std::io::Write;
        f.write_all(&info)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&metadata, info)?;
    open_browser(&format!("{origin}/#{token}"))?;
    if ready {
        tokio::spawn(start(app));
    }
    axum::serve(listener, router).await?;
    Ok(())
}
fn router(app: App) -> Router {
    Router::new()
        .route("/", route_get(page))
        .route("/status", route_get(status))
        .route("/action", post(action))
        .route("/reopen", post(reopen))
        .route("/uninstall", post(uninstall))
        .with_state(app)
}

fn authorized(app: &App, h: &HeaderMap, browser: bool) -> bool {
    h.get(header::HOST).and_then(|v| v.to_str().ok())
        == Some(app.origin.trim_start_matches("http://"))
        && h.get("x-desktop-token").and_then(|v| v.to_str().ok()) == Some(&app.token)
        && (!browser || h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) == Some(&app.origin))
}
async fn page(State(app): State<App>, h: HeaderMap) -> impl IntoResponse {
    if h.get(header::HOST).and_then(|v| v.to_str().ok())
        != Some(app.origin.trim_start_matches("http://"))
    {
        return (StatusCode::FORBIDDEN, Html("")).into_response();
    }
    Html(
        include_str!("../../templates/desktop_setup.html")
            .replace("PLATFORM_LABEL", &platform_label()),
    )
    .into_response()
}
async fn status(State(app): State<App>, h: HeaderMap) -> impl IntoResponse {
    if !authorized(&app, &h, false) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut i = app.inner.lock().await;
    if i.status == "running"
        && i.child
            .as_mut()
            .is_some_and(|c| c.try_wait().ok().flatten().is_some())
    {
        i.child = None;
        i.owner = None;
        i.status = "ready".into();
    }
    Json(View {
        status: i.status.clone(),
        detail: i.detail.clone(),
        active: app.active.lock().unwrap().clone(),
    })
    .into_response()
}
async fn action(State(app): State<App>, h: HeaderMap) -> impl IntoResponse {
    if !authorized(&app, &h, true) {
        return StatusCode::FORBIDDEN;
    }
    let mut i = app.inner.lock().await;
    let requested = h.get("x-desktop-action").and_then(|v| v.to_str().ok());
    match (requested, i.status.as_str()) {
        (Some("install"), "prepare" | "error" | "full") => {
            i.status = "loading".into();
            i.detail.clear();
            drop(i);
            tokio::spawn(install(app));
        }
        (Some("start"), "ready") => {
            i.status = "starting".into();
            i.detail.clear();
            drop(i);
            tokio::spawn(start(app));
        }
        (Some("stop"), "running") => {
            i.detail = stop_child(&mut i)
                .await
                .err()
                .map_or_else(String::new, |e| e.to_string());
            i.status = "ready".into();
        }
        _ => return StatusCode::CONFLICT,
    }
    StatusCode::OK
}
async fn stop_child(i: &mut Inner) -> anyhow::Result<()> {
    i.owner = None;
    if let Some(mut child) = i.child.take() {
        // Close the child's control pipe, so it can stop its workers on every platform.
        drop(child.stdin.take());
        // Include HTTP drain, sharing cleanup, and time for the remaining workers and DB.
        let wait = crate::HTTP_DRAIN
            + crate::services::sharing::runtime::SHUTDOWN_BUDGET
            + Duration::from_secs(3);
        match tokio::time::timeout(wait, child.wait()).await {
            Ok(Ok(status)) if status.success() => {}
            Ok(_) => anyhow::bail!("Tube2Pod không dừng được an toàn."),
            Err(_) => {
                let _ = child.kill().await;
                anyhow::bail!("Tube2Pod chưa dừng hẳn.");
            }
        }
    }
    Ok(())
}

async fn stop_before_uninstall(
    inner: &Mutex<Inner>,
    helper: impl std::future::Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<()> {
    stop_child(&mut *inner.lock().await).await?;
    helper.await
}

async fn uninstall(State(app): State<App>, h: HeaderMap) -> StatusCode {
    if !authorized(&app, &h, false) {
        return StatusCode::FORBIDDEN;
    }
    let Ok(exe) = std::env::current_exe() else {
        return StatusCode::CONFLICT;
    };
    if !matches!(
        current_kind(&exe),
        InstallKind::Deb | InstallKind::MacPkg { .. } | InstallKind::WindowsInno { .. }
    ) {
        return StatusCode::CONFLICT;
    }
    let mut i = app.inner.lock().await;
    if i.status != "running" {
        return StatusCode::CONFLICT;
    }
    i.status = "uninstalling".into();
    i.detail.clear();
    drop(i);
    tokio::spawn(async move {
        // Let the owner server deliver its final page before stopping it.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let data = app.cfg.data_dir;
        let file = app.file;
        let result = stop_before_uninstall(&app.inner, async move {
            tokio::task::spawn_blocking(move || spawn_helper(&data, &exe, file.as_deref(), false))
                .await
                .context("Không chạy được chương trình gỡ Tube2Pod.")?
        })
        .await;
        if let Err(error) = result {
            tracing::error!(error = %error, "could not start uninstall");
            let mut i = app.inner.lock().await;
            i.status = "ready".into();
            i.detail = format!("Không gỡ được Tube2Pod. {error}");
        } else {
            std::process::exit(0);
        }
    });
    StatusCode::ACCEPTED
}

async fn install(app: App) {
    let active = app.active.clone();
    let result = tools::install(&app.tools, |name| {
        *active.lock().unwrap() = name.into();
    })
    .await;
    let result = match result {
        Ok(()) => launch::check_tools(&app.cfg).await,
        Err(e) => Err(e),
    };
    let mut i = app.inner.lock().await;
    match result {
        Ok(()) => {
            i.status = "ready".into();
            i.detail.clear();
        }
        Err(e) => {
            i.status = if e.chain().any(|cause| {
                cause
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| matches!(error.raw_os_error(), Some(28 | 112)))
            }) {
                "full"
            } else {
                "error"
            }
            .into();
            i.detail = format!("{e:#}");
        }
    }
}
async fn start(app: App) {
    let result: anyhow::Result<(tokio::process::Child, String)> = async {
        let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
        if let Some(file) = &app.file {
            cmd.arg("--config").arg(file);
        }
        cmd.env("DATA_DIR", &app.cfg.data_dir)
            .env(
                "TUBE2POD_DESKTOP_SESSION",
                app.cfg.data_dir.join("desktop-session.json"),
            )
            .env("YTDLP_PATH", &app.cfg.ytdlp_path)
            .env("FFMPEG_PATH", &app.cfg.ffmpeg_path)
            .env("FFPROBE_PATH", &app.cfg.ffprobe_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        let stdout = child.stdout.take().context("server stdout unavailable")?;
        let mut lines = BufReader::new(stdout).lines();
        let owner = tokio::time::timeout(Duration::from_secs(30), async {
            while let Some(line) = lines.next_line().await? {
                if let Some(url) = line.strip_prefix("Owner: ") {
                    return Ok::<_, anyhow::Error>(url.to_string());
                }
            }
            let err = if let Some(stderr) = child.stderr.take() {
                use tokio::io::AsyncReadExt;
                let mut s = String::new();
                BufReader::new(stderr).read_to_string(&mut s).await?;
                s
            } else {
                String::new()
            };
            anyhow::bail!("{err}")
        })
        .await
        .context("server startup timed out")??;
        let client = reqwest::Client::builder().no_proxy().build()?;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if client.get(&owner).send().await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .context("owner did not become ready")?;
        tokio::spawn(async move { while lines.next_line().await.ok().flatten().is_some() {} });
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while lines.next_line().await.ok().flatten().is_some() {}
            });
        }
        Ok((child, owner))
    }
    .await;
    let mut i = app.inner.lock().await;
    match result {
        Ok((child, owner)) => {
            let _ = open_browser(&owner);
            i.child = Some(child);
            i.owner = Some(owner);
            i.status = "running".into();
        }
        Err(e) => {
            i.status = "ready".into();
            i.detail = format!("{e:#}");
        }
    }
}
async fn reopen(State(app): State<App>, h: HeaderMap) -> impl IntoResponse {
    if !authorized(&app, &h, false) {
        return StatusCode::FORBIDDEN;
    }
    let mut i = app.inner.lock().await;
    if i.status == "uninstalling" {
        return StatusCode::CONFLICT;
    }
    if i.child
        .as_mut()
        .is_some_and(|c| c.try_wait().ok().flatten().is_some())
    {
        i.child = None;
        i.owner = None;
        i.status = "ready".into();
    }
    let _ = open_browser(&format!("{}/#{}", app.origin, app.token));
    if let Some(owner) = &i.owner {
        let _ = open_browser(owner);
    } else if i.status == "ready" {
        i.status = "starting".into();
        i.detail.clear();
        drop(i);
        tokio::spawn(start(app));
    }
    StatusCode::OK
}
fn open_browser(url: &str) -> anyhow::Result<()> {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(url).spawn().context("open browser")?;
    Ok(())
}

fn platform_label() -> String {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "Windows x64",
        ("linux", "x86_64") => "Ubuntu Desktop x64",
        ("macos", "aarch64") => "macOS · Apple Silicon",
        ("macos", "x86_64") => "macOS · Intel",
        _ => "Tube2Pod",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn i4_launcher_waits_for_sharing_release_before_uninstall_helper() {
        const CHILD: &str = "TUBE2POD_TEST_STALLED_SHARING_CHILD";
        if let Some(dir) = std::env::var_os(CHILD) {
            crate::services::sharing::runtime::tests::run_stalled_sharing_child(
                PathBuf::from(dir).as_path(),
            )
            .await;
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "setup::tests::i4_launcher_waits_for_sharing_release_before_uninstall_helper",
            ])
            .env(CHILD, path)
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let marker = |name| async move {
            tokio::time::timeout(Duration::from_secs(8), async {
                while !path.join(name).exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        };
        marker("router-pending").await;
        let inner = Mutex::new(Inner {
            status: "running".into(),
            detail: String::new(),
            child: Some(child),
            owner: None,
        });
        let stop = stop_before_uninstall(&inner, async {
            // Substitute a marker for the uninstall helper, which must not run before cleanup.
            assert!(path.join("router-released").exists());
            std::fs::write(path.join("helper"), "")?;
            anyhow::Ok(())
        });
        tokio::pin!(stop);
        assert!(futures_util::poll!(&mut stop).is_pending());
        marker("pipe-closed").await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(13)).await;
        assert!(
            futures_util::poll!(&mut stop).is_pending(),
            "launcher killed the child before its cleanup budget"
        );
        assert!(!path.join("helper").exists());
        tokio::time::resume();
        std::fs::write(path.join("proceed"), "").unwrap();
        tokio::time::timeout(Duration::from_secs(8), stop)
            .await
            .unwrap()
            .unwrap();
        assert!(path.join("helper").exists());
    }

    #[tokio::test]
    async fn launcher_uninstall_requires_token() {
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("localhost:{}", listener.local_addr().unwrap().port());
        let tool = crate::test_tools::tool(
            dir.path(),
            "waiting-child",
            &format!(
                "delayed-write\nms=30000\nstarted={}\nfinished={}",
                dir.path().join("started").display(),
                dir.path().join("finished").display()
            ),
        );
        let mut child = tokio::process::Command::new(tool)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        assert!(child.try_wait().unwrap().is_none());
        let app = App {
            inner: Arc::new(Mutex::new(Inner {
                status: "running".into(),
                detail: String::new(),
                child: Some(child),
                owner: Some("owner".into()),
            })),
            active: Default::default(),
            token: "secret".into(),
            origin: format!("http://{host}"),
            cfg: Config::from_lookup(|key| {
                (key == "DATA_DIR").then(|| dir.path().display().to_string())
            })
            .unwrap(),
            file: None,
            tools: dir.path().join("tools"),
        };
        let response = router(app.clone())
            .oneshot(
                Request::post("/uninstall")
                    .header(header::HOST, host)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let mut inner = app.inner.lock().await;
        let child = inner.child.as_mut().expect("launcher dropped the child");
        assert!(
            child.try_wait().unwrap().is_none(),
            "launcher stopped the child"
        );
        child.kill().await.unwrap();
        assert_eq!(inner.status, "running");
        assert_eq!(inner.owner.as_deref(), Some("owner"));
    }
}
