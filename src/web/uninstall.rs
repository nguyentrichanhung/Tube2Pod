use crate::{
    db::{episodes, shows},
    error::AppResult,
    state::AppState,
    uninstall::{
        helper::UNKNOWN_INSTALL,
        program::{current_kind, InstallKind},
        purge::preview_size,
    },
    web::csrf::{self, CsrfToken},
};
use askama::Template;
use axum::{
    extract::{rejection::FormRejection, Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
    Extension, Form, Router,
};
use serde::Deserialize;
use std::{net::Ipv4Addr, path::Path, time::Duration};
use unicode_normalization::UnicodeNormalization;

const CONFIRMATION: &str = "GỠ CÀI ĐẶT";
const WRONG_CONFIRMATION: &str = "Gõ đúng GỠ CÀI ĐẶT để xác nhận";
const OPEN_FROM_APP: &str =
    "Hãy mở Tube2Pod bằng biểu tượng ứng dụng trên máy này rồi vào Cài đặt › Gỡ cài đặt.";
const UNREACHABLE: &str =
    "Không liên lạc được với Tube2Pod Desktop. Hãy mở lại Tube2Pod rồi thử lại.";

type DetectInstall = fn() -> InstallKind;

pub(super) fn routes(detect: DetectInstall) -> Router<AppState> {
    Router::new()
        .route("/uninstall", get(index).post(submit))
        .layer(Extension(detect))
        .layer(middleware::from_fn(csrf::csrf_middleware))
        .layer(middleware::from_fn(local_uninstall_origin))
        .layer(middleware::from_fn(super::errors::html_errors))
}

async fn local_uninstall_origin(request: Request, next: Next) -> Response {
    // Only the owner listener (exact localhost origin, checked upstream) may start an
    // uninstall. The admin listener can sit behind a proxy, so it only shows instructions.
    if request.extensions().get::<url::Url>().is_none() && request.method() != Method::GET {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

pub(super) fn detect_current() -> InstallKind {
    std::env::current_exe().map_or(InstallKind::Unknown, |exe| current_kind(&exe))
}

pub fn confirmation_matches(input: &str) -> bool {
    input.trim().nfc().eq(CONFIRMATION.nfc())
}

#[derive(Template)]
#[template(path = "uninstall.html")]
struct UninstallPage {
    csrf: String,
    preview: Option<Preview>,
}

struct Preview {
    data_dir: String,
    show_count: usize,
    episode_count: i64,
    size: String,
    sharing: bool,
    instructions: Option<&'static str>,
    error: Option<&'static str>,
}

impl Preview {
    async fn load(
        state: &AppState,
        instructions: Option<&'static str>,
        error: Option<&'static str>,
    ) -> AppResult<Self> {
        let data_dir = state.cfg.data_dir.clone();
        let bytes = tokio::task::spawn_blocking(move || {
            preview_size(&data_dir, std::env::home_dir().as_deref())
        })
        .await
        .map_err(anyhow::Error::from)?;
        Ok(Self {
            data_dir: state.cfg.data_dir.display().to_string(),
            show_count: shows::list(&state.pool).await?.len(),
            episode_count: episodes::count(&state.pool, &episodes::EpisodeFilter::default())
                .await?,
            size: bytes.map_or_else(|_| "Không tính được".into(), display_size),
            sharing: state.sharing.status().enabled || state.cfg.public_base_url.is_some(),
            instructions,
            error,
        })
    }
}

impl UninstallPage {
    fn response(self, status: StatusCode) -> AppResult<Response> {
        Ok((status, Html(self.render()?)).into_response())
    }
}

fn display_size(bytes: u64) -> String {
    let mut size = bytes as f64;
    for unit in ["byte", "KB", "MB", "GB", "TB"] {
        if size < 1024.0 || unit == "TB" {
            return if unit == "byte" {
                format!("{bytes} byte")
            } else {
                format!("{size:.1} {unit}")
            };
        }
        size /= 1024.0;
    }
    unreachable!()
}

fn instructions(kind: InstallKind, desktop_session: Option<&Path>) -> Option<&'static str> {
    match kind {
        InstallKind::Unknown => Some(UNKNOWN_INSTALL),
        InstallKind::Systemd => {
            Some("Để gỡ bản cài máy chủ, chạy lệnh sudo sh /opt/tube2pod/uninstall-linux-x86_64.sh")
        }
        _ if kind == InstallKind::Portable || desktop_session.is_none() => {
            Some("Tắt Tube2Pod, chạy tube2pod --uninstall-data với cùng tệp cấu hình đã dùng để mở Tube2Pod (thêm --config <tệp> nếu có), kiểm tra thư mục dữ liệu nó báo khớp với thư mục bên dưới, rồi xoá thư mục đã giải nén.")
        }
        _ => None,
    }
}

async fn index(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    Extension(detect): Extension<DetectInstall>,
    owner: Option<Extension<url::Url>>,
) -> AppResult<Response> {
    let instructions = instructions(detect(), state.cfg.desktop_session.as_deref());
    // The admin listener is read-only: an install that needs the app gets pointed to it.
    let instructions = if owner.is_none() {
        instructions.or(Some(OPEN_FROM_APP))
    } else {
        instructions
    };
    UninstallPage {
        csrf: token.0,
        preview: Some(Preview::load(&state, instructions, None).await?),
    }
    .response(StatusCode::OK)
}

#[derive(Default, Deserialize)]
struct UninstallForm {
    #[serde(default)]
    _csrf: String,
    #[serde(default)]
    confirm: String,
}

async fn submit(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    Extension(detect): Extension<DetectInstall>,
    headers: HeaderMap,
    form: Result<Form<UninstallForm>, FormRejection>,
) -> AppResult<Response> {
    let form = form.map(|Form(form)| form).unwrap_or_default();
    csrf::verify(&token, &headers, &form._csrf)?;
    let confirmed = confirmation_matches(&form.confirm);
    let session = state.cfg.desktop_session.as_deref();
    let instructions = instructions(detect(), session);
    let (status, error) = if !confirmed {
        (StatusCode::BAD_REQUEST, Some(WRONG_CONFIRMATION))
    } else if instructions.is_some() {
        (StatusCode::CONFLICT, None)
    } else if let Some(session) = session {
        if forward(session).await.is_ok() {
            return UninstallPage {
                csrf: token.0,
                preview: None,
            }
            .response(StatusCode::OK);
        }
        (StatusCode::BAD_GATEWAY, Some(UNREACHABLE))
    } else {
        (StatusCode::CONFLICT, None)
    };
    UninstallPage {
        csrf: token.0,
        preview: Some(Preview::load(&state, instructions, error).await?),
    }
    .response(status)
}

#[derive(Deserialize)]
struct DesktopSession {
    url: String,
    token: String,
}

async fn forward(path: &Path) -> anyhow::Result<()> {
    let DesktopSession { url, token } = serde_json::from_slice(&tokio::fs::read(path).await?)?;
    // Only the IPv4 loopback origin written by the launcher can receive its token.
    let port = url
        .strip_prefix("http://localhost:")
        .and_then(|port| port.parse::<std::num::NonZeroU16>().ok())
        .ok_or_else(|| anyhow::anyhow!("unexpected desktop session URL"))?
        .get();
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve("localhost", (Ipv4Addr::LOCALHOST, port).into())
        .timeout(Duration::from_secs(5))
        .build()?
        .post(format!("http://localhost:{port}/uninstall"))
        .header("x-desktop-token", token)
        .send()
        .await?;
    anyhow::ensure!(
        response.status() == StatusCode::ACCEPTED,
        "launcher declined uninstall"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, mobile_api, web};
    use axum::{
        body::{to_bytes, Body},
        http::{header, Request},
        routing::post,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tower::ServiceExt;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    struct Fixture {
        state: AppState,
        calls: Arc<AtomicUsize>,
        server: tokio::task::JoinHandle<()>,
        dir: tempfile::TempDir,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    impl Fixture {
        async fn new() -> Self {
            // Purge refuses symlinked ancestors (e.g. macOS /var/folders), so use the real path.
            let dir = tempfile::tempdir().unwrap();
            let real = dir.path().canonicalize().unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let session = real.as_path().join("desktop-session.json");
            std::fs::write(
                &session,
                format!(r#"{{"url":"http://localhost:{port}","token":"launcher-secret"}}"#),
            )
            .unwrap();
            let cfg = Config::from_lookup(|key| match key {
                "DATA_DIR" => Some(real.as_path().display().to_string()),
                "TUBE2POD_DESKTOP_SESSION" => Some(session.display().to_string()),
                "PUBLIC_BASE_URL" => Some("https://pod.example".into()),
                _ => None,
            })
            .unwrap();
            let calls = Arc::new(AtomicUsize::new(0));
            let seen = calls.clone();
            let launcher = Router::new().route(
                "/uninstall",
                post(move |headers: HeaderMap| async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    if headers
                        .get("x-desktop-token")
                        .is_some_and(|v| v == "launcher-secret")
                    {
                        StatusCode::ACCEPTED
                    } else {
                        StatusCode::FORBIDDEN
                    }
                }),
            );
            let server =
                tokio::spawn(async move { axum::serve(listener, launcher).await.unwrap() });
            Self {
                state: AppState {
                    pool: crate::db::test_pool().await,
                    cfg: Arc::new(cfg),
                    notify: Default::default(),
                    relay: Default::default(),
                    sharing: Default::default(),
                    tunnel: Default::default(),
                },
                calls,
                server,
                dir,
            }
        }

        fn router(&self, detect: fn() -> InstallKind) -> Router {
            // Stand in for the owner listener, which has validated the localhost origin.
            routes(detect)
                .layer(Extension(url::Url::parse("http://localhost").unwrap()))
                .with_state(self.state.clone())
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    fn submit(confirm: &str, with_csrf: bool) -> Request<Body> {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("confirm", confirm);
        if with_csrf {
            form.append_pair("_csrf", TOKEN);
        }
        Request::post("/uninstall")
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::COOKIE, format!("t2p_csrf={TOKEN}"))
            .header(header::ACCEPT, "text/html")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.finish()))
            .unwrap()
    }

    fn preview_request() -> Request<Body> {
        Request::get("/uninstall")
            .header(header::HOST, "localhost")
            .body(Body::empty())
            .unwrap()
    }

    async fn html(response: Response, status: StatusCode) -> String {
        assert_eq!(response.status(), status);
        String::from_utf8(
            to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap()
    }

    #[test]
    fn confirmation_accepts_nfc_nfd_and_spaces() {
        assert!(confirmation_matches(" GỠ CÀI ĐẶT "));
        assert!(confirmation_matches(
            &"GỠ CÀI ĐẶT".nfd().collect::<String>()
        ));
        assert!(!confirmation_matches("go cai dat"));
        assert!(!confirmation_matches("GỠ"));
    }

    #[tokio::test]
    async fn post_without_csrf_is_forbidden_and_does_nothing() {
        let fixture = Fixture::new().await;
        for router in [
            web::admin_router(fixture.state.clone()),
            fixture.router(|| InstallKind::Deb),
        ] {
            for request in [
                submit("GỠ CÀI ĐẶT", false),
                Request::post("/uninstall").body(Body::empty()).unwrap(),
            ] {
                let response = router.clone().oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
            }
        }
        assert_eq!(fixture.calls(), 0);
    }

    #[tokio::test]
    async fn post_with_wrong_confirmation_rerenders_form() {
        let fixture = Fixture::new().await;
        let response = fixture
            .router(|| InstallKind::Deb)
            .oneshot(submit("GỠ", true))
            .await
            .unwrap();
        let page = html(response, StatusCode::BAD_REQUEST).await;
        assert!(page.contains("Gõ đúng GỠ CÀI ĐẶT"));
        assert!(page.contains(r#"name="confirm""#));
        assert_eq!(fixture.calls(), 0);
    }

    #[tokio::test]
    async fn post_forwards_to_launcher_with_token() {
        let fixture = Fixture::new().await;
        let response = fixture
            .router(|| InstallKind::Deb)
            .oneshot(submit("GỠ CÀI ĐẶT", true))
            .await
            .unwrap();
        let page = html(response, StatusCode::OK).await;
        assert!(page.contains("Đang gỡ Tube2Pod"));
        assert!(page.contains("dữ liệu vẫn còn nguyên"));
        assert!(page.contains("Bạn có thể đóng tab này"));
        assert_eq!(fixture.calls(), 1);
    }

    #[tokio::test]
    async fn admin_listener_never_starts_uninstall() {
        let fixture = Fixture::new().await;
        let admin = web::admin_router(fixture.state.clone());
        // Even a loopback-looking request with a matching origin may come through a proxy.
        for host in ["localhost", "127.0.0.1", "[::1]", "pod.example.test"] {
            let mut request = submit("GỠ CÀI ĐẶT", true);
            request
                .headers_mut()
                .insert(header::HOST, host.parse().unwrap());
            request
                .headers_mut()
                .insert(header::ORIGIN, format!("http://{host}").parse().unwrap());
            let response = admin.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{host}");
        }
        assert_eq!(fixture.calls(), 0);

        // Read-only page: install-specific guidance, otherwise point to the app.
        for (detect, expected) in [
            (
                (|| InstallKind::Deb) as DetectInstall,
                "mở Tube2Pod bằng biểu tượng ứng dụng",
            ),
            (|| InstallKind::Systemd, "uninstall-linux-x86_64.sh"),
            (|| InstallKind::Portable, "--uninstall-data"),
            (|| InstallKind::Unknown, "Cài đặt Windows"),
        ] {
            // Same routes and layers as the admin listener merges, with a fixed install kind.
            let legacy = routes(detect).with_state(fixture.state.clone());
            let page = html(
                legacy.oneshot(preview_request()).await.unwrap(),
                StatusCode::OK,
            )
            .await;
            assert!(page.contains(expected), "{expected}");
            assert!(!page.contains(r#"name="confirm""#));
        }

        let response = admin.oneshot(
            Request::post("/settings")
                .header(header::HOST, "pod.example.test")
                .header(header::ORIGIN, "https://pod.example.test")
                .header(header::COOKIE, format!("t2p_csrf={TOKEN}"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("_csrf={TOKEN}&owner_name=Owner&owner_email=owner%40example.test&max_source_minutes=120&min_source_seconds=30"))).unwrap(),
        ).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn owner_listener_starts_uninstall() {
        let fixture = Fixture::new().await;
        let owner = web::owner_router(
            fixture.state.clone(),
            url::Url::parse("http://localhost:8402").unwrap(),
        );
        let mut request = submit("GỠ CÀI ĐẶT", true);
        request
            .headers_mut()
            .insert(header::HOST, "localhost:8402".parse().unwrap());
        request
            .headers_mut()
            .insert(header::ORIGIN, "http://localhost:8402".parse().unwrap());
        let response = owner.oneshot(request).await.unwrap();
        // Detection uses the real test binary; any outcome is fine except a refused origin.
        assert_ne!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn uninstall_route_absent_from_public_router() {
        let fixture = Fixture::new().await;
        let now = crate::db::now_ts();
        let (ticket, _) = crate::db::devices::issue(&fixture.state.pool, now)
            .await
            .unwrap();
        let grant = crate::db::devices::redeem(&fixture.state.pool, &ticket, "Điện thoại", now)
            .await
            .unwrap();
        let mobile = mobile_api::MobileState {
            app: fixture.state.clone(),
            server_id: Arc::new("test".into()),
        };
        for router in [
            web::public::public_router(fixture.state.clone()),
            mobile_api::router(mobile.clone(), mobile_api::RouteKind::Lan),
            mobile_api::router(mobile, mobile_api::RouteKind::Relay),
        ] {
            for method in ["GET", "POST"] {
                let response = router
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method(method)
                            .uri("/uninstall")
                            .header(
                                header::AUTHORIZATION,
                                format!("Bearer {}", grant.credential),
                            )
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::NOT_FOUND);
            }
        }
    }

    #[tokio::test]
    async fn unsupported_installs_only_show_instructions_and_refuse_post() {
        let mut fixture = Fixture::new().await;
        let cases: [(DetectInstall, &str); 3] = [
            (|| InstallKind::Unknown, "Cài đặt Windows › Ứng dụng"),
            (|| InstallKind::Portable, "tube2pod --uninstall-data"),
            (
                || InstallKind::Systemd,
                "sudo sh /opt/tube2pod/uninstall-linux-x86_64.sh",
            ),
        ];
        for (kind, message) in cases {
            let router = fixture.router(kind);
            let page = html(
                router.clone().oneshot(preview_request()).await.unwrap(),
                StatusCode::OK,
            )
            .await;
            assert!(page.contains(message));
            assert!(!page.contains(r#"name="confirm""#));
            let page = html(
                router.oneshot(submit("GỠ CÀI ĐẶT", true)).await.unwrap(),
                StatusCode::CONFLICT,
            )
            .await;
            assert!(page.contains(message));
            assert!(!page.contains(r#"name="confirm""#));
        }
        Arc::make_mut(&mut fixture.state.cfg).desktop_session = None;
        let response = fixture
            .router(|| InstallKind::Deb)
            .oneshot(submit("GỠ CÀI ĐẶT", true))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(fixture.calls(), 0);
    }

    #[tokio::test]
    async fn unavailable_launcher_displays_retry_instructions() {
        let fixture = Fixture::new().await;
        std::fs::remove_file(fixture.dir.path().join("desktop-session.json")).unwrap();
        let response = fixture
            .router(|| InstallKind::Deb)
            .oneshot(submit("GỠ CÀI ĐẶT", true))
            .await
            .unwrap();
        let page = html(response, StatusCode::BAD_GATEWAY).await;
        assert!(page.contains("Không liên lạc được với Tube2Pod Desktop"));
        assert_eq!(fixture.calls(), 0);
    }

    #[tokio::test]
    async fn session_cannot_forward_to_another_host() {
        let fixture = Fixture::new().await;
        let file = fixture.dir.path().join("desktop-session.json");
        let session = std::fs::read_to_string(&file)
            .unwrap()
            .replace("localhost", "127.0.0.1");
        std::fs::write(file, session).unwrap();
        let response = fixture
            .router(|| InstallKind::Deb)
            .oneshot(submit("GỠ CÀI ĐẶT", true))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(fixture.calls(), 0);
    }

    #[tokio::test]
    async fn uninstall_mentions_sharing_when_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let state =
            crate::services::sharing::runtime::tests::fixture(dir.path(), "127.0.0.1:0", None)
                .await;
        state.sharing.enable(state.clone()).await.unwrap();
        let preview = Preview::load(&state, None, None).await.unwrap();
        assert!(preview.sharing);
        let page = UninstallPage {
            csrf: TOKEN.into(),
            preview: Some(preview),
        }
        .render()
        .unwrap();
        assert!(page.contains("Quy tắc mở cổng do Tube2Pod tự tạo sẽ được gỡ khi dừng Tube2Pod hoặc tự hết hạn sau 1 giờ. Nếu bạn đã tự chuyển tiếp cổng 443 trên router, hãy tự gỡ quy tắc đó."));
        assert!(!page.contains(concat!("Duck", " DNS")));
        state.sharing.shutdown().await;
    }

    #[tokio::test]
    async fn page_shows_data_summary_and_sharing_reminder() {
        let mut fixture = Fixture::new().await;
        std::fs::write(fixture.dir.path().join("tube2pod.db"), vec![0; 2048]).unwrap();
        std::fs::create_dir(fixture.dir.path().join("audio")).unwrap();
        std::fs::write(fixture.dir.path().join("audio/episode.mp3"), vec![0; 1024]).unwrap();
        // Keep both unrelated names and objects of the wrong type for an allowed name.
        std::fs::write(fixture.dir.path().join("notes.txt"), vec![0; 64 * 1024]).unwrap();
        std::fs::write(fixture.dir.path().join("tools"), vec![0; 32 * 1024]).unwrap();
        std::fs::create_dir(fixture.dir.path().join("tube2pod.db-wal")).unwrap();
        std::fs::write(
            fixture.dir.path().join("tube2pod.db-wal/keep.txt"),
            vec![0; 16 * 1024],
        )
        .unwrap();
        let get = || preview_request();
        let page = html(
            fixture
                .router(|| InstallKind::Deb)
                .oneshot(get())
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        assert!(page.contains("0 show"));
        assert!(page.contains("0 tập"));
        assert!(page.contains("3.1 KB"));
        assert!(!page.contains(concat!("Duck", " DNS")));
        assert!(page.contains("Điện thoại đã ghép nối sẽ mất kết nối."));
        assert!(page.contains("cổng 443"));
        assert!(page.contains("Quy tắc mở cổng do Tube2Pod tự tạo sẽ được gỡ khi dừng Tube2Pod hoặc tự hết hạn sau 1 giờ."));
        Arc::make_mut(&mut fixture.state.cfg).public_base_url = None;
        let page = html(
            fixture
                .router(|| InstallKind::Deb)
                .oneshot(get())
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        assert!(!page.contains("Quy tắc mở cổng do Tube2Pod tự tạo"));
    }
}
