use crate::services::tunnel::runtime::TunnelState;

pub(super) struct Band {
    pub tone: &'static str,
    pub title: String,
    pub detail: Option<String>,
}

pub(super) struct DirectHealth {
    pub enabled: bool,
    pub verified: bool,
    pub pending: bool,
    pub expired: bool,
    pub port_in_use: bool,
    pub cleanup_failed: bool,
    pub port: u16,
}

pub(super) struct Step {
    pub label: &'static str,
    pub done: bool,
    pub current: bool,
}

pub(super) fn status_band(
    tunnel_enabled: bool,
    tunnel: TunnelState,
    direct: &DirectHealth,
) -> Band {
    use TunnelState::*;
    let (tone, title, detail) = if tunnel_enabled {
        match tunnel {
            Online => (
                "ok",
                "Đang chia sẻ qua tunnel",
                Some("Người nghe ở bất kỳ đâu mở được feed của bạn.".to_owned()),
            ),
            Off | Installing | Starting | Verifying => ("neutral", "Đang bật tunnel…", None),
            Reconnecting { .. } => (
                "warn",
                "Tunnel đang kết nối lại",
                Some("Người nghe tạm thời chưa mở được feed.".to_owned()),
            ),
            Unavailable => (
                "warn",
                "Tunnel không chia sẻ được",
                Some("Người nghe chưa mở được feed. Xem chi tiết bên dưới.".to_owned()),
            ),
        }
    } else if !direct.enabled {
        (
            "neutral",
            "Chưa chia sẻ — chỉ máy này xem được podcast",
            None,
        )
    } else if direct.port_in_use {
        (
            "warn",
            "Chia sẻ qua IP nhà đang gặp lỗi",
            Some(format!(
                "Cổng {} đang được dùng bởi chương trình khác.",
                direct.port
            )),
        )
    } else if direct.cleanup_failed {
        (
            "warn",
            "Chia sẻ qua IP nhà đang gặp lỗi",
            Some("Không xác nhận được quy tắc cổng trên router.".to_owned()),
        )
    } else if direct.expired {
        (
            "warn",
            "Chia sẻ qua IP nhà đang gặp lỗi",
            Some("Chứng chỉ HTTPS đã hết hạn.".to_owned()),
        )
    } else if direct.verified {
        (
            "ok",
            "Đang chia sẻ qua IP nhà",
            Some("Người nghe ở bất kỳ đâu mở được feed của bạn.".to_owned()),
        )
    } else if direct.pending {
        ("neutral", "Đang kiểm tra từ Internet", None)
    } else {
        (
            "warn",
            "Chia sẻ qua IP nhà đang gặp lỗi",
            Some("Người ngoài chưa vào được podcast của bạn.".to_owned()),
        )
    };
    Band {
        tone,
        title: title.to_owned(),
        detail,
    }
}

