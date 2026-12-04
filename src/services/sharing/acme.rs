use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, RwLock},
    time::Duration,
};

use instant_acme::{
    Account, AuthorizationStatus, ChallengeType, Error, Identifier, NewAccount, NewOrder, Order,
    OrderStatus, RetryPolicy,
};
use rcgen::{CertificateParams, CustomExtension, DistinguishedName, KeyPair, SanType};
use rustls::{
    crypto::ring::sign::any_supported_type, pki_types::PrivatePkcs8KeyDer, sign::CertifiedKey,
};
use tokio::time::timeout;
use url::Url;

use super::tls::CertFailure;

// RetryPolicy only bounds polling delays, not network requests.
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(120);

pub(super) fn reverse_name(ip: Ipv4Addr) -> String {
    let [a, b, c, d] = ip.octets();
    format!("{d}.{c}.{b}.{a}.in-addr.arpa")
}

pub(super) fn challenge_key(ip: Ipv4Addr, digest: &[u8]) -> anyhow::Result<Arc<CertifiedKey>> {
    anyhow::ensure!(digest.len() == 32, "Expected a SHA-256 challenge digest");
    let mut params = CertificateParams::default();
    params.subject_alt_names = vec![SanType::IpAddress(IpAddr::V4(ip))];
    params.custom_extensions = vec![CustomExtension::new_acme_identifier(digest)];
    let key = KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    let signing_key = any_supported_type(&PrivatePkcs8KeyDer::from(key.serialize_der()).into())?;
    Ok(Arc::new(CertifiedKey::new(
        vec![cert.der().clone()],
        signing_key,
    )))
}

pub(super) fn classify(error: &Error) -> CertFailure {
    let kind = match error {
        Error::Api(problem) => problem
            .r#type
            .as_deref()
            .and_then(|kind| kind.strip_prefix("urn:ietf:params:acme:error:")),
        _ => None,
    };
    match kind {
        Some("rateLimited") => CertFailure::RateLimited,
        Some("connection" | "tls" | "unauthorized" | "dns") => CertFailure::Unreachable,
        _ => CertFailure::Other("Không cấp được chứng chỉ HTTPS.".into()),
    }
}

#[derive(Debug, Default)]
pub(super) struct ChallengeSlot(RwLock<Option<(String, Arc<CertifiedKey>)>>);

impl ChallengeSlot {
    pub(super) fn set(&self, sni: String, key: Arc<CertifiedKey>) {
        *self.0.write().unwrap() = Some((sni, key));
    }

    pub(super) fn clear(&self) {
        *self.0.write().unwrap() = None;
    }

    pub(super) fn get(&self, sni: &str, on_match: impl FnOnce()) -> Option<Arc<CertifiedKey>> {
        let active = self.0.read().unwrap();
        let (name, key) = active.as_ref()?;
        if name != sni {
            return None;
        }
        // Record the observation before clear() can finish the attempt.
        on_match();
        Some(key.clone())
    }
}

// The listener worker runs one order at a time per challenge slot.
pub(super) async fn order(
    account: &Account,
    ip: Ipv4Addr,
    slot: &ChallengeSlot,
) -> Result<String, CertFailure> {
    timeout(ATTEMPT_TIMEOUT, order_once(account, ip, slot))
        .await
        .map_err(|_| classify(&Error::Timeout(None)))?
}

