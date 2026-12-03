use std::{
    io::{self, Write},
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, RwLock,
    },
    time::Duration,
};

use axum_server::{tls_rustls::RustlsConfig, Handle};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures_util::StreamExt;
use rustls::{
    pki_types::{pem::PemObject, CertificateDer},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use rustls_acme::{
    is_tls_alpn_challenge, AccountCache, AcmeConfig, CertCache, EventError, EventOk, OrderError,
    ResolvesServerCertAcme,
};
use sha2::{Digest, Sha256};
use tokio::{
    sync::{mpsc, oneshot},
    task::AbortHandle,
    time::Instant,
};
use url::Url;

#[derive(Debug)]
pub enum CertEvent {
    /// Record fresh reachability only when a challenge was observed for this issuance.
    Issued {
        not_after: i64,
        fresh_validation: bool,
        renew_at: i64,
    },
    Restored {
        not_after: i64,
        renew_at: i64,
    },
    Failed {
        kind: CertFailure,
    },
}

#[derive(Clone, Debug)]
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
    let socket = TcpListener::bind(addr)?;
    socket.set_nonblocking(true)?;
    let start_after = Instant::now();
    serve_https_listener(
        domain,
        cache_dir,
        directory,
        Listener {
            socket,
            handle,
            start_after,
            order_after: start_after,
            failures: 0,
            check_now: false,
            recheck: Arc::new(Recheck::new(start_after)),
            #[cfg(test)]
            cache_write_pause: None,
        },
        app,
        events,
    )
    .await
}

pub(super) struct Listener {
    pub socket: TcpListener,
    pub handle: Handle<SocketAddr>,
    pub start_after: Instant,
    /// No new order before this, even when no certificate is cached. Unlike
    /// `start_after` it does not move the renewal of a restored certificate.
    pub order_after: Instant,
    pub failures: u32,
    pub check_now: bool,
    pub recheck: Arc<Recheck>,
    #[cfg(test)]
    pub cache_write_pause: Option<Arc<tests::CacheWritePause>>,
}

pub(super) struct Recheck(Mutex<Schedule>);

struct Schedule {
    not_before: Instant,
    phase: Phase,
}

enum Phase {
    Starting { requested: bool },
    Idle(oneshot::Sender<()>),
    Active,
}

impl Recheck {
    pub(super) fn new(not_before: Instant) -> Self {
        Self(Mutex::new(Schedule {
            not_before,
            phase: Phase::Starting { requested: false },
        }))
    }

    /// Time left before the worker would accept a check; does not wake it.
    pub(super) fn remaining(&self) -> Duration {
        let schedule = self.0.lock().unwrap();
        schedule
            .not_before
            .saturating_duration_since(Instant::now())
    }

    pub(super) fn request(&self) -> Result<(), Duration> {
        let mut schedule = self.0.lock().unwrap();
        let wait = schedule
            .not_before
            .saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            return Err(wait);
        }
        match std::mem::replace(&mut schedule.phase, Phase::Active) {
            Phase::Starting { .. } => schedule.phase = Phase::Starting { requested: true },
            Phase::Idle(wake) => {
                let _ = wake.send(());
            }
            Phase::Active => {}
        }
        Ok(())
    }

    fn idle(&self, manual_wait: Duration) -> oneshot::Receiver<()> {
        let (wake, receiver) = oneshot::channel();
        let mut schedule = self.0.lock().unwrap();
        let now = Instant::now();
        schedule.not_before = schedule.not_before.max(now + manual_wait);
        if matches!(schedule.phase, Phase::Starting { requested: true })
            && schedule.not_before <= now
        {
            let _ = wake.send(());
            schedule.phase = Phase::Active;
        } else {
            schedule.phase = Phase::Idle(wake);
        }
        receiver
    }

    fn active(&self) {
        self.0.lock().unwrap().phase = Phase::Active;
    }

    fn backoff(&self, deadline: Instant) {
        let mut schedule = self.0.lock().unwrap();
        schedule.not_before = schedule.not_before.max(deadline);
        schedule.phase = Phase::Active;
    }
}

