use anyhow::{bail, Context};
use std::{net::SocketAddr, path::PathBuf};
use url::Url;

#[derive(Clone, Debug)]
pub struct Config {
    pub bind_admin: String,
    pub bind_public: String,
    pub bind_sharing: SocketAddr,
    pub bind_lan: SocketAddr,
    pub acme_directory: Url,
    pub public_ip_url: Url,
    pub bind_owner: String,
    pub public_base_url: Option<Url>,
    pub data_dir: PathBuf,
    pub desktop_session: Option<PathBuf>,
    pub ytdlp_path: String,
    pub ffmpeg_path: String,
    pub ffprobe_path: String,
    #[allow(dead_code, reason = "wired in Task 5")]
    pub cloudflared_path: PathBuf,
    #[allow(dead_code, reason = "wired in Task 5")]
    pub ntfy_url: Url,
    #[allow(dead_code, reason = "wired in Task 5")]
    pub tunnel_health_fail: std::time::Duration,
}

impl Config {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let value = |key: &str, default: Option<&str>| -> Option<String> {
            get(key)
                .filter(|v| !v.trim().is_empty())
                .or_else(|| default.map(str::to_string))
        };

        let public_base_url = value("PUBLIC_BASE_URL", None)
            .map(|value| {
                let parsed = Url::parse(&value)
                    .with_context(|| format!("invalid PUBLIC_BASE_URL: {value}"))?;
                if parsed.scheme() != "https" {
                    bail!("PUBLIC_BASE_URL must use https");
                }
                if parsed.path() != "/" || parsed.query().is_some() || parsed.fragment().is_some() {
                    bail!("PUBLIC_BASE_URL must not contain a path, query or fragment");
                }
                Ok(parsed)
            })
            .transpose()?;

