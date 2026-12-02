use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use axum_server::{tls_rustls::RustlsConfig, Handle};
use futures_util::StreamExt;
use rustls::{
    pki_types::{pem::PemObject, CertificateDer},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use rustls_acme::{
    caches::DirCache, AcmeConfig, CertCache, EventError, EventOk, OrderError,
    ResolvesServerCertAcme,
};
use tokio::{sync::mpsc, task::AbortHandle};
use url::Url;

#[derive(Debug)]
pub enum CertEvent {
    Issued { not_after: i64 },
    Failed { kind: CertFailure },
}

#[derive(Debug)]
pub enum CertFailure {
    Unreachable,
    RateLimited,
    Other(String),
}

pub async fn serve_https(
    domain: String,
    cache_dir: PathBuf,
    directory: Url,
    addr: SocketAddr,
    app: axum::Router,
    handle: Handle<SocketAddr>,
    events: mpsc::Sender<CertEvent>,
) -> anyhow::Result<()> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(&cache_dir).await?;

    let domains = [domain.clone()];
    let acme = AcmeConfig::new(&domains)
        .cache(DirCache::new(cache_dir.clone()))
        .directory(directory.as_str());
    #[cfg(test)]
    let acme = tests::trust_pebble_api(acme, &directory)?;
    let mut state = acme.state();
    let mut tls = (*state.default_rustls_config()).clone();
    tls.alpn_protocols = [b"h2".as_slice(), b"http/1.1", b"acme-tls/1"]
        .map(Vec::from)
        .into();
    tls.cert_resolver = Arc::new(DomainResolver {
        domain,
        acme: state.resolver(),
    });

    let listening = handle.clone();
    let poller = tokio::spawn(async move {
        if listening.listening().await.is_none() {
            return;
        }
        let cache = DirCache::new(cache_dir);
        let mut failures = 0;
        while let Some(event) = state.next().await {
            let (event, retry_delay) = match event {
                // A new certificate is reported after the cache write so a shutdown
                // immediately after Issued can still reuse it.
                Ok(EventOk::DeployedCachedCert | EventOk::CertCacheStore) => {
                    failures = 0;
                    let pem = cache.load_cert(&domains, directory.as_str()).await;
                    let expiry = pem.ok().flatten().as_deref().and_then(certificate_expiry);
                    let event = match expiry {
                        Some(not_after) => CertEvent::Issued { not_after },
                        None => CertEvent::Failed {
                            kind: CertFailure::Other(
                                "Không đọc được chứng chỉ HTTPS đã lưu.".into(),
                            ),
                        },
                    };
                    (event, None)
                }
                Err(error @ (EventError::Order(_) | EventError::NewCertParse(_))) => {
                    // rustls-acme can otherwise retry a failed issuance immediately.
                    let delay = Duration::from_secs((900 << failures).min(21_600));
                    failures = (failures + 1).min(5);
                    let kind = match error {
                        EventError::Order(error) => order_failure(&error),
                        _ => CertFailure::Other("Không đọc được chứng chỉ HTTPS mới.".into()),
                    };
                    (CertEvent::Failed { kind }, Some(delay))
                }
                Err(_) => (
                    CertEvent::Failed {
                        kind: CertFailure::Other(
                            "Không đọc hoặc lưu được thông tin chứng chỉ HTTPS.".into(),
                        ),
                    },
                    None,
                ),
                Ok(_) => continue,
            };
            if events.send(event).await.is_err() {
                return;
            }
            if let Some(delay) = retry_delay {
                tokio::time::sleep(delay).await;
            }
        }
    });
    let _poller_guard = AbortOnDrop(poller.abort_handle());
    axum_server::bind_rustls(addr, RustlsConfig::from_config(Arc::new(tls)))
        .handle(handle)
        .serve(app.into_make_service())
        .await?;
    Ok(())
}

#[derive(Debug)]
struct DomainResolver {
    domain: String,
    acme: Arc<ResolvesServerCertAcme>,
}

impl ResolvesServerCert for DomainResolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if !hello.server_name()?.eq_ignore_ascii_case(&self.domain) {
            return None;
        }
        self.acme.resolve(hello)
    }
}

struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn certificate_expiry(pem: &[u8]) -> Option<i64> {
    let der = CertificateDer::from_pem_slice(pem).ok()?;
    let (_, cert) = x509_parser::parse_x509_certificate(&der).ok()?;
    Some(cert.validity().not_after.timestamp())
}

