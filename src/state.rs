use crate::config::Config;
use sqlx::SqlitePool;
use std::sync::Arc;
use tokio::sync::Notify;

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub cfg: Arc<Config>,
    pub notify: Arc<Notify>,
    pub tunnel: Arc<crate::services::tunnel::Runtime>,
    pub sharing: Arc<crate::services::sharing::Runtime>,
    pub relay: Arc<crate::relay::client::Runtime>,
}

pub enum Source {
    Tunnel,
    Direct,
}

pub(crate) struct MobilePublicOrigin {
    pub origin: Option<url::Url>,
    pub previous: Vec<String>,
    pub tunnel_rev: Option<u64>,
    pub tunnel_notify_floor: Option<u64>,
    pub tunnel_notifications_enabled: bool,
}

impl AppState {
    pub fn address_change(
        &self,
    ) -> Option<(Source, crate::services::sharing::runtime::AddressChange)> {
        if self.cfg.public_base_url.is_some() {
            return self
                .sharing
                .status()
                .change
                .map(|change| (Source::Direct, change));
        }
        let tunnel = self.tunnel.status();
        if tunnel.origin.is_some() {
            return tunnel.change.map(|change| (Source::Tunnel, change));
        }
        let direct = self.sharing.status();
        if direct.enabled && direct.address.is_some() {
            return direct.change.map(|change| (Source::Direct, change));
        }
        tunnel
            .change
            .map(|change| (Source::Tunnel, change))
            .or_else(|| direct.change.map(|change| (Source::Direct, change)))
    }

    pub fn effective_public_base_url(&self) -> crate::error::AppResult<Option<url::Url>> {
        Ok(self.public_base_url(None))
    }

    pub(crate) fn public_base_url(&self, verification_host: Option<&str>) -> Option<url::Url> {
        self.resolve_public_base_url(|| {
            verification_host
                .and_then(|host| self.tunnel.verification_origin_for_host(host))
                .or_else(|| self.tunnel.public_origin())
                .or_else(|| self.sharing.public_origin())
        })
    }

    pub(crate) fn mobile_public_origin(&self) -> MobilePublicOrigin {
        let publication = self.tunnel.publication();
        let mut previous = Vec::new();
        let mut tunnel_rev = None;
        let origin = self.resolve_public_base_url(|| {
            if let Some((origin, history, rev)) = publication.active {
                previous = history;
                tunnel_rev = Some(rev);
                for item in self.sharing.retired_and_previous_origins() {
                    if !previous.contains(&item) {
                        previous.push(item);
                    }
                }
                return Some(origin);
            }
            let (origin, history) = self.sharing.public_origin_with_history()?;
            previous = history;
            Some(origin)
        });
        MobilePublicOrigin {
            origin,
            previous,
            tunnel_rev,
            tunnel_notifications_enabled: self.cfg.public_base_url.is_none() && publication.enabled,
            tunnel_notify_floor: if tunnel_rev.is_none() {
                publication.notify_floor
            } else {
                None
            },
        }
    }

    fn resolve_public_base_url(
        &self,
        built_in: impl FnOnce() -> Option<url::Url>,
    ) -> Option<url::Url> {
        self.cfg
            .public_base_url
            .clone()
            .or_else(built_in)
            .or_else(|| {
                self.relay
                    .enabled()
                    .then(|| self.relay.registration())
                    .flatten()
                    .and_then(|r| url::Url::parse(&r.public_origin).ok())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::settings,
        relay::registration::{save_home, RelayRegistration},
        services::sharing,
    };

    #[tokio::test]
    async fn public_base_url_wins_over_sharing_and_relay() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sharing::runtime::tests::fixture(dir.path(), "127.0.0.1:0", None).await;
        let registration = RelayRegistration {
            id: "test".into(),
            public_origin: "https://relay.example/".into(),
            admin_uri: "https://relay-admin.example/".into(),
            credential: "test fixture".into(),
        };
        let path = dir.path().join("relay.json");
        save_home(&path, &registration).await.unwrap();
        tokio::fs::write(path.with_extension("enabled"), b"1")
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = url::Url::parse(&format!("https://{addr}")).unwrap();
        state.relay = Arc::new(
            crate::relay::client::Runtime::load(Some(endpoint), path, addr, addr)
                .await
                .unwrap(),
        );
        settings::set(
            &state.pool,
            "sharing_retry_at",
            &(crate::db::now_ts() + 3600).to_string(),
        )
        .await
        .unwrap();
        state.sharing.enable(state.clone()).await.unwrap();
        let origin = |state: &AppState| {
            state
                .effective_public_base_url()
                .unwrap()
                .unwrap()
                .to_string()
        };
        assert_eq!(origin(&state), "https://1.1.1.1/");
        Arc::make_mut(&mut state.cfg).public_base_url =
            Some("https://custom.example/".parse().unwrap());
        assert_eq!(origin(&state), "https://custom.example/");
        Arc::make_mut(&mut state.cfg).public_base_url = None;
        state.sharing.disable(&state.pool).await.unwrap();
        assert_eq!(origin(&state), "https://relay.example/");
        state.relay.set_enabled(false).await.unwrap();
    }
}
