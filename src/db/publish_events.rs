use crate::{
    db::now_ts,
    error::{AppError, AppResult},
};
use sqlx::SqlitePool;

#[derive(Debug, Clone, Copy)]
pub enum EventKind {
    TunnelStarted,
    TunnelDisconnected,
    TunnelReconnecting,
    TunnelRecovered,
    PublicUrlChanged,
    RssUrlChanged,
    PublishingUnavailable,
    NotificationDeliveryFailed,
}
impl EventKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::TunnelStarted => "TUNNEL_STARTED",
            Self::TunnelDisconnected => "TUNNEL_DISCONNECTED",
            Self::TunnelReconnecting => "TUNNEL_RECONNECTING",
            Self::TunnelRecovered => "TUNNEL_RECOVERED",
            Self::PublicUrlChanged => "PUBLIC_URL_CHANGED",
            Self::RssUrlChanged => "RSS_URL_CHANGED",
            Self::PublishingUnavailable => "PUBLISHING_UNAVAILABLE",
            Self::NotificationDeliveryFailed => "NOTIFICATION_DELIVERY_FAILED",
        }
    }
}
#[allow(
    dead_code,
    reason = "event history is consumed by the forthcoming sharing UI"
)]
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Event {
    pub id: i64,
    pub kind: String,
    pub origin: Option<String>,
    pub rev: Option<i64>,
    pub created_at: i64,
    pub delivery: String,
    pub attempts: i64,
    pub last_error: Option<String>,
}
pub async fn record<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    kind: EventKind,
    origin: Option<&str>,
    rev: Option<u64>,
    delivery: &str,
) -> AppResult<i64> {
    let rev = rev
        .map(i64::try_from)
        .transpose()
        .map_err(|e| AppError::Internal(e.into()))?;
    Ok(sqlx::query("INSERT INTO publish_events (kind, origin, rev, created_at, delivery) VALUES (?, ?, ?, ?, ?)")
        .bind(kind.as_str()).bind(origin).bind(rev).bind(now_ts()).bind(delivery).execute(executor).await?.last_insert_rowid())
}
pub async fn set_delivery<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    id: i64,
    delivery: &str,
    error: Option<&str>,
) -> AppResult<()> {
    sqlx::query("UPDATE publish_events SET delivery = ?, attempts = attempts + 1, last_error = ? WHERE id = ?")
        .bind(delivery).bind(error).bind(id).execute(executor).await?;
    Ok(())
}
#[allow(
    dead_code,
    reason = "event history is consumed by the forthcoming sharing UI"
)]
pub async fn recent(pool: &SqlitePool, limit: i64) -> AppResult<Vec<Event>> {
    Ok(
        sqlx::query_as("SELECT * FROM publish_events ORDER BY id DESC LIMIT ?")
            .bind(limit)
            .fetch_all(pool)
            .await?,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn events_record_and_update_delivery() {
        let pool = crate::db::test_pool().await;
        let id = record(
            &pool,
            EventKind::TunnelStarted,
            Some("https://local.test"),
            Some(1),
            "pending",
        )
        .await
        .unwrap();
        set_delivery(&pool, id, "failed", Some("offline"))
            .await
            .unwrap();
        let events = recent(&pool, 10).await.unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "TUNNEL_STARTED");
        assert_eq!(events[0].delivery, "failed");
        assert_eq!(events[0].attempts, 1);
        assert_eq!(events[0].last_error.as_deref(), Some("offline"));
    }
}
