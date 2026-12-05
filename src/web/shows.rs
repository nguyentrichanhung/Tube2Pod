use crate::db::{episodes, shows};
use crate::error::{AppError, AppResult};
use crate::models::{Episode, Show};
use crate::services::shows as show_service;
use crate::state::AppState;
use crate::web::csrf::{self, CsrfToken};
use crate::web::library::LibraryRow;
use crate::web::pagination::Pagination;
use askama::Template;
use axum::body::{Body, Bytes};
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Extension;
use axum::Form;
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct ChecklistItem {
    pub label: &'static str,
    pub ok: bool,
}

pub fn feed_checklist(show: &Show) -> Vec<ChecklistItem> {
    vec![
        ChecklistItem {
            label: "Tên show",
            ok: !show.title.trim().is_empty(),
        },
        ChecklistItem {
            label: "Mô tả",
            ok: !show.description.trim().is_empty(),
        },
        ChecklistItem {
            label: "Danh mục",
            ok: !show.category.trim().is_empty(),
        },
        ChecklistItem {
            label: "Tên chủ sở hữu",
            ok: !show.owner_name.trim().is_empty(),
        },
        ChecklistItem {
            label: "Email chủ sở hữu",
            ok: !show.owner_email.trim().is_empty(),
        },
        ChecklistItem {
            label: "Ảnh bìa",
            ok: show
                .cover_path
                .as_deref()
                .is_some_and(|path| !path.trim().is_empty()),
        },
    ]
}

pub struct ShowCard {
    pub show: Show,
    pub episode_count: i64,
    pub last_episode: Option<String>,
    pub has_cover: bool,
    pub initial: String,
}

pub fn card_initial(title: &str) -> String {
    title
        .trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into())
}

const SHOW_PAGE_SIZE: i64 = 12;

#[derive(Debug, Clone)]
pub struct ShowCounts {
    pub total: i64,
    pub feed_on: i64,
    pub feed_off: i64,
}

#[derive(Template)]
#[template(path = "shows.html")]
pub struct ShowsTemplate {
    csrf: String,
    cards: Vec<ShowCard>,
    query: ShowsQuery,
    counts: ShowCounts,
    pagination: Pagination,
}

impl ShowsTemplate {
    pub fn language_label(&self, language: &str) -> &'static str {
        crate::models::language_label(language)
    }
}

#[derive(Template)]
#[template(path = "show_detail.html")]
pub struct ShowDetailTemplate {
    csrf: String,
    show: Show,
    tab: String,
    rows: Vec<LibraryRow>,
    episode_count: usize,
    checklist: Vec<ChecklistItem>,
    can_enable: bool,
    feed_url: String,
    change: Option<super::sharing::ChangeNotice>,
    cover_url: String,
    selectable: bool,
    show_column: bool,
    pagination: Pagination,
}

#[derive(Debug, Deserialize)]
pub struct CreateShowForm {
    pub _csrf: String,
    pub title: String,
    pub language: String,
    pub category: String,
    pub description: String,
}