async fn order_once(
    account: &Account,
    ip: Ipv4Addr,
    slot: &ChallengeSlot,
) -> Result<String, CertFailure> {
    let mut order = account
        .new_order(&NewOrder::new(&[Identifier::Ip(IpAddr::V4(ip))]).profile("shortlived"))
        .await
        .map_err(|err| classify(&err))?;
    let retries = RetryPolicy::new();
    {
        // Remove the challenge even if validation fails or the worker is cancelled.
        struct ClearChallenge<'a>(&'a ChallengeSlot);
        impl Drop for ClearChallenge<'_> {
            fn drop(&mut self) {
                self.0.clear();
            }
        }
        let _cleanup = ClearChallenge(slot);
        check_order(&mut order, Ok(()))?;
        let mut authorizations = order.authorizations();
        while let Some(auth) = authorizations.next().await {
            let mut auth = auth.map_err(|err| classify(&err))?;
            match auth.status {
                AuthorizationStatus::Valid => continue,
                AuthorizationStatus::Pending => {}
                _ => return Err(CertFailure::Unreachable),
            }
            let mut challenge = auth
                .challenge(ChallengeType::TlsAlpn01)
                .ok_or_else(|| classify(&Error::Unsupported("TLS-ALPN-01")))?;
            let key = challenge_key(ip, challenge.key_authorization().digest().as_ref())
                .map_err(|err| classify(&Error::Other(err.into())))?;
            slot.set(reverse_name(ip), key);
            challenge.set_ready().await.map_err(|err| classify(&err))?;
        }
        let ready = order.poll_ready(&retries).await;
        check_order(&mut order, ready)?;
    }

    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params.subject_alt_names = vec![SanType::IpAddress(IpAddr::V4(ip))];
    let key = KeyPair::generate().map_err(|err| classify(&Error::Other(Box::new(err))))?;
    let csr = params
        .serialize_request(&key)
        .map_err(|err| classify(&Error::Other(Box::new(err))))?;
    let finalized = order.finalize_csr(csr.der()).await;
    check_order(&mut order, finalized)?;
    let issued = order.poll_certificate(&retries).await;
    let chain = check_order(&mut order, issued)?;
    Ok(key.serialize_pem() + &chain)
}

fn check_order<T>(order: &mut Order, result: Result<T, Error>) -> Result<T, CertFailure> {
    if order.state().status == OrderStatus::Invalid {
        return Err(CertFailure::Unreachable);
    }
    result.map_err(|err| classify(&err))
}

pub(super) async fn account(
    directory: &Url,
    saved: Option<&[u8]>,
    #[cfg(test)] root: Option<&std::path::Path>,
) -> anyhow::Result<(Account, Option<Vec<u8>>)> {
    timeout(ATTEMPT_TIMEOUT, async {
        let builder = || {
            #[cfg(test)]
            if let Some(root) = root {
                return Account::builder_with_root(root);
            }
            Account::builder()
        };

        // The caller scopes cached credentials to the directory; they carry its URL.
        if let Some(credentials) = saved.and_then(|bytes| serde_json::from_slice(bytes).ok()) {
            match builder()?.from_credentials(credentials).await {
                Ok(account) => return Ok((account, None)),
                Err(Error::KeyRejected) => {} // Local cache corruption, not a CA failure.
                Err(err) => return Err(err.into()),
            }
        }
        let (account, credentials) = builder()?
            .create(
                &NewAccount {
                    contact: &[],
                    terms_of_service_agreed: true,
                    only_return_existing: false,
                },
                directory.to_string(),
                None,
            )
            .await?;
        Ok((account, Some(serde_json::to_vec(&credentials)?)))
    })
    .await?
}

#[cfg(test)]
pub(super) mod tests {
    use std::{net::Ipv4Addr, sync::Arc};

    use instant_acme::{Error, Problem};
    use x509_parser::{extensions::GeneralName, parse_x509_certificate};

    use super::{challenge_key, classify, reverse_name, ChallengeSlot};
    use crate::services::sharing::tls::CertFailure;

    const IP: Ipv4Addr = Ipv4Addr::new(1, 2, 3, 4);
    const SNI: &str = "4.3.2.1.in-addr.arpa";