pub(super) async fn serve_https_listener(
    domain: String,
    cache_dir: PathBuf,
    directory: Url,
    listener: Listener,
    app: axum::Router,
    events: mpsc::Sender<CertEvent>,
) -> anyhow::Result<()> {
    let Listener {
        socket,
        handle,
        start_after,
        order_after,
        mut failures,
        check_now,
        recheck,
        #[cfg(test)]
        cache_write_pause,
    } = listener;
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(&cache_dir).await?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let metadata = tokio::fs::symlink_metadata(&cache_dir).await?;
        anyhow::ensure!(
            metadata.is_dir() && metadata.permissions().mode() & 0o077 == 0,
            "Thư mục chứng chỉ HTTPS phải chỉ chủ sở hữu mới truy cập được."
        );
    }

    let domains = [domain.clone()];
    #[cfg(test)]
    let pebble_client = tests::pebble_client_config(&directory)?;
    let writes = Arc::new(tokio::sync::Mutex::new(()));
    let new_state = {
        let writes = writes.clone();
        let recheck = recheck.clone();
        move |restore: bool, domains: &[String], cache_dir: &Path, directory: &Url| {
            let acme = AcmeConfig::new(domains)
                .cache(AtomicCache {
                    path: cache_dir.to_owned(),
                    // The manual cooldown gates only the startup order; a scheduled
                    // renewal keeps its own deadline.
                    ordering: Some((
                        if restore { order_after } else { start_after },
                        recheck.clone(),
                    )),
                    restore,
                    writes: writes.clone(),
                    #[cfg(test)]
                    write_pause: cache_write_pause.clone(),
                })
                .directory(directory.as_str());
            #[cfg(test)]
            let acme = match &pebble_client {
                Some(client) => acme.client_tls_config(client.clone()),
                None => acme,
            };
            acme.state()
        }
    };
    let mut state = new_state(true, &domains, &cache_dir, &directory);
    let mut tls = (*state.default_rustls_config()).clone();
    tls.alpn_protocols = [b"h2".as_slice(), b"http/1.1", b"acme-tls/1"]
        .map(Vec::from)
        .into();
    let resolver = Arc::new(DomainResolver {
        domain,
        challenge: RwLock::new(Some(state.resolver())),
        deployed: RwLock::new(None),
        challenge_seen: AtomicBool::new(false),
    });
    tls.cert_resolver = resolver.clone();

    let server = axum_server::from_tcp_rustls(socket, RustlsConfig::from_config(Arc::new(tls)))?
        .handle(handle.clone());
    let listening = handle;
    let poller = tokio::spawn(async move {
        if listening.listening().await.is_none() {
            return;
        }
        let cache = AtomicCache::new(cache_dir.clone());
        let mut fresh_validation = false;
        while let Some(event) = state.next().await {
            let mut renewal = None;
            let (event, restart_order) = match event {
                Ok(EventOk::DeployedNewCert) => {
                    // The CA may issue using a previous authorization without probing us.
                    fresh_validation = {
                        // Wait for any in-flight challenge resolver to record its observation.
                        let _challenge = resolver.challenge.write().unwrap();
                        resolver.challenge_seen.swap(false, Ordering::Relaxed)
                    };
                    *resolver.deployed.write().unwrap() = Some(state.resolver());
                    continue;
                }
                Ok(kind @ (EventOk::DeployedCachedCert | EventOk::CertCacheStore)) => {
                    let restored = matches!(kind, EventOk::DeployedCachedCert);
                    if restored {
                        *resolver.deployed.write().unwrap() = Some(state.resolver());
                    }
                    // Report issuance only once the certificate is safely cached. Own the
                    // idle timer so a recheck can wake renewal without cancelling an order.
                    let pem = cache.load_cert(&domains, directory.as_str()).await;
                    match pem.ok().flatten().as_deref().and_then(certificate_times) {
                        Some((not_after, renew_at)) => {
                            let due = if restored
                                && (check_now || failures > 0 || start_after > Instant::now())
                            {
                                start_after
                            } else {
                                let seconds = renew_at
                                    .saturating_sub(chrono::Utc::now().timestamp())
                                    .max(0) as u64;
                                Instant::now() + Duration::from_secs(seconds)
                            };
                            let renew_at = chrono::Utc::now().timestamp()
                                + due.saturating_duration_since(Instant::now()).as_secs() as i64;
                            let manual_wait = if restored {
                                Duration::ZERO
                            } else {
                                manual_cooldown(chrono::Utc::now().timestamp(), not_after)
                            };
                            // Install the manual gate before publishing issuance. The
                            // scheduled renewal still uses its own deadline (`due`).
                            renewal = Some((due, recheck.idle(manual_wait)));
                            let event = if restored {
                                CertEvent::Restored {
                                    not_after,
                                    renew_at,
                                }
                            } else {
                                failures = 0;
                                CertEvent::Issued {
                                    not_after,
                                    fresh_validation,
                                    renew_at,
                                }
                            };
                            (event, false)
                        }
                        None => (
                            CertEvent::Failed {
                                kind: CertFailure::Other(
                                    "Không đọc được chứng chỉ HTTPS đã lưu.".into(),
                                ),
                            },
                            true,
                        ),
                    }
                }
                Err(error @ (EventError::Order(_) | EventError::NewCertParse(_))) => {
                    let kind = match error {
                        EventError::Order(error) => order_failure(&error),
                        _ => CertFailure::Other("Không đọc được chứng chỉ HTTPS mới.".into()),
                    };
                    (CertEvent::Failed { kind }, true)
                }
                Err(error) => (
                    CertEvent::Failed {
                        kind: CertFailure::Other(
                            "Không đọc hoặc lưu được thông tin chứng chỉ HTTPS.".into(),
                        ),
                    },
                    matches!(error, EventError::CertCacheStore(_)),
                ),
                Ok(_) => continue,
            };
            let retry_at = if matches!(&event, CertEvent::Failed { .. }) {
                failures = failures.saturating_add(1);
                let deadline = Instant::now() + retry_delay(failures);
                recheck.backoff(deadline);
                Some(deadline)
            } else {
                None
            };
            if events.send(event).await.is_err() {
                return;
            }
            if let Some((due, wake)) = renewal {
                tokio::select! {
                    _ = tokio::time::sleep_until(due.max(start_after)) => {},
                    _ = wake => {},
                }
                recheck.active();
                // Keep serving the deployed resolver while ordering a new cert;
                // reloading the cached cert here would only restart the idle timer.
                state = new_state(false, &domains, &cache_dir, &directory);
                *resolver.challenge.write().unwrap() = Some(state.resolver());
            } else if let Some(deadline) = retry_at {
                if restart_order {
                    // Replace the upstream retry timer, keeping the deployed cert available.
                    *resolver.challenge.write().unwrap() = None;
                    resolver.challenge_seen.store(false, Ordering::Relaxed);
                    drop(state);
                    tokio::time::sleep_until(deadline).await;
                    state = new_state(false, &domains, &cache_dir, &directory);
                    *resolver.challenge.write().unwrap() = Some(state.resolver());
                } else {
                    tokio::time::sleep_until(deadline).await;
                }
            }
        }
    });
    let _poller_guard = AbortOnDrop(poller.abort_handle());
    let result = server.serve(app.into_make_service()).await;
    poller.abort();
    let _ = poller.await;
    // The blocking write can outlive the aborted poller. Drain it before
    // releasing the listener to a transition that can delete and recreate the cache.
    drop(writes.lock().await);
    result?;
    Ok(())
}

