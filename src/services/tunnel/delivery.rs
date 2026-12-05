use crate::{
    db::{
        publish_events::{record, set_delivery, EventKind},
        settings,
    },
    error::AppResult,
    services::notify::{Delivery, Payload},
};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tokio::time::{self, Duration, Instant};

const SCHEDULE_KEY: &str = "tunnel_delivery_schedule";
const REFRESH_MS: i64 = 6 * 3600 * 1000;
const RETRY_MS: [i64; 4] = [60_000, 300_000, 900_000, 3_600_000];

// Persist wall deadlines for restarts; wait on a monotonic clock while running.
struct Clock {
    wall: i64,
    started: Instant,
}

impl Clock {
    fn now(&self) -> i64 {
        self.wall + self.started.elapsed().as_millis() as i64
    }
}

#[derive(sqlx::FromRow)]
struct DeliveryEvent {
    id: i64,
    created_at: i64,
    delivery: String,
}

#[derive(Deserialize, Serialize)]
struct Timing {
    event: Option<i64>,
    refresh_at: i64,
    retry_at: Option<i64>,
    failures: usize,
}

pub(super) struct DeliverySchedule {
    pub payload: Payload,
    clock: Clock,
    timing: Timing,
    unrecorded: Option<(Delivery, Timing)>,
    record_retry: Option<Instant>,
}

impl DeliverySchedule {
    pub async fn load(pool: &SqlitePool, origin: String, rev: u64) -> AppResult<Self> {
        let event = sqlx::query_as::<_, DeliveryEvent>("SELECT id, created_at, delivery FROM publish_events WHERE kind = 'PUBLIC_URL_CHANGED' AND origin = ? AND rev = ? ORDER BY id DESC LIMIT 1")
            .bind(&origin).bind(rev as i64).fetch_optional(pool).await?;
        let clock = Clock {
            wall: chrono::Utc::now().timestamp_millis(),
            started: Instant::now(),
        };
        let id = event.as_ref().map(|e| e.id);
        let issued_at = event.as_ref().map_or(clock.wall / 1000, |e| e.created_at);
        let saved = settings::get(pool, SCHEDULE_KEY)
            .await?
            .map(|json| serde_json::from_str::<Timing>(&json))
            .transpose()?;
        let timing = saved
            .filter(|timing| id.is_some() && timing.event == id)
            .unwrap_or_else(|| {
                // Legacy events have no trustworthy consecutive failure count.
                let (retry_at, failures) = match event.as_ref().map(|e| e.delivery.as_str()) {
                    Some("pending") => (Some(clock.wall), 0),
                    Some("failed") => (Some(clock.wall + RETRY_MS[0]), 1),
                    _ => (None, 0),
                };
                Timing {
                    event: id,
                    refresh_at: issued_at * 1000 + REFRESH_MS,
                    retry_at,
                    failures,
                }
            });
        Ok(Self {
            payload: Payload {
                v: 1,
                rev,
                origin,
                issued_at,
            },
            clock,
            timing,
            unrecorded: None,
            record_retry: None,
        })
    }

    pub async fn ready(&self) {
        if let Some(at) = self.record_retry {
            time::sleep_until(at).await;
        } else {
            let next = self
                .timing
                .retry_at
                .unwrap_or(self.timing.refresh_at)
                .min(self.timing.refresh_at);
            let remaining = next.saturating_sub(self.clock.now()).max(0) as u64;
            if remaining > 0 {
                time::sleep(Duration::from_millis(remaining)).await;
            }
        }
    }

    pub fn awaiting_record(&self) -> bool {
        self.unrecorded.is_some()
    }

    pub fn received(&mut self, result: Delivery) {
        let now = self.clock.now();
        let refresh = self.timing.refresh_at <= now;
        let mut failures = if refresh { 0 } else { self.timing.failures };
        let retry_at = if matches!(result, Delivery::Failed(_)) {
            let retry = RETRY_MS.get(failures).map(|delay| now + delay);
            failures += 1;
            retry
        } else {
            failures = 0;
            None
        };
        self.unrecorded = Some((
            result,
            Timing {
                event: self.timing.event,
                refresh_at: if refresh {
                    now + REFRESH_MS
                } else {
                    self.timing.refresh_at
                },
                retry_at,
                failures,
            },
        ));
    }

    pub async fn acknowledge(&mut self, pool: &SqlitePool) {
        let (result, timing) = self.unrecorded.as_ref().expect("completed notification");
        match self.persist(pool, result, timing).await {
            Ok(()) => {
                self.timing = self.unrecorded.take().unwrap().1;
                self.record_retry = None;
            }
            Err(error) => {
                tracing::warn!(%error, "could not record tunnel notification delivery");
                self.record_retry = Some(Instant::now() + Duration::from_secs(1));
            }
        }
    }

    async fn persist(
        &self,
        pool: &SqlitePool,
        result: &Delivery,
        timing: &Timing,
    ) -> AppResult<()> {
        let (delivery, error) = match result {
            Delivery::Delivered => ("delivered", None),
            Delivery::NoDevices => ("none", None),
            Delivery::Failed(error) => ("failed", Some(error.as_str())),
        };
        let mut tx = pool.begin().await?;
        if let Some(id) = timing.event {
            set_delivery(&mut *tx, id, delivery, error).await?;
            let json = serde_json::to_string(timing)?;
            settings::set_many_in_tx(&mut tx, &[(SCHEDULE_KEY, &json)]).await?;
        }
        if error.is_some() {
            record(
                &mut *tx,
                EventKind::NotificationDeliveryFailed,
                Some(&self.payload.origin),
                Some(self.payload.rev),
                "none",
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
