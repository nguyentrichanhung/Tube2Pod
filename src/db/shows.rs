use crate::db::{now_ts, AppResult};
use crate::error::AppError;
use crate::models::Show;
use crate::services::tokens::new_feed_token;
use sqlx::SqlitePool;

#[derive(Debug, Clone)]
pub struct NewShow {
    pub title: String,
    pub author: String,
    pub description: String,
    pub category: String,
    pub owner_name: String,
    pub owner_email: String,
    pub explicit: bool,
    pub language: String,
    pub website_url: String,
    pub auto_publish: bool,
}

impl Default for NewShow {
    fn default() -> Self {
        Self {
            title: String::new(),
            author: String::new(),
            description: String::new(),
            category: "Technology".into(),
            owner_name: String::new(),
            owner_email: String::new(),
            explicit: false,
            language: "vi".into(),
            website_url: String::new(),
            auto_publish: true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ShowPatch {
    pub title: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub owner_name: Option<String>,
    pub owner_email: Option<String>,
    pub explicit: Option<bool>,
    pub language: Option<String>,
    pub website_url: Option<String>,
    pub auto_publish: Option<bool>,
}

pub async fn create(pool: &SqlitePool, new: NewShow) -> AppResult<Show> {
    let now = now_ts();
    let row = sqlx::query_as::<_, Show>(
        "INSERT INTO shows (
            title, author, description, category, owner_name, owner_email, explicit,
            language, website_url, feed_token, auto_publish, created_at, updated_at
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?12)
         RETURNING *",
    )
    .bind(new.title.trim())
    .bind(new.author.trim())
    .bind(new.description.trim())
    .bind(new.category.trim())
    .bind(new.owner_name.trim())
    .bind(new.owner_email.trim())
    .bind(new.explicit)
    .bind(new.language)
    .bind(new.website_url.trim())
    .bind(new_feed_token())
    .bind(new.auto_publish)
    .bind(now)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn list(pool: &SqlitePool) -> AppResult<Vec<Show>> {
    Ok(
        sqlx::query_as::<_, Show>("SELECT * FROM shows ORDER BY title COLLATE NOCASE")
            .fetch_all(pool)
            .await?,
    )
}

#[derive(Debug, Clone, Default)]
pub struct ShowPageQuery {
    pub search: Option<String>,
    pub feed: Option<bool>,
    pub newest_first: bool,
    pub limit: i64,
    pub offset: i64,
}

pub async fn list_page(pool: &SqlitePool, query: &ShowPageQuery) -> AppResult<Vec<Show>> {
    let order = if query.newest_first {
        "created_at DESC, id DESC"
    } else {
        "title COLLATE NOCASE, id"
    };
    let sql = format!(
        "SELECT * FROM shows
         WHERE (?1 IS NULL OR instr(lower(title), lower(?1)) > 0)
           AND (?2 IS NULL OR feed_enabled = ?2)
         ORDER BY {order} LIMIT ?3 OFFSET ?4"
    );
    Ok(sqlx::query_as::<_, Show>(&sql)
        .bind(query.search.as_deref())
        .bind(query.feed)
        .bind(query.limit)
        .bind(query.offset)
        .fetch_all(pool)
        .await?)
}

pub async fn count_matching(
    pool: &SqlitePool,
    search: Option<&str>,
    feed: Option<bool>,
) -> AppResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*) FROM shows
         WHERE (?1 IS NULL OR instr(lower(title), lower(?1)) > 0)
           AND (?2 IS NULL OR feed_enabled = ?2)",
    )
    .bind(search)
    .bind(feed)
    .fetch_one(pool)
    .await?)
}

pub async fn feed_counts(pool: &SqlitePool) -> AppResult<(i64, i64)> {
    Ok(sqlx::query_as(
        "SELECT COALESCE(SUM(feed_enabled), 0), COALESCE(SUM(1 - feed_enabled), 0) FROM shows",
    )
    .fetch_one(pool)
    .await?)
}