    // Loopback CA with just enough endpoints to restore/create an account and start validation.
    pub(in crate::services::sharing) async fn test_ca(
    ) -> (url::Url, tempfile::NamedTempFile, Arc<tokio::sync::Notify>) {
        use axum::{http::Uri, response::IntoResponse, Json, Router};
        use serde_json::json;

        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let base = url::Url::parse(&format!("https://{}/", socket.local_addr().unwrap())).unwrap();
        let rcgen::CertifiedKey { cert, key_pair } =
            rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let root = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(root.path(), cert.pem()).unwrap();
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem(
            cert.pem().into_bytes(),
            key_pair.serialize_pem().into_bytes(),
        )
        .await
        .unwrap();
        let server = axum_server::from_tcp_rustls(socket, tls).unwrap();
        let stalled = Arc::new(tokio::sync::Notify::new());
        let app = Router::new().fallback({
            let base = base.clone();
            let stalled = stalled.clone();
            move |uri: Uri| {
                let url = |path: &str| base.join(path).unwrap().to_string();
                let account_id = url("account/1");
                let order_id = url("order/1");
                let stalled = stalled.clone();
                let body = match uri.path() {
                    "/directory" => json!({
                        "newNonce": url("nonce"), "newAccount": url("new-account"),
                        "newOrder": url("new-order"), "meta": { "profiles": { "shortlived": "IP" } }
                    }),
                    "/new-order" => json!({
                        "status": "pending", "authorizations": [url("auth")],
                        "finalize": url("finalize")
                    }),
                    "/auth" => json!({
                        "status": "pending", "identifier": { "type": "ip", "value": IP.to_string() },
                        "challenges": [{ "type": "tls-alpn-01", "status": "pending",
                            "token": "test-token", "url": url("challenge") }]
                    }),
                    _ => json!({}),
                };
                async move {
                    match uri.path() {
                        "/challenge" | "/stalled-directory" => {
                            stalled.notify_one();
                            std::future::pending().await
                        }
                        "/new-account" => ([("location", account_id)], Json(body)).into_response(),
                        "/new-order" => (
                            [("location", order_id), ("replay-nonce", "test-nonce".into())],
                            Json(body),
                        )
                            .into_response(),
                        _ => ([("replay-nonce", "test-nonce")], Json(body)).into_response(),
                    }
                }
            }
        });
        tokio::spawn(server.serve(app.into_make_service()));
        (base, root, stalled)
    }

    #[tokio::test]
    async fn malformed_cached_key_creates_new_account() {
        let (base, root, _) = test_ca().await;
        let directory = base.join("directory").unwrap();
        let saved = serde_json::json!({
            "id": base.join("account/old").unwrap().as_str(),
            "key_pkcs8": "AAAA",
            "directory": directory.as_str()
        });
        let saved = serde_json::to_vec(&saved).unwrap();
        let (_, replacement) = super::account(&directory, Some(&saved), Some(root.path()))
            .await
            .unwrap();
        let replacement = replacement.expect("malformed cached key must be replaced");
        let (_, updated) = super::account(&directory, Some(&replacement), Some(root.path()))
            .await
            .unwrap();
        assert!(updated.is_none(), "replacement credentials must restore");
    }

    #[tokio::test]
    async fn failed_directory_fetch_does_not_replace_valid_credentials() {
        let (base, root, _) = test_ca().await;
        let directory = base.join("directory").unwrap();
        let (_, saved) = super::account(&directory, None, Some(root.path()))
            .await
            .unwrap();
        let mut saved: serde_json::Value = serde_json::from_slice(&saved.unwrap()).unwrap();
        saved["directory"] = base.join("bad-directory").unwrap().as_str().into();
        let saved = serde_json::to_vec(&saved).unwrap();
        let error = super::account(&directory, Some(&saved), Some(root.path()))
            .await
            .err()
            .expect("directory error must be propagated");
        assert!(matches!(
            error.downcast_ref::<Error>(),
            Some(Error::Json(_))
        ));
    }