pub(super) fn tunnel_steps(tunnel_enabled: bool, state: TunnelState) -> Vec<Step> {
    if !tunnel_enabled {
        return vec![];
    }
    let progress = match state {
        TunnelState::Installing => 0,
        TunnelState::Starting => 1,
        TunnelState::Verifying => 2,
        TunnelState::Online => 4,
        TunnelState::Off | TunnelState::Reconnecting { .. } | TunnelState::Unavailable => {
            return vec![]
        }
    };
    [
        "Tải công cụ kết nối",
        "Mở kết nối",
        "Kiểm tra feed và MP3 từ Internet",
        if progress == 4 {
            "Đã công khai địa chỉ"
        } else {
            "Công khai địa chỉ"
        },
    ]
    .into_iter()
    .enumerate()
    .map(|(index, label)| Step {
        label,
        done: index < progress,
        current: index == progress,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::tunnel::runtime::TunnelState;

    fn direct() -> DirectHealth {
        DirectHealth {
            enabled: true,
            verified: false,
            pending: false,
            expired: false,
            port_in_use: false,
            cleanup_failed: false,
            port: 8443,
        }
    }

    fn check(band: Band, tone: &str, title: &str, detail: Option<&str>) {
        assert_eq!(
            (band.tone, band.title.as_str(), band.detail.as_deref()),
            (tone, title, detail)
        );
    }

    #[test]
    fn band_follows_tunnel_states() {
        use TunnelState::*;
        for (state, tone, title, detail) in [
            (
                Online,
                "ok",
                "Đang chia sẻ qua tunnel",
                Some("Người nghe ở bất kỳ đâu mở được feed của bạn."),
            ),
            (Off, "neutral", "Đang bật tunnel…", None),
            (Installing, "neutral", "Đang bật tunnel…", None),
            (Starting, "neutral", "Đang bật tunnel…", None),
            (Verifying, "neutral", "Đang bật tunnel…", None),
            (
                Reconnecting { retry_at: 0 },
                "warn",
                "Tunnel đang kết nối lại",
                Some("Người nghe tạm thời chưa mở được feed."),
            ),
            (
                Unavailable,
                "warn",
                "Tunnel không chia sẻ được",
                Some("Người nghe chưa mở được feed. Xem chi tiết bên dưới."),
            ),
        ] {
            check(status_band(true, state, &direct()), tone, title, detail);
        }
    }

    #[test]
    fn band_follows_direct_health() {
        let mut health = direct();
        health.verified = true;
        health.port_in_use = true;
        health.cleanup_failed = true;
        check(
            status_band(false, TunnelState::Off, &health),
            "warn",
            "Chia sẻ qua IP nhà đang gặp lỗi",
            Some("Cổng 8443 đang được dùng bởi chương trình khác."),
        );
        health.port_in_use = false;
        check(
            status_band(false, TunnelState::Off, &health),
            "warn",
            "Chia sẻ qua IP nhà đang gặp lỗi",
            Some("Không xác nhận được quy tắc cổng trên router."),
        );
        health.cleanup_failed = false;
        health.pending = true;
        check(
            status_band(false, TunnelState::Off, &health),
            "ok",
            "Đang chia sẻ qua IP nhà",
            Some("Người nghe ở bất kỳ đâu mở được feed của bạn."),
        );
        health.verified = false;
        check(
            status_band(false, TunnelState::Off, &health),
            "neutral",
            "Đang kiểm tra từ Internet",
            None,
        );
        health.pending = false;
        check(
            status_band(false, TunnelState::Off, &health),
            "warn",
            "Chia sẻ qua IP nhà đang gặp lỗi",
            Some("Người ngoài chưa vào được podcast của bạn."),
        );
    }

    #[test]
    fn verified_direct_sharing_has_ok_tone() {
        let mut health = direct();
        health.verified = true;
        assert_eq!(status_band(false, TunnelState::Off, &health).tone, "ok");
    }

    #[test]
    fn tunnel_wins_when_both_enabled() {
        let mut health = direct();
        health.verified = true;
        assert_eq!(
            status_band(true, TunnelState::Online, &health).title,
            "Đang chia sẻ qua tunnel"
        );
    }

    #[test]
    fn band_when_nothing_enabled() {
        let mut health = direct();
        health.enabled = false;
        check(
            status_band(false, TunnelState::Online, &health),
            "neutral",
            "Chưa chia sẻ — chỉ máy này xem được podcast",
            None,
        );
    }

    #[test]
    fn steps_track_progress() {
        for (state, done, current) in [
            (
                TunnelState::Installing,
                [false, false, false, false],
                [true, false, false, false],
            ),
            (
                TunnelState::Starting,
                [true, false, false, false],
                [false, true, false, false],
            ),
            (
                TunnelState::Verifying,
                [true, true, false, false],
                [false, false, true, false],
            ),
            (
                TunnelState::Online,
                [true, true, true, true],
                [false, false, false, false],
            ),
        ] {
            let steps = tunnel_steps(true, state);
            assert_eq!(
                steps.iter().map(|s| s.label).collect::<Vec<_>>(),
                [
                    "Tải công cụ kết nối",
                    "Mở kết nối",
                    "Kiểm tra feed và MP3 từ Internet",
                    if state == TunnelState::Online {
                        "Đã công khai địa chỉ"
                    } else {
                        "Công khai địa chỉ"
                    }
                ]
            );
            assert_eq!(steps.iter().map(|s| s.done).collect::<Vec<_>>(), done);
            assert_eq!(steps.iter().map(|s| s.current).collect::<Vec<_>>(), current);
        }
        for state in [
            TunnelState::Off,
            TunnelState::Reconnecting { retry_at: 0 },
            TunnelState::Unavailable,
        ] {
            assert!(tunnel_steps(true, state).is_empty());
        }
        assert!(tunnel_steps(false, TunnelState::Online).is_empty());
    }
}