        let bind_admin = value("BIND_ADMIN", Some("127.0.0.1:8400")).unwrap();
        let bind_public = value("BIND_PUBLIC", Some("127.0.0.1:8401")).unwrap();
        let bind_owner = value("BIND_OWNER", Some("127.0.0.1:8402")).unwrap();
        let bind_lan: SocketAddr = value("BIND_LAN", Some("0.0.0.0:8403"))
            .unwrap()
            .parse()
            .context("invalid BIND_LAN")?;
        let bind_sharing: SocketAddr = value("BIND_SHARING", Some("0.0.0.0:8443"))
            .unwrap()
            .parse()
            .context("invalid BIND_SHARING")?;
        let port = bind_sharing.port();
        anyhow::ensure!(bind_sharing.is_ipv4(), "BIND_SHARING needs an IPv4 address");
        anyhow::ensure!(port != 0, "BIND_SHARING needs a fixed port");
        anyhow::ensure!(
            !(8400..=8403).contains(&port),
            "BIND_SHARING uses a reserved port"
        );
        for (key, addr) in [
            ("BIND_ADMIN", bind_admin.parse().ok()),
            ("BIND_PUBLIC", bind_public.parse().ok()),
            ("BIND_OWNER", bind_owner.parse().ok()),
            ("BIND_LAN", Some(bind_lan)),
        ] {
            anyhow::ensure!(
                !addr.is_some_and(|addr: SocketAddr| addr.port() == port),
                "BIND_SHARING uses the same port as {key}"
            );
        }
        let data_dir = PathBuf::from(value("DATA_DIR", Some("./data")).unwrap());
        let minutes: u64 = value("TUNNEL_HEALTH_FAIL_MINUTES", Some("5"))
            .unwrap()
            .parse()
            .context("invalid TUNNEL_HEALTH_FAIL_MINUTES")?;
        let seconds = minutes
            .checked_mul(60)
            .context("TUNNEL_HEALTH_FAIL_MINUTES is too large")?;
        Ok(Self {
            bind_admin,
            bind_public,
            bind_owner,
            bind_lan,
            bind_sharing,
            acme_directory: Url::parse(
                &value(
                    "ACME_DIRECTORY",
                    Some("https://acme-v02.api.letsencrypt.org/directory"),
                )
                .unwrap(),
            )
            .context("invalid ACME_DIRECTORY")?,
            public_ip_url: {
                let url =
                    Url::parse(&value("PUBLIC_IP_URL", Some("https://api.ipify.org")).unwrap())
                        .context("invalid PUBLIC_IP_URL")?;
                anyhow::ensure!(
                    matches!(url.scheme(), "http" | "https"),
                    "PUBLIC_IP_URL must use http or https"
                );
                url
            },
            public_base_url,
            cloudflared_path: value("CLOUDFLARED_PATH", None)
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    data_dir
                        .join("tools")
                        .join(format!("cloudflared{}", std::env::consts::EXE_SUFFIX))
                }),
            ntfy_url: Url::parse(&value("NTFY_URL", Some("https://ntfy.sh")).unwrap())
                .context("invalid NTFY_URL")?,
            tunnel_health_fail: std::time::Duration::from_secs(seconds),
            data_dir,
            desktop_session: value("TUBE2POD_DESKTOP_SESSION", None).map(PathBuf::from),
            ytdlp_path: value("YTDLP_PATH", Some("yt-dlp")).unwrap(),
            ffmpeg_path: value("FFMPEG_PATH", Some("ffmpeg")).unwrap(),
            ffprobe_path: value("FFPROBE_PATH", Some("ffprobe")).unwrap(),
        })
    }

    pub fn database_path(&self) -> PathBuf {
        self.data_dir.join("tube2pod.db")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_tunnel_defaults() {
        let cfg = Config::from_lookup(env(&[("DATA_DIR", "/tmp/t2p")])).unwrap();
        assert_eq!(
            cfg.cloudflared_path,
            cfg.data_dir
                .join("tools")
                .join(format!("cloudflared{}", std::env::consts::EXE_SUFFIX))
        );
        assert_eq!(cfg.ntfy_url.as_str(), "https://ntfy.sh/");
        assert_eq!(cfg.tunnel_health_fail, std::time::Duration::from_secs(300));
        let cfg = Config::from_lookup(env(&[
            ("CLOUDFLARED_PATH", "/custom/cloudflared"),
            ("NTFY_URL", "http://localhost:1234"),
            ("TUNNEL_HEALTH_FAIL_MINUTES", "7"),
        ]))
        .unwrap();
        assert_eq!(cfg.cloudflared_path, PathBuf::from("/custom/cloudflared"));
        assert_eq!(cfg.ntfy_url.as_str(), "http://localhost:1234/");
        assert_eq!(cfg.tunnel_health_fail, std::time::Duration::from_secs(420));
        assert!(Config::from_lookup(env(&[("TUNNEL_HEALTH_FAIL_MINUTES", "invalid")])).is_err());
    }

    #[test]
    fn public_ip_url_defaults_and_validates_scheme() {
        assert_eq!(
            Config::from_lookup(env(&[]))
                .unwrap()
                .public_ip_url
                .as_str(),
            "https://api.ipify.org/"
        );
        assert!(Config::from_lookup(env(&[("PUBLIC_IP_URL", "ftp://x")])).is_err());
        assert_eq!(
            Config::from_lookup(env(&[("PUBLIC_IP_URL", "http://localhost:1234")]))
                .unwrap()
                .public_ip_url
                .as_str(),
            "http://localhost:1234/"
        );
    }

    #[test]
    fn sharing_bind_rejects_reserved_ports() {
        for port in 8400..=8403 {
            let addr = format!("0.0.0.0:{port}");
            assert!(Config::from_lookup(env(&[("BIND_SHARING", &addr)])).is_err());
        }
    }

    #[test]
    fn c1_sharing_bind_rejects_custom_service_ports_and_ipv6() {
        for (key, bind) in [
            ("BIND_ADMIN", "127.0.0.1:9443"),
            ("BIND_PUBLIC", "127.0.0.1:9443"),
            ("BIND_OWNER", "[::1]:9443"),
            ("BIND_LAN", "0.0.0.0:9443"),
        ] {
            assert!(
                Config::from_lookup(env(&[("BIND_SHARING", "0.0.0.0:9443"), (key, bind)])).is_err(),
                "{key}"
            );
        }
        assert!(Config::from_lookup(env(&[("BIND_SHARING", "[::]:9443")])).is_err());
    }

    #[test]
    fn sharing_bind_needs_a_fixed_port() {
        let error = Config::from_lookup(env(&[
            ("BIND_SHARING", "192.168.1.20:0"),
            ("DATA_DIR", "/tmp/tube2pod-test"),
        ]))
        .unwrap_err();
        assert!(format!("{error:#}").contains("fixed port"));
        let cfg = Config::from_lookup(env(&[
            ("BIND_SHARING", "192.168.1.20:9443"),
            ("DATA_DIR", "/tmp/tube2pod-test"),
        ]))
        .unwrap();
        assert_eq!(cfg.bind_sharing.port(), 9443);
    }

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn trims_public_base_url_and_requires_https() {
        let cfg = Config::from_lookup(env(&[
            ("PUBLIC_BASE_URL", "https://pod.example.ts.net:8443/"),
            ("DATA_DIR", "/tmp/tube2pod-test"),
        ]))
        .unwrap();
        assert_eq!(
            cfg.public_base_url.unwrap().as_str(),
            "https://pod.example.ts.net:8443/"
        );

        let err = Config::from_lookup(env(&[(
            "PUBLIC_BASE_URL",
            "http://pod.example.ts.net:8443",
        )]))
        .unwrap_err();
        assert!(err.to_string().contains("PUBLIC_BASE_URL"));
    }

    #[test]
    fn boots_without_public_origin() {
        let cfg = Config::from_lookup(env(&[])).unwrap();
        assert!(cfg.public_base_url.is_none());
        assert_eq!(cfg.bind_owner, "127.0.0.1:8402");
    }

    #[test]
    fn defaults_use_local_tools() {
        let cfg =
            Config::from_lookup(env(&[("PUBLIC_BASE_URL", "https://pod.example.ts.net")])).unwrap();
        assert_eq!(cfg.bind_admin, "127.0.0.1:8400");
        assert_eq!(cfg.ytdlp_path, "yt-dlp");
        assert_eq!(cfg.ffmpeg_path, "ffmpeg");
        assert_eq!(cfg.ffprobe_path, "ffprobe");
    }
    #[test]
    fn accepts_configured_tool_paths_without_provider_settings() {
        let cfg = Config::from_lookup(env(&[
            ("PUBLIC_BASE_URL", "https://pod.example.ts.net"),
            ("YTDLP_PATH", "/usr/local/bin/yt-dlp"),
            ("FFMPEG_PATH", "/usr/bin/ffmpeg"),
            ("FFPROBE_PATH", "/usr/bin/ffprobe"),
        ]))
        .unwrap();
        assert_eq!(cfg.ytdlp_path, "/usr/local/bin/yt-dlp");
        assert_eq!(cfg.ffmpeg_path, "/usr/bin/ffmpeg");
        assert_eq!(cfg.ffprobe_path, "/usr/bin/ffprobe");
    }
}