pub(super) fn manual_cooldown(issued_at: i64, not_after: i64) -> Duration {
    const DAY: i64 = 86_400;
    let until = issued_at.saturating_add(DAY).min(not_after);
    Duration::from_secs(until.saturating_sub(chrono::Utc::now().timestamp()).max(0) as u64)
}

/// Delay following the given number of consecutive failed orders.
pub fn retry_delay(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(5);
    Duration::from_secs((900 << shift).min(21_600))
}

#[derive(Debug)]
struct DomainResolver {
    domain: String,
    challenge: RwLock<Option<Arc<ResolvesServerCertAcme>>>,
    deployed: RwLock<Option<Arc<ResolvesServerCertAcme>>>,
    challenge_seen: AtomicBool,
}

impl ResolvesServerCert for DomainResolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if !hello.server_name()?.eq_ignore_ascii_case(&self.domain) {
            return None;
        }
        if is_tls_alpn_challenge(&hello) {
            let active = self.challenge.read().unwrap();
            let cert = active.as_ref()?.resolve(hello)?;
            self.challenge_seen.store(true, Ordering::Relaxed);
            Some(cert)
        } else {
            self.deployed.read().unwrap().as_ref()?.resolve(hello)
        }
    }
}

struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct AtomicCache {
    path: PathBuf,
    ordering: Option<(Instant, Arc<Recheck>)>,
    restore: bool,
    writes: Arc<tokio::sync::Mutex<()>>,
    #[cfg(test)]
    write_pause: Option<Arc<tests::CacheWritePause>>,
}

