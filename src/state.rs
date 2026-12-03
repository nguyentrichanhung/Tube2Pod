use crate::config::Config;
use sqlx::SqlitePool;
use std::sync::Arc;
use tokio::sync::Notify;

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub cfg: Arc<Config>,
    pub notify: Arc<Notify>,
    pub sharing: Arc<crate::services::sharing::Runtime>,
    pub relay: Arc<crate::relay::client::Runtime>,
}

impl AppState {
    pub fn effective_public_base_url(&self) -> crate::error::AppResult<Option<url::Url>> {
        Ok(self
            .cfg
            .public_base_url
            .clone()
            .or_else(|| self.sharing.public_origin())
            .or_else(|| {
                self.relay
                    .enabled()
                    .then(|| self.relay.registration())
                    .flatten()
                    .and_then(|r| url::Url::parse(&r.public_origin).ok())
            }))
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
        state
            .sharing
            .enable(
                state.clone(),
                "mypod".into(),
                "11111111-2222-3333-4444-555555555555".into(),
            )
            .await
            .unwrap();
        let origin = |state: &AppState| {
            state
                .effective_public_base_url()
                .unwrap()
                .unwrap()
                .to_string()
        };
        assert_eq!(origin(&state), "https://mypod.duckdns.org/");
        Arc::make_mut(&mut state.cfg).public_base_url =
            Some("https://custom.example/".parse().unwrap());
        assert_eq!(origin(&state), "https://custom.example/");
        Arc::make_mut(&mut state.cfg).public_base_url = None;
        state.sharing.disable(&state.pool).await.unwrap();
        assert_eq!(origin(&state), "https://relay.example/");
        state.relay.set_enabled(false).await.unwrap();
    }
}
