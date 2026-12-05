use crate::{db::episodes, error::AppResult, models::Show};
use reqwest::{header, Client, StatusCode};
use sqlx::SqlitePool;
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone)]
pub struct Probe {
    pub feed_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    #[error("verification timed out")]
    Timeout,
    #[error("health check failed")]
    Health,
    #[error("feed check failed")]
    Feed,
    #[error("audio head check failed")]
    Head,
    #[error("audio range check failed")]
    Range,
}

pub async fn probe(pool: &SqlitePool) -> AppResult<Option<Probe>> {
    let shows: Vec<Show> = sqlx::query_as("SELECT * FROM shows WHERE feed_enabled = 1 ORDER BY id")
        .fetch_all(pool)
        .await?;
    for show in shows.into_iter().filter(Show::feed_complete) {
        for episode in episodes::list_feed(pool, show.id).await? {
            if let Some(path) = episode.audio_path {
                if tokio::fs::try_exists(path).await.unwrap_or(false) {
                    return Ok(Some(Probe {
                        feed_path: format!("/feed/{}.xml", show.feed_token),
                    }));
                }
            }
        }
    }
    Ok(None)
}

pub async fn verify(
    client: &Client,
    origin: &Url,
    probe: Option<Probe>,
    deadline: Duration,
) -> Result<(), VerifyError> {
    let end = tokio::time::Instant::now() + deadline;
    loop {
        let result = match tokio::time::timeout_at(end, check(client, origin, probe.as_ref())).await
        {
            Ok(result) => result,
            Err(_) => return Err(VerifyError::Timeout),
        };
        match result {
            Ok(()) => return Ok(()),
            Err(error) => {
                let now = tokio::time::Instant::now();
                if now >= end {
                    return Err(error);
                }
                tokio::time::sleep_until((now + Duration::from_secs(3)).min(end)).await;
                if tokio::time::Instant::now() >= end {
                    return Err(error);
                }
            }
        }
    }
}
async fn check(client: &Client, origin: &Url, probe: Option<&Probe>) -> Result<(), VerifyError> {
    let url = origin.join("/healthz").map_err(|_| VerifyError::Health)?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|_| VerifyError::Timeout)?;
    if response.status() != StatusCode::OK {
        return Err(VerifyError::Health);
    }
    let Some(probe) = probe else {
        return Ok(());
    };
    let url = origin
        .join(&probe.feed_path)
        .map_err(|_| VerifyError::Feed)?;
    let feed = client
        .get(url)
        .send()
        .await
        .map_err(|_| VerifyError::Timeout)?;
    if feed.status() != StatusCode::OK {
        return Err(VerifyError::Feed);
    }
    let xml = feed.text().await.map_err(|_| VerifyError::Feed)?;
    let mut reader = quick_xml::Reader::from_str(&xml);
    let enclosure = loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Empty(e) | quick_xml::events::Event::Start(e))
                if e.name().as_ref() == b"enclosure" =>
            {
                let mut found = None;
                for attr in e.attributes() {
                    let attr = attr.map_err(|_| VerifyError::Feed)?;
                    if attr.key.as_ref() == b"url" {
                        found = Some(
                            attr.unescape_value()
                                .map_err(|_| VerifyError::Feed)?
                                .into_owned(),
                        );
                        break;
                    }
                }
                break found.ok_or(VerifyError::Feed)?;
            }
            Ok(quick_xml::events::Event::Eof) | Err(_) => return Err(VerifyError::Feed),
            _ => {}
        }
    };
    // Verify the advertised URL, but never follow an enclosure off the candidate origin.
    let audio = Url::parse(&enclosure).map_err(|_| VerifyError::Feed)?;
    if audio.origin() != origin.origin()
        || !audio.username().is_empty()
        || audio.password().is_some()
    {
        return Err(VerifyError::Feed);
    }
    let head = client
        .head(audio.clone())
        .send()
        .await
        .map_err(|_| VerifyError::Timeout)?;
    if head.status() != StatusCode::OK
        || head
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .is_none()
    {
        return Err(VerifyError::Head);
    }
    let range = client
        .get(audio)
        .header(header::RANGE, "bytes=0-1")
        .send()
        .await
        .map_err(|_| VerifyError::Timeout)?;
    let valid_range = range
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes 0-1/"))
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|n| n >= 2);
    if range.status() != StatusCode::PARTIAL_CONTENT || !valid_range {
        return Err(VerifyError::Range);
    }
    Ok(())
}