impl AtomicCache {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            ordering: None,
            restore: true,
            writes: Default::default(),
            #[cfg(test)]
            write_pause: None,
        }
    }

    fn entry(&self, kind: &str, names: &[String], directory: &str) -> PathBuf {
        // Keep the existing rustls-acme DirCache filenames so upgrades reuse credentials.
        let mut hash = Sha256::new();
        for name in names {
            hash.update(name.as_bytes());
            hash.update([0]);
        }
        hash.update(directory.as_bytes());
        self.path.join(format!(
            "cached_{kind}_{}",
            URL_SAFE_NO_PAD.encode(hash.finalize())
        ))
    }

    async fn read(path: PathBuf) -> io::Result<Option<Vec<u8>>> {
        match tokio::fs::read(path).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn write(&self, path: PathBuf, contents: &[u8]) -> io::Result<()> {
        let dir = self.path.clone();
        let contents = contents.to_vec();
        let write = self.writes.clone().lock_owned().await;
        #[cfg(test)]
        let pause = self.write_pause.clone();
        tokio::task::spawn_blocking(move || {
            let _write = write;
            #[cfg(test)]
            if let Some(pause) = pause {
                pause.before_write(&path);
            }
            let mut staged = tempfile::NamedTempFile::new_in(dir)?;
            staged.write_all(&contents)?;
            staged.as_file().sync_all()?;
            staged.persist(path).map_err(|error| error.error)?;
            Ok(())
        })
        .await?
    }
}

#[async_trait::async_trait]
impl AccountCache for AtomicCache {
    type EA = io::Error;

    async fn load_account(
        &self,
        contact: &[String],
        directory: &str,
    ) -> io::Result<Option<Vec<u8>>> {
        // rustls-acme loads the certificate before the account. Restore service
        // immediately, but do not start an order until the persisted deadline.
        if let Some((deadline, recheck)) = &self.ordering {
            // If startup needs a new order anyway, it satisfies any early recheck.
            recheck.active();
            tokio::time::sleep_until(*deadline).await;
        }
        Self::read(self.entry("account", contact, directory)).await
    }

    async fn store_account(
        &self,
        contact: &[String],
        directory: &str,
        bytes: &[u8],
    ) -> io::Result<()> {
        self.write(self.entry("account", contact, directory), bytes)
            .await
    }
}

#[async_trait::async_trait]
impl CertCache for AtomicCache {
    type EC = io::Error;

    async fn load_cert(&self, domains: &[String], directory: &str) -> io::Result<Option<Vec<u8>>> {
        if self.restore {
            Self::read(self.entry("cert", domains, directory)).await
        } else {
            Ok(None)
        }
    }

    async fn store_cert(
        &self,
        domains: &[String],
        directory: &str,
        bytes: &[u8],
    ) -> io::Result<()> {
        self.write(self.entry("cert", domains, directory), bytes)
            .await
    }
}