#[derive(Debug, Deserialize)]
pub struct ShowEditForm {
    pub _csrf: String,
    pub title: String,
    pub author: String,
    pub description: String,
    pub language: String,
    pub website_url: String,
    pub category: String,
    pub explicit: Option<String>,
    pub auto_publish: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ConfirmForm {
    pub _csrf: String,
    pub confirm_title: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct DeleteQuery {
    pub _csrf: Option<String>,
    pub confirm_title: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FeedToggleForm {
    pub _csrf: String,
    pub enabled: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct TabQuery {
    pub tab: Option<String>,
    pub page: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ShowsQuery {
    pub q: Option<String>,
    pub filter: Option<String>,
    pub sort: Option<String>,
    pub page: Option<i64>,
}

impl ShowsQuery {
    fn page(&self) -> i64 {
        self.page.unwrap_or(1).max(1)
    }

    fn search(&self) -> Option<&str> {
        self.q.as_deref().map(str::trim).filter(|v| !v.is_empty())
    }

    fn feed(&self) -> Option<bool> {
        match self.filter.as_deref() {
            Some("feed_on") => Some(true),
            Some("feed_off") => Some(false),
            _ => None,
        }
    }

    fn newest_first(&self) -> bool {
        self.sort.as_deref() != Some("title")
    }

    fn is_filter(&self, filter: &str) -> bool {
        match filter {
            "feed_on" => self.filter.as_deref() == Some("feed_on"),
            "feed_off" => self.filter.as_deref() == Some("feed_off"),
            _ => self.feed().is_none(),
        }
    }

    fn url_for(&self, page: i64) -> String {
        self.url(
            page,
            self.filter.as_deref().unwrap_or("all"),
            self.sort_value(),
        )
    }

    fn filter_url(&self, filter: &str) -> String {
        self.url(1, filter, self.sort_value())
    }

    fn sort_value(&self) -> &str {
        if self.newest_first() {
            "newest"
        } else {
            "title"
        }
    }

    fn url(&self, page: i64, filter: &str, sort: &str) -> String {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        if let Some(value) = self.search() {
            serializer.append_pair("q", value);
        }
        if filter != "all" {
            serializer.append_pair("filter", filter);
        }
        if sort != "newest" {
            serializer.append_pair("sort", sort);
        }
        if page > 1 {
            serializer.append_pair("page", &page.to_string());
        }
        let params = serializer.finish();
        if params.is_empty() {
            "/shows".into()
        } else {
            format!("/shows?{params}")
        }
    }
}

pub async fn index(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    Query(query): Query<ShowsQuery>,
) -> AppResult<Html<String>> {
    let search = query.search().map(str::to_string);
    let feed = query.feed();
    let total_matching = shows::count_matching(&state.pool, search.as_deref(), feed).await?;
    let pagination = Pagination::new(total_matching, query.page(), SHOW_PAGE_SIZE, "show", |p| {
        query.url_for(p)
    });
    let page_shows = shows::list_page(
        &state.pool,
        &shows::ShowPageQuery {
            search,
            feed,
            newest_first: query.newest_first(),
            limit: SHOW_PAGE_SIZE,
            offset: (pagination.page - 1) * SHOW_PAGE_SIZE,
        },
    )
    .await?;
    let mut cards = Vec::new();
    for show in page_shows {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM episodes WHERE show_id = ?1")
            .bind(show.id)
            .fetch_one(&state.pool)
            .await?;
        let last_episode: Option<String> = sqlx::query_scalar(
            "SELECT source_title FROM episodes WHERE show_id = ?1
             ORDER BY created_at DESC, uuid DESC LIMIT 1",
        )
        .bind(show.id)
        .fetch_optional(&state.pool)
        .await?;
        let has_cover = show
            .cover_path
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty());
        let initial = card_initial(&show.title);
        cards.push(ShowCard {
            show,
            episode_count: count,
            last_episode,
            has_cover,
            initial,
        });
    }
    let (feed_on, feed_off) = shows::feed_counts(&state.pool).await?;
    Ok(Html(
        ShowsTemplate {
            csrf: token.0,
            cards,
            counts: ShowCounts {
                total: feed_on + feed_off,
                feed_on,
                feed_off,
            },
            query,
            pagination,
        }
        .render()?,
    ))
}

pub async fn create(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Form(form): Form<CreateShowForm>,
) -> AppResult<Response> {
    csrf::verify(&token, &headers, &form._csrf)?;
    let show = show_service::create(
        &state,
        shows::NewShow {
            title: form.title,
            description: form.description,
            category: form.category,
            language: form.language,
            ..shows::NewShow::default()
        },
    )
    .await?;
    Ok(redirect_response(
        &headers,
        &format!("/shows/{id}", id = show.id),
    ))
}

pub async fn detail(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    Path(id): Path<i64>,
    Query(query): Query<TabQuery>,
) -> AppResult<Html<String>> {
    let show = shows::get(&state.pool, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let tab = match query.tab.as_deref() {
        Some("info") => "info",
        Some("feed") => "feed",
        _ => "episodes",
    };
    let total = episodes::count_for_show(&state.pool, id).await?;
    let pagination = Pagination::new(total, query.page.unwrap_or(1), 25, "tập", |page| {
        format!("/shows/{id}?tab=episodes&page={page}")
    });
    let episodes =
        episodes::list_for_show_page(&state.pool, id, 25, (pagination.page - 1) * 25).await?;
    let rows: Vec<LibraryRow> = episodes
        .into_iter()
        .map(|episode| LibraryRow {
            episode,
            show_title: show.title.clone(),
        })
        .collect();
    let episode_count = total as usize;
    let feed_url = state
        .effective_public_base_url()?
        .map(|url| {
            format!(
                "{}/feed/{}.xml",
                url.as_str().trim_end_matches('/'),
                show.feed_token
            )
        })
        .unwrap_or_default();
    let cover_url = format!("/shows/{}/cover", show.id);
    let checklist = feed_checklist(&show);
    let can_enable = checklist.iter().all(|item| item.ok);
    Ok(Html(
        ShowDetailTemplate {
            csrf: token.0,
            show,
            tab: tab.into(),
            rows,
            episode_count,
            checklist,
            can_enable,
            feed_url,
            change: state
                .sharing
                .status()
                .change
                .as_ref()
                .map(super::sharing::change_notice),
            cover_url,
            selectable: false,
            show_column: false,
            pagination,
        }
        .render()?,
    ))
}

pub async fn update(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<ShowEditForm>,
) -> AppResult<Response> {
    csrf::verify(&token, &headers, &form._csrf)?;
    show_service::update(
        &state,
        id,
        shows::ShowPatch {
            title: Some(form.title),
            author: Some(form.author),
            description: Some(form.description),
            category: Some(form.category),
            explicit: Some(form.explicit.is_some()),
            language: Some(form.language),
            website_url: Some(form.website_url),
            auto_publish: Some(form.auto_publish.is_some()),
            ..shows::ShowPatch::default()
        },
    )
    .await?;
    Ok(redirect_response(
        &headers,
        &format!("/shows/{id}?tab=info"),
    ))
}

pub async fn cover_preview(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    request: Request<Body>,
) -> AppResult<Response> {
    let show = shows::get(&state.pool, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let path = show.cover_path.ok_or(AppError::NotFound)?;
    let mut response =
        crate::web::public::serve_contained(&state, PathBuf::from(path), request).await?;
    if matches!(
        response.status(),
        StatusCode::OK | StatusCode::PARTIAL_CONTENT | StatusCode::NOT_MODIFIED
    ) {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    Ok(response)
}

pub async fn upload_cover(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> AppResult<Response> {
    let mut bytes = None;
    let mut form_token = String::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?
    {
        let name = field.name().map(str::to_string);
        match name.as_deref() {
            Some("_csrf") => {
                form_token = field
                    .text()
                    .await
                    .map_err(|e| AppError::BadRequest(e.to_string()))?;
            }
            Some("cover") => {
                bytes = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| AppError::BadRequest(e.to_string()))?,
                );
            }
            _ => {}
        }
    }
    csrf::verify(&token, &headers, &form_token)?;
    let bytes = bytes.ok_or_else(|| AppError::BadRequest("Thiếu file ảnh bìa.".into()))?;
    show_service::upload_cover(&state, id, &bytes).await?;
    Ok(redirect_response(
        &headers,
        &format!("/shows/{id}?tab=info"),
    ))
}

pub async fn toggle_feed(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<FeedToggleForm>,
) -> AppResult<Response> {
    csrf::verify(&token, &headers, &form._csrf)?;
    let show = shows::get(&state.pool, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let enabled = form.enabled.is_some();
    if enabled && !show.feed_complete() {
        return Err(AppError::BadRequest(
            "Feed còn thiếu thông tin bắt buộc.".into(),
        ));
    }
    shows::set_feed_enabled(&state.pool, show.id, enabled).await?;
    Ok(redirect_response(
        &headers,
        &format!("/shows/{id}?tab=feed"),
    ))
}

pub async fn rotate_feed(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<ConfirmForm>,
) -> AppResult<Response> {
    csrf::verify(&token, &headers, &form._csrf)?;
    let show = shows::get(&state.pool, id)
        .await?
        .ok_or(AppError::NotFound)?;
    if show.title != form.confirm_title.trim() {
        return Err(AppError::BadRequest("Tên show xác nhận không khớp.".into()));
    }
    shows::rotate_feed_token(&state.pool, id).await?;
    Ok(redirect_response(
        &headers,
        &format!("/shows/{id}?tab=feed"),
    ))
}

pub async fn publish_ready(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<ConfirmForm>,
) -> AppResult<Response> {
    csrf::verify(&token, &headers, &form._csrf)?;
    episodes::publish_ready(&state.pool, id).await?;
    state.notify.notify_one();
    Ok(redirect_response(
        &headers,
        &format!("/shows/{id}?tab=feed"),
    ))
}

pub async fn delete(
    State(state): State<AppState>,
    Extension(token): Extension<CsrfToken>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(query): Query<DeleteQuery>,
    body: Bytes,
) -> AppResult<Response> {
    let form_token = form_value(&body, "_csrf");
    let provided = form_token
        .as_deref()
        .filter(|value| !value.is_empty())
        .or(query._csrf.as_deref())
        .unwrap_or("");
    csrf::verify(&token, &headers, provided)?;
    let form_title = form_value(&body, "confirm_title");
    let confirm_title = form_title
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .or(query.confirm_title.as_deref())
        .unwrap_or("");
    let show = shows::get(&state.pool, id)
        .await?
        .ok_or(AppError::NotFound)?;
    if show.title != confirm_title.trim() {
        return Err(AppError::BadRequest("Tên show xác nhận không khớp.".into()));
    }
    let mut offset = 0;
    loop {
        let batch = episodes::list(
            &state.pool,
            &episodes::EpisodeFilter {
                show_id: Some(id),
                limit: Some(500),
                offset: Some(offset),
                ..episodes::EpisodeFilter::default()
            },
        )
        .await?;
        if batch.is_empty() {
            break;
        }
        let batch_len = batch.len();
        for episode in &batch {
            let _ = episodes::cancel(&state.pool, &episode.uuid).await;
            purge_episode_files(&state.cfg.data_dir, episode).await;
        }
        offset += batch_len as i64;
        if batch_len < 500 {
            break;
        }
    }
    state.notify.notify_one();
    shows::delete(&state.pool, id).await?;
    let _ = tokio::fs::remove_dir_all(state.cfg.data_dir.join("shows").join(id.to_string())).await;
    Ok(redirect_response(&headers, "/shows"))
}

pub async fn purge_episode_files(data_dir: &std::path::Path, episode: &Episode) {
    if let Some(path) = &episode.audio_path {
        let _ = tokio::fs::remove_file(path).await;
    }
    if let Some(path) = &episode.transcript_path {
        let _ = tokio::fs::remove_file(path).await;
    }
    let _ = crate::cleanup::purge_episode_files(data_dir, episode, false).await;
}

fn form_value(body: &[u8], key: &str) -> Option<String> {
    url::form_urlencoded::parse(body)
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

fn is_htmx(headers: &HeaderMap) -> bool {
    headers
        .get("hx-request")
        .and_then(|value| value.to_str().ok())
        == Some("true")
}

pub(crate) fn redirect_response(headers: &HeaderMap, location: &str) -> Response {
    if is_htmx(headers) {
        let mut response = StatusCode::OK.into_response();
        let value =
            HeaderValue::from_str(location).unwrap_or_else(|_| HeaderValue::from_static("/"));
        response.headers_mut().insert("hx-redirect", value);
        response
    } else {
        Redirect::to(location).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::db::{episodes, shows};
    use crate::models::{stage, status, Show};
    use crate::state::AppState;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Method, Request, StatusCode};
    use image::GenericImageView;
    use std::sync::Arc;
    use tokio::sync::Notify;
    use tower::ServiceExt;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    struct Ctx {
        state: AppState,
        _dir: tempfile::TempDir,
    }

    async fn ctx() -> Ctx {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let cfg = Config::from_lookup(move |key| match key {
            "PUBLIC_BASE_URL" => Some("https://pod.example.ts.net:8443".into()),
            "DATA_DIR" => Some(path.display().to_string()),
            _ => None,
        })
        .unwrap();
        Ctx {
            state: AppState {
                pool: crate::db::test_pool().await,
                cfg: Arc::new(cfg),
                notify: Arc::new(Notify::new()),
                relay: Default::default(),
                sharing: Default::default(),
                tunnel: Default::default(),
            },
            _dir: dir,
        }
    }

    fn show() -> Show {
        Show {
            id: 1,
            title: "Show".into(),
            author: "".into(),
            description: "Mô tả".into(),
            category: "Technology".into(),
            owner_name: "Owner".into(),
            owner_email: "owner@example.com".into(),
            explicit: false,
            language: "vi".into(),
            website_url: "".into(),
            cover_path: Some("/data/cover.jpg".into()),
            cover_version: 1,
            cover_custom: false,
            feed_token: "token".into(),
            feed_enabled: false,
            auto_publish: true,
            created_at: 0,
            updated_at: 0,
        }
    }

    async fn complete_show(context: &Ctx, title: &str) -> Show {
        let show = shows::create(
            &context.state.pool,
            shows::NewShow {
                title: title.into(),
                description: "Mô tả".into(),
                owner_name: "Owner".into(),
                owner_email: "owner@example.com".into(),
                ..shows::NewShow::default()
            },
        )
        .await
        .unwrap();
        shows::set_cover(&context.state.pool, show.id, "/tmp/cover.jpg", false, false)
            .await
            .unwrap()
    }

    fn form(pairs: &[(&str, &str)]) -> String {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in pairs {
            serializer.append_pair(key, value);
        }
        serializer.finish()
    }

    async fn send(
        context: &Ctx,
        method: Method,
        path: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> axum::response::Response {
        send_with_headers(context, method, path, content_type, body, &[]).await
    }

    async fn send_with_headers(
        context: &Ctx,
        method: Method,
        path: &str,
        content_type: &str,
        body: Vec<u8>,
        extra_headers: &[(&str, &str)],
    ) -> axum::response::Response {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::COOKIE, format!("t2p_csrf={TOKEN}"));
        for (key, value) in extra_headers {
            request = request.header(*key, *value);
        }
        crate::web::admin_router(context.state.clone())
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap()
    }

    async fn post_form(context: &Ctx, path: &str, body: String) -> axum::response::Response {
        send(
            context,
            Method::POST,
            path,
            "application/x-www-form-urlencoded",
            body.into_bytes(),
        )
        .await
    }

    fn edit_form(title: &str) -> String {
        edit_form_with(title, "Mô tả", "Technology", "Owner", "owner@example.com")
    }

    fn edit_form_with(
        title: &str,
        description: &str,
        category: &str,
        owner_name: &str,
        owner_email: &str,
    ) -> String {
        form(&[
            ("_csrf", TOKEN),
            ("title", title),
            ("author", "Author"),
            ("description", description),
            ("language", "vi"),
            ("website_url", ""),
            ("category", category),
            ("owner_name", owner_name),
            ("owner_email", owner_email),
            ("default_minutes", "10"),
        ])
    }

    fn multipart_cover_body(boundary: &str, token: &str, file: &[u8]) -> Vec<u8> {
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"_csrf\"\r\n\r\n{token}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"cover\"; filename=\"cover.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(file);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        body
    }

    #[test]
    fn checklist_requires_every_apple_field() {
        assert!(feed_checklist(&show()).iter().all(|item| item.ok));
        let mut missing = show();
        missing.owner_email.clear();
        assert!(feed_checklist(&missing)
            .iter()
            .any(|item| !item.ok && item.label == "Email chủ sở hữu"));
    }

    #[tokio::test]
    async fn create_generates_a_cover_and_inherits_owner_settings() {
        let context = ctx().await;
        crate::db::settings::set_many(
            &context.state.pool,
            &[
                ("owner_name", "Chủ show"),
                ("owner_email", "owner@example.com"),
                ("auto_publish_default", "false"),
                ("default_explicit", "true"),
            ],
        )
        .await
        .unwrap();

        let response = post_form(
            &context,
            "/shows",
            form(&[
                ("_csrf", TOKEN),
                ("title", "Show mới"),
                ("description", "Mô tả"),
                ("language", "vi"),
                ("category", "Technology"),
                ("default_minutes", "10"),
            ]),
        )
        .await;

        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let location = response
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let created = shows::list(&context.state.pool).await.unwrap();
        assert_eq!(created.len(), 1);
        assert_eq!(location, format!("/shows/{}", created[0].id));
        assert_eq!(created[0].owner_name, "Chủ show");
        assert_eq!(created[0].owner_email, "owner@example.com");
        assert!(!created[0].auto_publish);
        assert!(created[0].explicit);
        assert!(!created[0].feed_enabled);
        let cover = created[0].cover_path.as_deref().unwrap();
        assert!(std::path::Path::new(cover).is_file());
    }

    #[tokio::test]
    async fn create_rejects_unsupported_language_and_blank_title() {
        let context = ctx().await;

        let bad_language = post_form(
            &context,
            "/shows",
            form(&[
                ("_csrf", TOKEN),
                ("title", "Show"),
                ("description", "Mô tả"),
                ("language", "ja"),
                ("category", "Technology"),
                ("default_minutes", "10"),
            ]),
        )
        .await;
        assert_eq!(bad_language.status(), StatusCode::BAD_REQUEST);

        let blank_title = post_form(
            &context,
            "/shows",
            form(&[
                ("_csrf", TOKEN),
                ("title", "  "),
                ("description", "Mô tả"),
                ("language", "vi"),
                ("category", "Technology"),
                ("default_minutes", "10"),
            ]),
        )
        .await;
        assert_eq!(blank_title.status(), StatusCode::BAD_REQUEST);
        assert!(shows::list(&context.state.pool).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn toggle_feed_refuses_incomplete_shows_and_enables_complete_ones() {
        let context = ctx().await;
        let incomplete = shows::create(
            &context.state.pool,
            shows::NewShow {
                title: "Chưa đủ".into(),
                ..shows::NewShow::default()
            },
        )
        .await
        .unwrap();
        let path = format!("/shows/{}/feed/toggle", incomplete.id);

        let rejected = post_form(
            &context,
            &path,
            form(&[("_csrf", TOKEN), ("enabled", "on")]),
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        assert!(
            !shows::get(&context.state.pool, incomplete.id)
                .await
                .unwrap()
                .unwrap()
                .feed_enabled
        );

        let complete = complete_show(&context, "Đã đủ").await;
        let accepted = post_form(
            &context,
            &format!("/shows/{}/feed/toggle", complete.id),
            form(&[("_csrf", TOKEN), ("enabled", "on")]),
        )
        .await;
        assert_eq!(accepted.status(), StatusCode::SEE_OTHER);
        assert!(
            shows::get(&context.state.pool, complete.id)
                .await
                .unwrap()
                .unwrap()
                .feed_enabled
        );

        let disabled = post_form(
            &context,
            &format!("/shows/{}/feed/toggle", complete.id),
            form(&[("_csrf", TOKEN)]),
        )
        .await;
        assert_eq!(disabled.status(), StatusCode::SEE_OTHER);
        assert!(
            !shows::get(&context.state.pool, complete.id)
                .await
                .unwrap()
                .unwrap()
                .feed_enabled
        );
    }

    #[tokio::test]
    async fn rotate_feed_requires_the_exact_show_title() {
        let context = ctx().await;
        let show = complete_show(&context, "Tên show").await;
        let path = format!("/shows/{}/feed/rotate", show.id);

        let rejected = post_form(
            &context,
            &path,
            form(&[("_csrf", TOKEN), ("confirm_title", "sai tên")]),
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            shows::get(&context.state.pool, show.id)
                .await
                .unwrap()
                .unwrap()
                .feed_token,
            show.feed_token
        );

        let accepted = post_form(
            &context,
            &path,
            form(&[("_csrf", TOKEN), ("confirm_title", "Tên show")]),
        )
        .await;
        assert_eq!(accepted.status(), StatusCode::SEE_OTHER);
        assert_ne!(
            shows::get(&context.state.pool, show.id)
                .await
                .unwrap()
                .unwrap()
                .feed_token,
            show.feed_token
        );
    }

    #[tokio::test]
    async fn delete_requires_the_exact_title_and_purges_episode_files() {
        let context = ctx().await;
        let show = complete_show(&context, "Xoá tôi").await;
        let episode = episodes::create(
            &context.state.pool,
            episodes::NewEpisode {
                show_id: show.id,
                video_id: "delete00001".into(),
                source_url: "https://www.youtube.com/watch?v=delete00001".into(),
                source_title: "Tập".into(),
                source_channel: String::new(),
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
        let audio_dir = context.state.cfg.data_dir.join("audio");
        let transcript_dir = context.state.cfg.data_dir.join("transcripts");
        tokio::fs::create_dir_all(&audio_dir).await.unwrap();
        tokio::fs::create_dir_all(&transcript_dir).await.unwrap();
        let audio = audio_dir.join(format!("{}-1.mp3", episode.uuid));
        let transcript = transcript_dir.join(format!("{}.txt", episode.uuid));
        let raw_caption = transcript_dir.join(format!("{}.json3", episode.uuid));
        tokio::fs::write(&audio, b"audio").await.unwrap();
        tokio::fs::write(&transcript, b"transcript").await.unwrap();
        tokio::fs::write(&raw_caption, b"{}").await.unwrap();
        sqlx::query("UPDATE episodes SET transcript_path = ?1 WHERE uuid = ?2")
            .bind(transcript.display().to_string())
            .bind(&episode.uuid)
            .execute(&context.state.pool)
            .await
            .unwrap();
        let path = format!("/shows/{}", show.id);

        let rejected = send(
            &context,
            Method::DELETE,
            &path,
            "application/x-www-form-urlencoded",
            form(&[("_csrf", TOKEN), ("confirm_title", "sai")]).into_bytes(),
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        assert!(shows::get(&context.state.pool, show.id)
            .await
            .unwrap()
            .is_some());

        let accepted = send(
            &context,
            Method::DELETE,
            &path,
            "application/x-www-form-urlencoded",
            form(&[("_csrf", TOKEN), ("confirm_title", "Xoá tôi")]).into_bytes(),
        )
        .await;
        assert_eq!(accepted.status(), StatusCode::SEE_OTHER);
        assert!(shows::get(&context.state.pool, show.id)
            .await
            .unwrap()
            .is_none());
        assert!(episodes::get(&context.state.pool, &episode.uuid)
            .await
            .unwrap()
            .is_none());
        assert!(!audio.exists());
        assert!(!transcript.exists());
        assert!(!raw_caption.exists());
    }

    #[tokio::test]
    async fn show_delete_route_accepts_csrf_and_title_from_the_query() {
        let context = ctx().await;
        let show = complete_show(&context, "Xoá tôi").await;
        let query = form(&[("_csrf", TOKEN), ("confirm_title", "Xoá tôi")]);

        let response = send(
            &context,
            Method::DELETE,
            &format!("/shows/{}?{query}", show.id),
            "application/x-www-form-urlencoded",
            Vec::new(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert!(shows::get(&context.state.pool, show.id)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn post_delete_alias_uses_hx_redirect_for_htmx_requests() {
        let context = ctx().await;
        let show = complete_show(&context, "Xoá tôi").await;

        let response = send_with_headers(
            &context,
            Method::POST,
            &format!("/shows/{}/delete", show.id),
            "application/x-www-form-urlencoded",
            form(&[("_csrf", TOKEN), ("confirm_title", "Xoá tôi")]).into_bytes(),
            &[("hx-request", "true")],
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get(header::LOCATION).is_none());
        assert_eq!(
            response
                .headers()
                .get("hx-redirect")
                .unwrap()
                .to_str()
                .unwrap(),
            "/shows"
        );
        assert!(shows::get(&context.state.pool, show.id)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn renaming_regenerates_generated_covers_but_keeps_custom_ones() {
        let context = ctx().await;
        let generated = complete_show(&context, "Tên cũ").await;
        let response = send(
            &context,
            Method::PATCH,
            &format!("/shows/{}", generated.id),
            "application/x-www-form-urlencoded",
            edit_form("Tên mới").into_bytes(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let generated = shows::get(&context.state.pool, generated.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(generated.title, "Tên mới");
        assert_eq!(generated.cover_version, 2);
        assert!(!generated.cover_custom);
        assert!(std::path::Path::new(generated.cover_path.as_deref().unwrap()).is_file());

        let custom = complete_show(&context, "Bìa riêng").await;
        let custom = shows::set_cover(
            &context.state.pool,
            custom.id,
            "/tmp/custom.jpg",
            true,
            true,
        )
        .await
        .unwrap();
        let response = send(
            &context,
            Method::PATCH,
            &format!("/shows/{}", custom.id),
            "application/x-www-form-urlencoded",
            edit_form("Tên khác").into_bytes(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let custom = shows::get(&context.state.pool, custom.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(custom.title, "Tên khác");
        assert_eq!(custom.cover_version, 2);
        assert!(custom.cover_custom);
        assert_eq!(custom.cover_path.as_deref(), Some("/tmp/custom.jpg"));
    }

    #[tokio::test]
    async fn htmx_writes_return_hx_redirect_without_swapping_the_page() {
        let context = ctx().await;
        let show = complete_show(&context, "Tên cũ").await;

        let updated = send_with_headers(
            &context,
            Method::PATCH,
            &format!("/shows/{}", show.id),
            "application/x-www-form-urlencoded",
            edit_form("Tên mới").into_bytes(),
            &[("hx-request", "true")],
        )
        .await;
        assert_eq!(updated.status(), StatusCode::OK);
        assert!(updated.headers().get(header::LOCATION).is_none());
        assert_eq!(
            updated
                .headers()
                .get("hx-redirect")
                .unwrap()
                .to_str()
                .unwrap(),
            format!("/shows/{}?tab=info", show.id)
        );
        assert_eq!(
            shows::get(&context.state.pool, show.id)
                .await
                .unwrap()
                .unwrap()
                .title,
            "Tên mới"
        );

        let deleted = send_with_headers(
            &context,
            Method::DELETE,
            &format!("/shows/{}", show.id),
            "application/x-www-form-urlencoded",
            form(&[("_csrf", TOKEN), ("confirm_title", "Tên mới")]).into_bytes(),
            &[("hx-request", "true")],
        )
        .await;
        assert_eq!(deleted.status(), StatusCode::OK);
        assert_eq!(
            deleted
                .headers()
                .get("hx-redirect")
                .unwrap()
                .to_str()
                .unwrap(),
            "/shows"
        );
        assert!(shows::get(&context.state.pool, show.id)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn post_fallback_routes_edit_and_delete_shows() {
        let context = ctx().await;
        let show = complete_show(&context, "Tên cũ").await;

        let edited = post_form(
            &context,
            &format!("/shows/{}/edit", show.id),
            edit_form("Tên mới"),
        )
        .await;
        assert_eq!(edited.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            shows::get(&context.state.pool, show.id)
                .await
                .unwrap()
                .unwrap()
                .title,
            "Tên mới"
        );

        let deleted = post_form(
            &context,
            &format!("/shows/{}/delete", show.id),
            form(&[("_csrf", TOKEN), ("confirm_title", "Tên mới")]),
        )
        .await;
        assert_eq!(deleted.status(), StatusCode::SEE_OTHER);
        assert!(shows::get(&context.state.pool, show.id)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn editing_incomplete_fields_disables_an_enabled_feed() {
        let context = ctx().await;
        let show = complete_show(&context, "Show").await;
        shows::set_feed_enabled(&context.state.pool, show.id, true)
            .await
            .unwrap();
        shows::set_cover(&context.state.pool, show.id, "", false, false)
            .await
            .unwrap();

        let response = send(
            &context,
            Method::PATCH,
            &format!("/shows/{}", show.id),
            "application/x-www-form-urlencoded",
            edit_form_with("Show", "", "", "", "").into_bytes(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let updated = shows::get(&context.state.pool, show.id)
            .await
            .unwrap()
            .unwrap();
        assert!(!updated.feed_complete());
        assert!(!updated.feed_enabled);
    }

    #[tokio::test]
    async fn update_rejects_a_blank_title() {
        let context = ctx().await;
        let show = complete_show(&context, "Tên gốc").await;

        let response = send(
            &context,
            Method::PATCH,
            &format!("/shows/{}", show.id),
            "application/x-www-form-urlencoded",
            edit_form("   ").into_bytes(),
        )
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            shows::get(&context.state.pool, show.id)
                .await
                .unwrap()
                .unwrap()
                .title,
            "Tên gốc"
        );
    }

    #[tokio::test]
    async fn form_writes_reject_cross_site_requests() {
        let context = ctx().await;
        let show = complete_show(&context, "Tên gốc").await;

        let response = send_with_headers(
            &context,
            Method::PATCH,
            &format!("/shows/{}", show.id),
            "application/x-www-form-urlencoded",
            edit_form("Tên bị đổi").into_bytes(),
            &[("sec-fetch-site", "cross-site")],
        )
        .await;

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            shows::get(&context.state.pool, show.id)
                .await
                .unwrap()
                .unwrap()
                .title,
            "Tên gốc"
        );
    }

    #[tokio::test]
    async fn cover_upload_rejects_a_bad_csrf_token() {
        let context = ctx().await;
        let show = shows::create(
            &context.state.pool,
            shows::NewShow {
                title: "Show".into(),
                ..shows::NewShow::default()
            },
        )
        .await
        .unwrap();
        let boundary = "t2p-boundary";
        let body = multipart_cover_body(boundary, "deadbeef", b"not an image");

        let response = send(
            &context,
            Method::POST,
            &format!("/shows/{}/cover", show.id),
            &format!("multipart/form-data; boundary={boundary}"),
            body,
        )
        .await;

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let show = shows::get(&context.state.pool, show.id)
            .await
            .unwrap()
            .unwrap();
        assert!(!show.cover_custom);
        assert!(show.cover_path.is_none());
    }

    #[tokio::test]
    async fn cover_upload_normalizes_the_image_and_marks_it_custom() {
        let context = ctx().await;
        let show = shows::create(
            &context.state.pool,
            shows::NewShow {
                title: "Show".into(),
                ..shows::NewShow::default()
            },
        )
        .await
        .unwrap();
        let boundary = "t2p-boundary";
        let image = image::RgbImage::from_pixel(1400, 1400, image::Rgb([20, 120, 200]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let body = multipart_cover_body(boundary, TOKEN, &png);

        let response = send(
            &context,
            Method::POST,
            &format!("/shows/{}/cover", show.id),
            &format!("multipart/form-data; boundary={boundary}"),
            body,
        )
        .await;

        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let show = shows::get(&context.state.pool, show.id)
            .await
            .unwrap()
            .unwrap();
        assert!(show.cover_custom);
        assert_eq!(show.cover_version, 2);
        let bytes = std::fs::read(show.cover_path.as_deref().unwrap()).unwrap();
        assert_eq!(&bytes[..2], &[0xff, 0xd8]);
        assert_eq!(
            image::load_from_memory(&bytes).unwrap().dimensions(),
            (3000, 3000)
        );
    }

    #[tokio::test]
    async fn cover_preview_works_for_a_show_with_a_disabled_feed() {
        let context = ctx().await;
        let show = complete_show(&context, "Show").await;
        let path = context
            .state
            .cfg
            .data_dir
            .join("shows")
            .join(show.id.to_string())
            .join("cover.jpg");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"\xff\xd8\xff\xe0cover").unwrap();
        shows::set_cover(
            &context.state.pool,
            show.id,
            &path.display().to_string(),
            false,
            false,
        )
        .await
        .unwrap();

        let response = send(
            &context,
            Method::GET,
            &format!("/shows/{}/cover", show.id),
            "",
            Vec::new(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .unwrap()
                .to_str()
                .unwrap(),
            "no-store"
        );
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(&bytes[..3], &[0xff, 0xd8, 0xff]);

        let detail = send(
            &context,
            Method::GET,
            &format!("/shows/{}?tab=info", show.id),
            "",
            Vec::new(),
        )
        .await;
        let html = String::from_utf8(
            to_bytes(detail.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(html.contains(&format!("src=\"/shows/{}/cover\"", show.id)));
    }

    #[tokio::test]
    async fn publish_ready_publishes_all_ready_episodes_for_the_show() {
        let context = ctx().await;
        let show = complete_show(&context, "Show").await;
        let episode = episodes::create(
            &context.state.pool,
            episodes::NewEpisode {
                show_id: show.id,
                video_id: "publish0001".into(),
                source_url: "https://www.youtube.com/watch?v=publish0001".into(),
                source_title: "Tập".into(),
                source_channel: String::new(),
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
        episodes::fixture_finish(
            &context.state.pool,
            &episode.uuid,
            stage::READY,
            status::READY,
            false,
        )
        .await
        .unwrap();

        let response = post_form(
            &context,
            &format!("/shows/{}/publish-ready", show.id),
            form(&[("_csrf", TOKEN), ("confirm_title", "Show")]),
        )
        .await;

        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            episodes::get(&context.state.pool, &episode.uuid)
                .await
                .unwrap()
                .unwrap()
                .status,
            status::PUBLISHED
        );
    }

    #[tokio::test]
    async fn show_forms_do_not_render_owner_fields() {
        let context = ctx().await;
        let response = send(&context, Method::GET, "/shows", "", Vec::new()).await;
        let html = String::from_utf8(
            to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(!html.contains("name=\"owner_name\""));
        assert!(!html.contains("name=\"owner_email\""));
    }

    #[tokio::test]
    async fn show_cards_use_real_cover_images() {
        let context = ctx().await;
        let show = complete_show(&context, "Show bìa").await;
        let response = send(&context, Method::GET, "/shows", "", Vec::new()).await;
        let html = String::from_utf8(
            to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(html.contains(&format!(
            "<img class=\"show-cover\" src=\"/shows/{}/cover\"",
            show.id
        )));
        assert!(!html.contains("aria-label=\"Bìa Show bìa\""));
    }

    #[tokio::test]
    async fn detail_renders_checklist_and_refuses_missing_shows() {
        let context = ctx().await;
        let show = complete_show(&context, "Show").await;
        let request = Request::builder()
            .uri(format!("/shows/{}?tab=feed", show.id))
            .header(header::COOKIE, format!("t2p_csrf={TOKEN}"));
        let response = crate::web::admin_router(context.state.clone())
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("Email chủ sở hữu"));
        assert!(html.contains("Liên kết RSS"));
        assert!(html.contains("Sao chép liên kết"));
        assert!(html.contains(&format!("hx-post=\"/shows/{}/feed/rotate\"", show.id)));

        let info = crate::web::admin_router(context.state.clone())
            .oneshot(
                Request::builder()
                    .uri(format!("/shows/{}?tab=info", show.id))
                    .header(header::COOKIE, format!("t2p_csrf={TOKEN}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(info.into_body(), 1024 * 1024).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains(&format!("action=\"/shows/{}/edit\"", show.id)));
        assert!(html.contains(&format!("action=\"/shows/{}/delete\"", show.id)));
        assert!(html.contains(&format!("hx-post=\"/shows/{}/delete\"", show.id)));
        assert!(!html.contains("hx-delete"));

        let missing = crate::web::admin_router(context.state.clone())
            .oneshot(
                Request::builder()
                    .uri("/shows/9999")
                    .header(header::COOKIE, format!("t2p_csrf={TOKEN}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn show_list_renders_cover_fallback_metadata_and_actions() {
        let context = ctx().await;
        let show = shows::create(
            &context.state.pool,
            shows::NewShow {
                title: "Lich Su".into(),
                category: "Technology".into(),
                language: "vi".into(),
                ..shows::NewShow::default()
            },
        )
        .await
        .unwrap();

        let response = send(&context, Method::GET, "/shows", "", Vec::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let html = String::from_utf8(
            to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(html.contains("cover-fallback"));
        assert!(html.contains(">L<"));
        assert!(html.contains("Technology"));
        assert!(html.contains("Tiếng Việt"));
        assert!(html.contains(&format!("href=\"/shows/{}\"", show.id)));
        assert!(html.contains("<article class=\"card show-card\">"));
        assert!(!html.contains(&format!("src=\"/shows/{}/cover\"", show.id)));

        shows::set_cover(&context.state.pool, show.id, "/tmp/cover.jpg", false, false)
            .await
            .unwrap();
        let response = send(&context, Method::GET, "/shows", "", Vec::new()).await;
        let html = String::from_utf8(
            to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(html.contains(&format!("src=\"/shows/{}/cover\"", show.id)));
    }

    #[test]
    fn show_card_initial_is_uppercase_first_character() {
        assert_eq!(card_initial("  lich su"), "L");
        assert_eq!(card_initial("한국어"), "한");
        assert_eq!(card_initial("   "), "?");
    }

    async fn show_at(context: &Ctx, title: &str, created_at: i64) -> Show {
        let show = shows::create(
            &context.state.pool,
            shows::NewShow {
                title: title.into(),
                ..shows::NewShow::default()
            },
        )
        .await
        .unwrap();
        sqlx::query("UPDATE shows SET created_at = ?2 WHERE id = ?1")
            .bind(show.id)
            .bind(created_at)
            .execute(&context.state.pool)
            .await
            .unwrap();
        show
    }

    async fn shows_html(context: &Ctx, uri: &str) -> String {
        let response = send(context, Method::GET, uri, "", Vec::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        String::from_utf8(
            to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn show_list_defaults_to_newest_first() {
        let context = ctx().await;
        show_at(&context, "Cũ", 100).await;
        show_at(&context, "Mới", 300).await;
        show_at(&context, "Giữa", 200).await;
        let html = shows_html(&context, "/shows").await;
        let pos = |needle: &str| html.find(needle).unwrap();
        assert!(pos("Mới") < pos("Giữa"));
        assert!(pos("Giữa") < pos("Cũ"));
        assert!(html.contains("value=\"title\""));
        assert!(html.contains("0 tập"));
    }

    #[tokio::test]
    async fn show_list_paginates_twelve_per_page() {
        let context = ctx().await;
        for index in 0..13 {
            show_at(&context, &format!("Show {index:02}"), 1000 + index).await;
        }
        let first = shows_html(&context, "/shows").await;
        assert_eq!(
            first.matches("<article class=\"card show-card\">").count(),
            12
        );
        assert!(first.contains("1–12 / 13 show"));
        assert!(first.contains("page=2"));
        let second = shows_html(&context, "/shows?page=2").await;
        assert_eq!(
            second.matches("<article class=\"card show-card\">").count(),
            1
        );
        assert!(second.contains("13–13 / 13 show"));
    }

    #[tokio::test]
    async fn show_list_clamps_page_past_the_end() {
        let context = ctx().await;
        show_at(&context, "Một", 100).await;
        let html = shows_html(&context, "/shows?page=99").await;
        assert_eq!(
            html.matches("<article class=\"card show-card\">").count(),
            1
        );
        assert!(html.contains("1–1 / 1 show"));
    }

    #[tokio::test]
    async fn show_list_search_and_filter_keep_query() {
        let context = ctx().await;
        let on = show_at(&context, "Lịch Sử Việt Nam", 100).await;
        let off = show_at(&context, "Lịch Sử Thế Giới", 200).await;
        show_at(&context, "Khoa Học Vui", 300).await;
        sqlx::query("UPDATE shows SET feed_enabled = 1 WHERE id = ?1")
            .bind(on.id)
            .execute(&context.state.pool)
            .await
            .unwrap();
        let searched = shows_html(&context, "/shows?q=l%E1%BB%8Bch+s%E1%BB%AD").await;
        assert_eq!(
            searched
                .matches("<article class=\"card show-card\">")
                .count(),
            2
        );
        assert!(!searched.contains("Khoa Học Vui"));
        assert!(searched.contains("filter=feed_on"));
        let filtered = shows_html(&context, "/shows?filter=feed_off").await;
        assert_eq!(
            filtered
                .matches("<article class=\"card show-card\">")
                .count(),
            2
        );
        assert!(filtered.contains(&format!("href=\"/shows/{}\"", off.id)));
        assert!(!filtered.contains(&format!("href=\"/shows/{}\"", on.id)));
    }

    #[tokio::test]
    async fn show_list_keeps_create_form_and_empty_search_state() {
        let context = ctx().await;
        show_at(&context, "Một", 100).await;
        let html = shows_html(&context, "/shows").await;
        assert!(html.contains("<details"));
        assert!(html.contains("action=\"/shows\""));
        assert!(html.contains("name=\"_csrf\""));
        let empty = shows_html(&context, "/shows?q=khong-co-gi").await;
        assert!(empty.contains("Không có show khớp"));
    }

    async fn add_episodes(context: &Ctx, show: &Show, count: usize) {
        for index in 0..count {
            episodes::create(
                &context.state.pool,
                episodes::NewEpisode {
                    show_id: show.id,
                    video_id: format!("video{index:03}"),
                    source_url: format!("https://www.youtube.com/watch?v=video{index:03}"),
                    source_title: format!("Tập {index:02}"),
                    source_channel: String::new(),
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
        }
    }

    #[tokio::test]
    async fn show_detail_paginates_episodes_twenty_five_per_page() {
        let context = ctx().await;
        let show = complete_show(&context, "Nhiều tập").await;
        add_episodes(&context, &show, 30).await;
        let first = shows_html(&context, &format!("/shows/{}?tab=episodes", show.id)).await;
        assert_eq!(first.matches("href=\"/episodes/").count(), 25);
        assert!(first.contains("1–25 / 30 tập"));
        assert!(first.contains("page=2"));
        assert!(!first.contains("Xem trong Thư viện"));
        let second = shows_html(&context, &format!("/shows/{}?tab=episodes&page=2", show.id)).await;
        assert_eq!(second.matches("href=\"/episodes/").count(), 5);
        assert!(second.contains("26–30 / 30 tập"));
    }

    #[tokio::test]
    async fn show_detail_clamps_page_and_ignores_it_on_other_tabs() {
        let context = ctx().await;
        let show = complete_show(&context, "Nhiều tập").await;
        add_episodes(&context, &show, 30).await;
        let last = shows_html(
            &context,
            &format!("/shows/{}?tab=episodes&page=99", show.id),
        )
        .await;
        assert!(last.contains("26–30 / 30 tập"));
        let info = shows_html(&context, &format!("/shows/{}?tab=info&page=2", show.id)).await;
        assert!(info.contains(&format!("action=\"/shows/{}/edit\"", show.id)));
        assert!(!info.contains("href=\"/episodes/"));
    }

    #[tokio::test]
    async fn show_detail_hides_show_column_and_finished_progress() {
        let context = ctx().await;
        let show = complete_show(&context, "Một show").await;
        let published = episodes::create(
            &context.state.pool,
            episodes::NewEpisode {
                show_id: show.id,
                video_id: "pub00001".into(),
                source_url: "https://www.youtube.com/watch?v=pub00001".into(),
                source_title: "Đã xong".into(),
                source_channel: String::new(),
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
        episodes::fixture_finish(
            &context.state.pool,
            &published.uuid,
            crate::models::stage::READY,
            crate::models::status::READY,
            false,
        )
        .await
        .unwrap();
        let running = episodes::create(
            &context.state.pool,
            episodes::NewEpisode {
                show_id: show.id,
                video_id: "run00001".into(),
                source_url: "https://www.youtube.com/watch?v=run00001".into(),
                source_title: "Đang chạy".into(),
                source_channel: String::new(),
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
        sqlx::query("UPDATE episodes SET status = 'running' WHERE uuid = ?1")
            .bind(&running.uuid)
            .execute(&context.state.pool)
            .await
            .unwrap();
        let detail = shows_html(&context, &format!("/shows/{}?tab=episodes", show.id)).await;
        assert!(!detail.contains("<th>Show</th>"));
        assert_eq!(detail.matches("<progress").count(), 1);
        let library = shows_html(&context, "/library").await;
        assert!(library.contains("<th>Show</th>"));
    }
}