    #[tokio::test]
    async fn stalled_order_times_out_and_clears_published_challenge() {
        use std::time::Duration;
        use tokio::time::{advance, pause, timeout};

        let (base, root, stalled) = test_ca().await;
        let (account, _) =
            super::account(&base.join("directory").unwrap(), None, Some(root.path()))
                .await
                .unwrap();
        let slot = Arc::new(ChallengeSlot::default());
        let worker_slot = slot.clone();
        let worker = tokio::spawn(async move { super::order(&account, IP, &worker_slot).await });
        timeout(Duration::from_secs(5), stalled.notified())
            .await
            .unwrap();
        assert!(slot.get(SNI, || {}).is_some());

        pause();
        advance(Duration::from_secs(120)).await;
        let result = timeout(Duration::from_secs(1), worker)
            .await
            .expect("stalled order must return before the watchdog")
            .unwrap();
        assert!(matches!(result, Err(CertFailure::Other(_))));
        assert!(slot.get(SNI, || {}).is_none());
    }

    #[tokio::test]
    async fn stalled_account_attempt_times_out() {
        use std::time::Duration;
        use tokio::time::{advance, pause, timeout};

        let (base, root, stalled) = test_ca().await;
        let worker = tokio::spawn(async move {
            super::account(
                &base.join("stalled-directory").unwrap(),
                None,
                Some(root.path()),
            )
            .await
        });
        timeout(Duration::from_secs(5), stalled.notified())
            .await
            .unwrap();

        pause();
        advance(Duration::from_secs(120)).await;
        let result = timeout(Duration::from_secs(1), worker)
            .await
            .expect("stalled account attempt must return before the watchdog")
            .unwrap();
        let error = result.err().expect("stalled account attempt must fail");
        assert!(error
            .downcast_ref::<tokio::time::error::Elapsed>()
            .is_some());
    }

    #[test]
    fn reverse_name_follows_rfc8738() {
        assert_eq!(reverse_name(IP), SNI);
    }

    #[test]
    fn challenge_key_carries_ip_san_and_critical_acme_identifier() {
        let digest = [0xab; 32];
        let key = challenge_key(IP, &digest).unwrap();
        let (_, cert) = parse_x509_certificate(&key.cert[0]).unwrap();
        let san = cert.subject_alternative_name().unwrap().unwrap();
        assert_eq!(
            san.value.general_names,
            [GeneralName::IPAddress(&[1, 2, 3, 4])]
        );

        let identifier = cert
            .extensions()
            .iter()
            .find(|ext| ext.oid.to_id_string() == "1.3.6.1.5.5.7.1.31")
            .unwrap();
        assert!(identifier.critical);
        assert_eq!(
            identifier.value,
            [&[0x04, 0x20], digest.as_slice()].concat()
        );
    }

    #[test]
    fn classify_maps_problem_types() {
        let ca_detail = "CA-supplied diagnostic";
        let problem = |kind| {
            Error::Api(Problem {
                r#type: Some(format!("urn:ietf:params:acme:error:{kind}")),
                detail: Some(ca_detail.into()),
                status: None,
                subproblems: Vec::new(),
            })
        };

        assert!(matches!(
            classify(&problem("rateLimited")),
            CertFailure::RateLimited
        ));
        for kind in ["connection", "tls", "unauthorized"] {
            assert!(
                matches!(classify(&problem(kind)), CertFailure::Unreachable),
                "{kind}"
            );
        }
        assert!(matches!(
            classify(&problem("serverInternal")),
            CertFailure::Other(message) if message == "Không cấp được chứng chỉ HTTPS."
        ));
    }

    #[test]
    fn challenge_slot_matches_exact_sni_only() {
        let slot = ChallengeSlot::default();
        assert!(slot.get(SNI, || {}).is_none());
        let key = challenge_key(IP, &[0; 32]).unwrap();
        slot.set(SNI.into(), key.clone());
        assert!(Arc::ptr_eq(&key, &slot.get(SNI, || {}).unwrap()));
        for other in [
            "",
            "1.2.3.4",
            "4.3.2.1.IN-ADDR.ARPA",
            "4.3.2.1.in-addr.arpa.",
        ] {
            assert!(slot.get(other, || {}).is_none(), "{other:?}");
        }
        slot.clear();
        assert!(slot.get(SNI, || {}).is_none());
    }
}