pub async fn get(pool: &SqlitePool, id: i64) -> AppResult<Option<Show>> {
    Ok(
        sqlx::query_as::<_, Show>("SELECT * FROM shows WHERE id = ?1")
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}

pub async fn get_by_feed_token(pool: &SqlitePool, token: &str) -> AppResult<Option<Show>> {
    Ok(
        sqlx::query_as::<_, Show>("SELECT * FROM shows WHERE feed_token = ?1")
            .bind(token)
            .fetch_optional(pool)
            .await?,
    )
}

pub async fn update(pool: &SqlitePool, id: i64, patch: ShowPatch) -> AppResult<Show> {
    let row = sqlx::query_as::<_, Show>(
        "UPDATE shows SET
            title = COALESCE(?1, title),
            author = COALESCE(?2, author),
            description = COALESCE(?3, description),
            category = COALESCE(?4, category),
            owner_name = COALESCE(?5, owner_name),
            owner_email = COALESCE(?6, owner_email),
            explicit = COALESCE(?7, explicit),
            language = COALESCE(?8, language),
            website_url = COALESCE(?9, website_url),
            auto_publish = COALESCE(?10, auto_publish),
            updated_at = ?11
         WHERE id = ?12
         RETURNING *",
    )
    .bind(patch.title.map(|v| v.trim().to_string()))
    .bind(patch.author.map(|v| v.trim().to_string()))
    .bind(patch.description.map(|v| v.trim().to_string()))
    .bind(patch.category.map(|v| v.trim().to_string()))
    .bind(patch.owner_name.map(|v| v.trim().to_string()))
    .bind(patch.owner_email.map(|v| v.trim().to_string()))
    .bind(patch.explicit)
    .bind(patch.language)
    .bind(patch.website_url.map(|v| v.trim().to_string()))
    .bind(patch.auto_publish)
    .bind(now_ts())
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn sync_owner_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    owner_name: &str,
    owner_email: &str,
) -> AppResult<()> {
    sqlx::query("UPDATE shows SET owner_name = ?1, owner_email = ?2, updated_at = ?3")
        .bind(owner_name.trim())
        .bind(owner_email.trim())
        .bind(now_ts())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn set_cover(
    pool: &SqlitePool,
    id: i64,
    path: &str,
    custom: bool,
    bump_version: bool,
) -> AppResult<Show> {
    let row = sqlx::query_as::<_, Show>(
        "UPDATE shows SET cover_path = ?1, cover_custom = ?2,
            cover_version = cover_version + ?3, updated_at = ?4
         WHERE id = ?5 RETURNING *",
    )
    .bind(path)
    .bind(custom)
    .bind(if bump_version { 1 } else { 0 })
    .bind(now_ts())
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn set_feed_enabled(pool: &SqlitePool, id: i64, enabled: bool) -> AppResult<Show> {
    if enabled {
        let show = get(pool, id).await?.ok_or(AppError::NotFound)?;
        if !show.feed_complete() {
            return Err(AppError::BadRequest(
                "show is incomplete; cannot enable feed".into(),
            ));
        }
    }
    let row = sqlx::query_as::<_, Show>(
        "UPDATE shows SET feed_enabled = ?1, updated_at = ?2 WHERE id = ?3 RETURNING *",
    )
    .bind(enabled)
    .bind(now_ts())
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn rotate_feed_token(pool: &SqlitePool, id: i64) -> AppResult<String> {
    let token = new_feed_token();
    sqlx::query("UPDATE shows SET feed_token = ?1, updated_at = ?2 WHERE id = ?3")
        .bind(&token)
        .bind(now_ts())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(token)
}

pub async fn delete(pool: &SqlitePool, id: i64) -> AppResult<()> {
    sqlx::query("DELETE FROM shows WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_show() -> NewShow {
        NewShow {
            title: "Công nghệ mỗi ngày".into(),
            language: "vi".into(),
            ..NewShow::default()
        }
    }

    fn complete_show() -> NewShow {
        NewShow {
            title: "Công nghệ mỗi ngày".into(),
            author: "Tube2Pod".into(),
            description: "Bản tin công nghệ hằng ngày.".into(),
            category: "Technology".into(),
            owner_name: "Người dẫn".into(),
            owner_email: "owner@example.com".into(),
            language: "vi".into(),
            ..NewShow::default()
        }
    }

    #[tokio::test]
    async fn creates_lists_and_updates_shows() {
        let pool = crate::db::test_pool().await;
        let show = create(&pool, new_show()).await.unwrap();
        assert!(!show.feed_token.is_empty());
        assert!(!show.feed_enabled);

        let listed = list(&pool).await.unwrap();
        assert_eq!(listed.len(), 1);

        let updated = update(
            &pool,
            show.id,
            ShowPatch {
                title: Some("Tên mới".into()),
                ..ShowPatch::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(updated.title, "Tên mới");
    }

    #[tokio::test]
    async fn rotates_feed_tokens_and_looks_up_by_token() {
        let pool = crate::db::test_pool().await;
        let show = create(&pool, new_show()).await.unwrap();
        let old = show.feed_token.clone();
        let new_token = rotate_feed_token(&pool, show.id).await.unwrap();
        assert_ne!(old, new_token);
        assert!(get_by_feed_token(&pool, &old).await.unwrap().is_none());
        assert_eq!(
            get_by_feed_token(&pool, &new_token)
                .await
                .unwrap()
                .unwrap()
                .id,
            show.id
        );
    }

    #[tokio::test]
    async fn enabling_feed_requires_complete_show() {
        let pool = crate::db::test_pool().await;

        let incomplete = create(&pool, new_show()).await.unwrap();
        let err = set_feed_enabled(&pool, incomplete.id, true)
            .await
            .unwrap_err();
        assert!(matches!(err, crate::error::AppError::BadRequest(_)));
        assert!(
            !get(&pool, incomplete.id)
                .await
                .unwrap()
                .unwrap()
                .feed_enabled
        );

        let complete = create(&pool, complete_show()).await.unwrap();
        let complete = set_cover(&pool, complete.id, "covers/1.jpg", true, true)
            .await
            .unwrap();
        assert!(complete.feed_complete());

        let enabled = set_feed_enabled(&pool, complete.id, true).await.unwrap();
        assert!(enabled.feed_enabled);

        let disabled = set_feed_enabled(&pool, complete.id, false).await.unwrap();
        assert!(!disabled.feed_enabled);
    }

    async fn seed_show(pool: &SqlitePool, title: &str, created_at: i64, feed: bool) -> Show {
        let show = create(
            pool,
            NewShow {
                title: title.into(),
                ..NewShow::default()
            },
        )
        .await
        .unwrap();
        sqlx::query("UPDATE shows SET created_at = ?2, feed_enabled = ?3 WHERE id = ?1")
            .bind(show.id)
            .bind(created_at)
            .bind(feed as i64)
            .execute(pool)
            .await
            .unwrap();
        show
    }

    #[tokio::test]
    async fn list_page_newest_first_and_title_order() {
        let pool = crate::db::test_pool().await;
        seed_show(&pool, "B show", 100, false).await;
        seed_show(&pool, "A show", 300, true).await;
        seed_show(&pool, "C show", 200, false).await;
        let newest = list_page(
            &pool,
            &ShowPageQuery {
                search: None,
                feed: None,
                newest_first: true,
                limit: 12,
                offset: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            newest.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(),
            ["A show", "C show", "B show"]
        );
        let titled = list_page(
            &pool,
            &ShowPageQuery {
                search: None,
                feed: None,
                newest_first: false,
                limit: 12,
                offset: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            titled.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(),
            ["A show", "B show", "C show"]
        );
    }

    #[tokio::test]
    async fn list_page_filters_search_feed_and_window() {
        let pool = crate::db::test_pool().await;
        seed_show(&pool, "Lịch Sử Việt Nam", 100, true).await;
        seed_show(&pool, "Lịch Sử Thế Giới", 200, false).await;
        seed_show(&pool, "Khoa Học Vui", 300, false).await;
        let found = list_page(
            &pool,
            &ShowPageQuery {
                search: Some("lịch sử".into()),
                feed: None,
                newest_first: true,
                limit: 12,
                offset: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(found.len(), 2);
        let off = list_page(
            &pool,
            &ShowPageQuery {
                search: None,
                feed: Some(false),
                newest_first: true,
                limit: 12,
                offset: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(off.len(), 2);
        assert!(off.iter().all(|s| !s.feed_enabled));
        let second = list_page(
            &pool,
            &ShowPageQuery {
                search: None,
                feed: None,
                newest_first: true,
                limit: 2,
                offset: 2,
            },
        )
        .await
        .unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(count_matching(&pool, None, None).await.unwrap(), 3);
        assert_eq!(
            count_matching(&pool, Some("lịch sử"), None).await.unwrap(),
            2
        );
        let (on, off_count) = feed_counts(&pool).await.unwrap();
        assert_eq!((on, off_count), (1, 2));
    }

    #[tokio::test]
    async fn feed_counts_on_empty_database() {
        let pool = crate::db::test_pool().await;
        assert_eq!(feed_counts(&pool).await.unwrap(), (0, 0));
    }
}
