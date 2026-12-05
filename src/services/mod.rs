pub mod cover;
pub mod feed;
pub mod ffmpeg;
#[allow(dead_code, reason = "wired in Task 5")]
pub mod notify;
pub mod observability;
#[allow(
    dead_code,
    reason = "The sharing runtime starts using this module in Task 3"
)]
pub mod sharing;
pub mod shows;
pub mod tokens;
pub mod ytdlp;

/// Subprocess budget for a source: at least 15 minutes, otherwise duration / divisor.
pub fn source_timeout(duration_s: Option<i64>, divisor: u64) -> std::time::Duration {
    let scaled = duration_s.map_or(0, |d| d.max(0) as u64 / divisor.max(1));
    std::time::Duration::from_secs(scaled.max(900))
}

#[cfg(test)]
mod tests {
    use super::source_timeout;
    use std::time::Duration;

    #[test]
    fn source_timeout_scales_with_duration() {
        assert_eq!(source_timeout(None, 4), Duration::from_secs(900));
        assert_eq!(source_timeout(Some(600), 4), Duration::from_secs(900));
        assert_eq!(source_timeout(Some(-5), 2), Duration::from_secs(900));
        assert_eq!(source_timeout(Some(0), 2), Duration::from_secs(900));
        assert_eq!(source_timeout(Some(41_099), 4), Duration::from_secs(10_274));
        assert_eq!(source_timeout(Some(41_099), 2), Duration::from_secs(20_549));
    }
}

#[allow(dead_code, reason = "wired in Task 5")]
pub mod tunnel;