fn certificate_times(pem: &[u8]) -> Option<(i64, i64)> {
    let der = CertificateDer::from_pem_slice(pem).ok()?;
    let (_, cert) = x509_parser::parse_x509_certificate(&der).ok()?;
    let not_after = cert.validity().not_after.timestamp();
    let not_before = cert.validity().not_before.timestamp();
    // Match rustls-acme: renew two thirds of the way through the certificate lifetime.
    Some((not_after, not_after - (not_after - not_before) / 3))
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
pub(super) mod tests {
    use super::*;

    #[test]
    fn recheck_remaining_reports_wait_without_waking() {
        let recheck = Recheck::new(Instant::now() + Duration::from_secs(30));
        let wake = recheck.idle(Duration::ZERO);
        let wait = recheck.remaining();
        assert!(wait > Duration::from_secs(25) && wait <= Duration::from_secs(30));
        // Reading the wait must leave the idle worker asleep.
        let mut wake = wake;
        assert!(wake.try_recv().is_err());
        assert!(matches!(recheck.0.lock().unwrap().phase, Phase::Idle(_)));
    }
    use axum::Router;
    use std::{env, time::Duration};
    use tokio::time::timeout;

    type WriteGate = (oneshot::Sender<PathBuf>, oneshot::Receiver<()>);

    pub(in crate::services::sharing) struct CacheWritePause(Mutex<Option<WriteGate>>);

    impl CacheWritePause {
        pub(in crate::services::sharing) fn new(
        ) -> (Arc<Self>, oneshot::Receiver<PathBuf>, oneshot::Sender<()>) {
            let (entered, writing) = oneshot::channel();
            let (release, resume) = oneshot::channel();
            (
                Arc::new(Self(Mutex::new(Some((entered, resume))))),
                writing,
                release,
            )
        }

        pub(super) fn before_write(&self, path: &Path) {
            let pause = self.0.lock().unwrap().take();
            if let Some((entered, resume)) = pause {
                let _ = entered.send(path.to_owned());
                let _ = resume.blocking_recv();
            }
        }
    }

    #[tokio::test]
    async fn recheck_before_cache_restore_wakes_renewal() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("acme");
        let ca = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let directory =
            Url::parse(&format!("https://{}/directory", ca.local_addr().unwrap())).unwrap();
        let domain = "sharing.example.test";
        seed_cached_cert(&cache, &directory, domain).await;
        let now = Instant::now();
        let recheck = Arc::new(Recheck::new(now));
        let handle = Handle::new();
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let (tx, mut events) = mpsc::channel(4);
        let listener = serve_https_listener(
            domain.into(),
            cache,
            directory,
            Listener {
                socket,
                handle: handle.clone(),
                start_after: now,
                order_after: now,
                failures: 0,
                check_now: false,
                recheck: recheck.clone(),
                cache_write_pause: None,
            },
            Router::new(),
            tx,
        );

        // Runtime publishes the recheck handle before the listener task can poll the cache.
        recheck.request().unwrap();
        let worker = tokio::spawn(listener);
        assert!(matches!(
            timeout(Duration::from_secs(3), events.recv())
                .await
                .unwrap(),
            Some(CertEvent::Restored { .. })
        ));
        let connection = timeout(Duration::from_secs(3), ca.accept()).await;
        handle.shutdown();
        worker.await.unwrap().unwrap();
        assert!(
            connection.is_ok(),
            "the request was lost during cache restore"
        );
    }

    pub(in crate::services::sharing) async fn seed_cached_cert(
        cache: &Path,
        directory: &Url,
        domain: &str,
    ) -> String {
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(cache).unwrap();
        let rcgen::CertifiedKey { cert, key_pair } =
            rcgen::generate_simple_self_signed(vec![domain.to_owned()]).unwrap();
        let pem = format!("{}\n{}", key_pair.serialize_pem(), cert.pem());
        AtomicCache::new(cache.to_owned())
            .store_cert(&[domain.to_owned()], directory.as_str(), pem.as_bytes())
            .await
            .unwrap();
        cert.pem()
    }

    pub(super) fn pebble_client_config(
        directory: &Url,
    ) -> anyhow::Result<Option<Arc<rustls::ClientConfig>>> {
        if env::var("PEBBLE_DIRECTORY").as_deref() != Ok(directory.as_str())
            || directory.host_str() != Some("127.0.0.1")
        {
            return Ok(None);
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
        Ok(Some(Arc::new(client)))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_public_acme_cache_before_listening() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("acme");
        std::fs::create_dir(&cache).unwrap();
        std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o755)).unwrap();
        let handle = Handle::new();
        let (tx, _rx) = mpsc::channel(1);
        let serve = serve_https(
            "sharing.example.test".into(),
            cache,
            Url::parse("https://127.0.0.1/directory").unwrap(),
            ([127, 0, 0, 1], 0).into(),
            Router::new(),
            handle.clone(),
            tx,
        );
        tokio::select! {
            result = serve => assert!(result.is_err()),
            _ = handle.listening() => panic!("listener started with a publicly readable cache"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cache_replaces_entries_without_overwriting_the_old_files() {
        let dir = tempfile::tempdir().unwrap();
        let cache = AtomicCache::new(dir.path().to_owned());
        let snapshots = tempfile::tempdir().unwrap();
        let domains = ["sharing.example.test".to_owned()];
        let directory = "https://127.0.0.1/directory";
        cache
            .store_account(&[], directory, b"old account")
            .await
            .unwrap();
        cache
            .store_cert(&domains, directory, b"old cert")
            .await
            .unwrap();
        let mut old_files = Vec::new();
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let entry = entry.unwrap();
            let snapshot = snapshots.path().join(entry.file_name());
            std::fs::hard_link(entry.path(), &snapshot).unwrap();
            old_files.push((snapshot, std::fs::read(entry.path()).unwrap()));
        }
        assert_eq!(old_files.len(), 2);

        cache
            .store_account(&[], directory, b"new account")
            .await
            .unwrap();
        cache
            .store_cert(&domains, directory, b"new cert")
            .await
            .unwrap();
        assert_eq!(
            cache.load_account(&[], directory).await.unwrap().unwrap(),
            b"new account"
        );
        assert_eq!(
            cache.load_cert(&domains, directory).await.unwrap().unwrap(),
            b"new cert"
        );
        for (snapshot, original) in old_files {
            assert_eq!(std::fs::read(snapshot).unwrap(), original);
        }
    }

    #[tokio::test]
    async fn failed_orders_keep_retrying_at_the_six_hour_cap() {
        // Close each API connection immediately: no real CA and no upstream retry variability.
        let ca = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let directory =
            Url::parse(&format!("https://{}/directory", ca.local_addr().unwrap())).unwrap();
        let (attempts, mut connections) = mpsc::unbounded_channel();
        let ca_task = tokio::spawn(async move {
            while let Ok((connection, _)) = ca.accept().await {
                attempts.send(()).unwrap();
                drop(connection);
            }
        });
        let cache = tempfile::tempdir().unwrap();
        let handle = Handle::new();
        let (tx, mut rx) = mpsc::channel(1);
        let server = tokio::spawn(serve_https(
            "sharing.example.test".into(),
            cache.path().join("acme"),
            directory,
            ([127, 0, 0, 1], 0).into(),
            Router::new(),
            handle.clone(),
            tx,
        ));
        assert!(matches!(
            timeout(Duration::from_secs(5), rx.recv()).await.unwrap(),
            Some(CertEvent::Failed { .. })
        ));

        connections.try_recv().unwrap();
        tokio::time::pause();
        for (index, minutes) in [15, 30, 60, 120, 240]
            .into_iter()
            .chain([360; 12])
            .enumerate()
        {
            // The timer wheel rounds deadlines up to the next millisecond.
            tokio::time::advance(Duration::from_secs(minutes * 60 - 1)).await;
            let quiet_until = std::time::Instant::now() + Duration::from_millis(20);
            while std::time::Instant::now() < quiet_until {
                assert!(
                    matches!(
                        connections.try_recv(),
                        Err(mpsc::error::TryRecvError::Empty)
                    ),
                    "retry {} connected before its deadline",
                    index + 1
                );
                tokio::task::yield_now().await;
            }
            tokio::time::advance(Duration::from_millis(1001)).await;
            // Keep virtual time fixed while waiting for the real loopback I/O.
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                match rx.try_recv() {
                    Ok(CertEvent::Failed { .. }) => break,
                    Err(mpsc::error::TryRecvError::Empty) => (),
                    event => panic!("unexpected event: {event:?}"),
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "retry {} did not start at the scheduled deadline",
                    index + 1
                );
                tokio::task::yield_now().await;
            }
            connections.try_recv().unwrap();
        }
        tokio::time::resume();
        handle.shutdown();
        server.await.unwrap().unwrap();
        ca_task.abort();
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
        let origin = format!("https://{domain}/");
        let state = crate::services::sharing::runtime::tests::fixture(
            cache.path(),
            "127.0.0.1:0",
            Some(&origin),
        )
        .await;
        let show = crate::db::shows::create(
            &state.pool,
            crate::db::shows::NewShow {
                title: "Podcast thử nghiệm Pebble".into(),
                description: "Đăng ký qua HTTPS".into(),
                owner_name: "Tube2Pod".into(),
                owner_email: "podcast@example.test".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let cover = cache.path().join("cover.jpg");
        std::fs::write(&cover, b"test cover").unwrap();
        crate::db::shows::set_cover(&state.pool, show.id, cover.to_str().unwrap(), false, false)
            .await
            .unwrap();
        let show = crate::db::shows::set_feed_enabled(&state.pool, show.id, true)
            .await
            .unwrap();
        let feed = format!("/feed/{}.xml", show.feed_token);
        let mut first_cert = None;

        let cache_dir = cache.path().join("acme");
        for (run, limit) in [
            Duration::from_secs(60),
            Duration::from_secs(2),
            Duration::from_secs(60),
        ]
        .into_iter()
        .enumerate()
        {
            if run == 2 {
                // Keep the account and its valid authorization, but force another order.
                for entry in std::fs::read_dir(&cache_dir).unwrap() {
                    let entry = entry.unwrap();
                    if entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("cached_cert_")
                    {
                        std::fs::remove_file(entry.path()).unwrap();
                    }
                }
            }
            // In the reuse run, nothing is listening on Pebble's validation port.
            let addr = if run == 2 {
                SocketAddr::from(([127, 0, 0, 1], 0))
            } else {
                addr
            };
            let handle = axum_server::Handle::new();
            let (tx, mut rx) = mpsc::channel(4);
            let socket = TcpListener::bind(addr).unwrap();
            socket.set_nonblocking(true).unwrap();
            let start_after = Instant::now();
            let recheck = Arc::new(Recheck::new(start_after));
            let mut server = tokio::spawn(serve_https_listener(
                domain.clone(),
                cache_dir.clone(),
                directory.clone(),
                Listener {
                    socket,
                    handle: handle.clone(),
                    start_after,
                    order_after: start_after,
                    failures: 0,
                    check_now: false,
                    recheck: recheck.clone(),
                    cache_write_pause: None,
                },
                super::super::runtime::sharing_router(state.clone(), domain.clone()),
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
            let not_after = match (run, event) {
                (
                    0,
                    CertEvent::Issued {
                        not_after,
                        fresh_validation: true,
                        ..
                    },
                )
                | (1, CertEvent::Restored { not_after, .. })
                | (
                    2,
                    CertEvent::Issued {
                        not_after,
                        fresh_validation: false,
                        ..
                    },
                ) => not_after,
                (_, event) => panic!("unexpected certificate source in run {run}: {event:?}"),
            };
            // No Runtime consumes these events. TLS must already enforce the
            // cooldown even while issuance metadata is still unrecorded.
            if run != 1 {
                for _ in 0..2 {
                    let Err(wait) = recheck.request() else {
                        panic!("TLS accepted a manual wake after issuance in run {run}");
                    };
                    assert!(wait > Duration::from_secs(86_390));
                }
            }
            let listening = timeout(Duration::from_secs(2), handle.listening())
                .await
                .unwrap()
                .unwrap();
            let addr = if run == 2 {
                listening
            } else {
                assert_eq!(listening, addr);
                addr
            };
            let port = addr.port();
            assert!(not_after > chrono::Utc::now().timestamp());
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
            let get = |path: &str| {
                client
                    .get(format!("https://{domain}:{port}{path}"))
                    .header(reqwest::header::HOST, &domain)
            };
            let response = get("/healthz")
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
            let rss = get(&feed).send().await.unwrap().error_for_status().unwrap();
            assert_eq!(
                rss.headers()[reqwest::header::CONTENT_TYPE],
                "application/rss+xml; charset=utf-8"
            );
            let xml = rss.text().await.unwrap();
            assert!(xml.contains("<rss "));
            assert!(xml.contains("<title>Podcast thử nghiệm Pebble</title>"));
            assert!(xml.contains(&format!("https://{domain}{feed}")));
            for path in [
                "/settings",
                "/shows",
                "/uninstall",
                "/api/queue",
                "/v1/shows",
                "/connection",
            ] {
                assert_eq!(get(path).send().await.unwrap().status(), 404, "{path}");
            }
            let (_, leaf) = x509_parser::parse_x509_certificate(&peer_cert).unwrap();
            assert_eq!(not_after, leaf.validity().not_after.timestamp());
            if run == 1 {
                let (first_peer, first_expiry) = first_cert.as_ref().unwrap();
                assert_eq!(
                    &peer_cert, first_peer,
                    "restart must serve the cached certificate"
                );
                assert_eq!(not_after, *first_expiry);
            } else if run == 0 {
                first_cert = Some((peer_cert, not_after));
            } else {
                assert_ne!(peer_cert, first_cert.as_ref().unwrap().0);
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