fn order_failure(error: &OrderError) -> CertFailure {
    // rustls-acme keeps the HTTP problem type private. Classify its display
    // text here, but never forward it (it may contain URLs or arbitrary details).
    let details = error.to_string();
    const URN: &str = "urn:ietf:params:acme:error:";
    let types = details
        .split(URN)
        .skip(1)
        .filter_map(|rest| rest.split(|ch: char| !ch.is_ascii_alphanumeric()).next());
    let mut unreachable = matches!(error, OrderError::TooManyAttemptsAuth(_));
    for kind in types {
        match kind {
            "rateLimited" => return CertFailure::RateLimited,
            "connection" | "tls" | "unauthorized" | "dns" => unreachable = true,
            _ => {}
        }
    }
    if unreachable {
        CertFailure::Unreachable
    } else {
        CertFailure::Other("Không cấp được chứng chỉ HTTPS.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Router};
    use std::{env, time::Duration};
    use tokio::time::timeout;

    pub(super) fn trust_pebble_api(
        acme: AcmeConfig<std::io::Error>,
        directory: &Url,
    ) -> anyhow::Result<AcmeConfig<std::io::Error>> {
        if env::var("PEBBLE_DIRECTORY").as_deref() != Ok(directory.as_str())
            || directory.host_str() != Some("127.0.0.1")
        {
            return Ok(acme);
        }
        let ca_path = env::var_os("PEBBLE_API_CA").expect("set PEBBLE_API_CA for the Pebble test");
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_file(ca_path)?)?;
        let client = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        Ok(acme.client_tls_config(Arc::new(client)))
    }

    #[tokio::test]
    #[ignore = "requires local Pebble; see tests/support/pebble.md"]
    async fn acme_issues_certificate_with_pebble() {
        let (Ok(directory), Ok(domain)) = (env::var("PEBBLE_DIRECTORY"), env::var("PEBBLE_DOMAIN"))
        else {
            return;
        };
        let directory = Url::parse(&directory).unwrap();
        assert_eq!(directory.scheme(), "https");
        assert_eq!(directory.host_str(), Some("127.0.0.1"));
        let port: u16 = env::var("PEBBLE_TLS_PORT").unwrap().parse().unwrap();
        assert_ne!(
            port, 0,
            "Pebble must know the randomly allocated validation port"
        );
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let cache = tempfile::tempdir().unwrap();
        let mut first_cert = None;

        for limit in [Duration::from_secs(60), Duration::from_secs(2)] {
            let handle = axum_server::Handle::new();
            let (tx, mut rx) = mpsc::channel(4);
            let mut server = tokio::spawn(serve_https(
                domain.clone(),
                cache.path().join("acme"),
                directory.clone(),
                addr,
                Router::new().route("/healthz", get(|| async { "ok" })),
                handle.clone(),
                tx,
            ));
            let event = timeout(limit, async {
                tokio::select! {
                    event = rx.recv() => event.expect("certificate event stream ended"),
                    result = &mut server => panic!("HTTPS listener exited: {result:?}"),
                }
            })
            .await
            .expect("timed out waiting for certificate");
            let CertEvent::Issued { not_after } = event else {
                panic!("unexpected certificate event: {event:?}");
            };
            assert!(not_after > chrono::Utc::now().timestamp());
            assert_eq!(
                timeout(Duration::from_secs(2), handle.listening())
                    .await
                    .unwrap(),
                Some(addr)
            );

            let issued_ca = std::fs::read(env::var_os("PEBBLE_ISSUED_CA").unwrap()).unwrap();
            let client = reqwest::Client::builder()
                .no_proxy()
                .tls_built_in_root_certs(false)
                .add_root_certificate(reqwest::Certificate::from_pem(&issued_ca).unwrap())
                .resolve(&domain, addr)
                .tls_info(true)
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            let response = client
                .get(format!("https://{domain}:{port}/healthz"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            let peer_cert = response
                .extensions()
                .get::<reqwest::tls::TlsInfo>()
                .unwrap()
                .peer_certificate()
                .unwrap()
                .to_vec();
            assert_eq!(response.text().await.unwrap(), "ok");
            let (_, leaf) = x509_parser::parse_x509_certificate(&peer_cert).unwrap();
            assert_eq!(not_after, leaf.validity().not_after.timestamp());
            if let Some((first_peer, first_expiry)) = &first_cert {
                assert_eq!(
                    &peer_cert, first_peer,
                    "restart must serve the cached certificate"
                );
                assert_eq!(not_after, *first_expiry);
            } else {
                first_cert = Some((peer_cert, not_after));
            }

            handle.shutdown();
            timeout(Duration::from_secs(5), server)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
    }
}
