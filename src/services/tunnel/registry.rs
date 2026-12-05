use crate::{
    db::{
        now_ts,
        publish_events::{record, EventKind},
        settings,
    },
    error::{AppError, AppResult},
    services::sharing::runtime::AddressChange,
};
use sqlx::SqlitePool;
use url::Url;

#[derive(Debug, PartialEq)]
pub enum Commit {
    Unchanged,
    Changed {
        rev: u64,
        change: Option<AddressChange>,
    },
}

pub async fn commit_origin(pool: &SqlitePool, origin: &Url) -> AppResult<Commit> {
    let origin = origin.origin().ascii_serialization();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM settings WHERE key IN ('tunnel_origin', 'tunnel_rev', 'tunnel_previous_origins')")
        .fetch_all(&mut *tx).await?;
    let get = |key: &str| rows.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let old = get("tunnel_origin").filter(|s| !s.is_empty());
    if old == Some(origin.as_str()) {
        tx.commit().await?;
        return Ok(Commit::Unchanged);
    }
    let rev: u64 = get("tunnel_rev")
        .unwrap_or("0")
        .parse()
        .map_err(|e| AppError::Internal(anyhow::anyhow!("invalid tunnel revision: {e}")))?;
    let rev = rev
        .checked_add(1)
        .filter(|r| *r <= i64::MAX as u64)
        .ok_or_else(|| AppError::Internal(anyhow::anyhow!("tunnel revision overflow")))?;
    let mut previous: Vec<String> =
        serde_json::from_str(get("tunnel_previous_origins").unwrap_or("[]"))?;
    previous.retain(|item| item != &origin && Some(item.as_str()) != old);
    if let Some(old) = old {
        previous.insert(0, old.to_owned());
    }
    let mut seen = std::collections::HashSet::new();
    previous.retain(|item| seen.insert(item.clone()));
    previous.truncate(10);
    let change = old.map(|from| AddressChange {
        from: from.to_owned(),
        to: Some(origin.clone()),
        at: now_ts(),
    });
    let rev_string = rev.to_string();
    let previous_json = serde_json::to_string(&previous)?;
    settings::set_many_in_tx(
        &mut tx,
        &[
            ("tunnel_origin", &origin),
            ("tunnel_rev", &rev_string),
            ("tunnel_previous_origins", &previous_json),
        ],
    )
    .await?;
    if let Some(change) = &change {
        let json = serde_json::to_string(change)?;
        settings::set_many_in_tx(&mut tx, &[("tunnel_change", &json)]).await?;
    } else {
        sqlx::query("DELETE FROM settings WHERE key = 'tunnel_change'")
            .execute(&mut *tx)
            .await?;
    }
    // The pending event is also the durable handoff to the notification worker.
    record(
        &mut *tx,
        EventKind::PublicUrlChanged,
        Some(&origin),
        Some(rev),
        "pending",
    )
    .await?;
    record(
        &mut *tx,
        EventKind::RssUrlChanged,
        Some(&origin),
        Some(rev),
        "none",
    )
    .await?;
    tx.commit().await?;
    Ok(Commit::Changed { rev, change })
}
