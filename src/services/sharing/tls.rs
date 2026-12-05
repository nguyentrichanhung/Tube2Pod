use std::{
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, RwLock,
    },
    time::Duration,
};

use axum_server::{tls_rustls::RustlsConfig, Handle};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use sha2::{Digest, Sha256};
use tokio::{
    sync::{mpsc, oneshot},
    task::AbortHandle,
    time::Instant,
};
use url::Url;

use super::acme::{self, ChallengeSlot};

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
    ip: Ipv4Addr,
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
        ip,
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
    ip: Ipv4Addr,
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

    #[cfg(test)]
    let test_root = cache_write_pause
        .as_ref()
        .map(|pause| pause.ca_root.clone())
        .or_else(|| tests::pebble_root(&directory));
    let cache = AtomicCache {
        path: cache_dir,
        writes: Default::default(),
        #[cfg(test)]
        write_pause: cache_write_pause,
    };
    let writes = cache.writes.clone();
    let resolver = Arc::new(IpResolver {
        ip,
        challenge: ChallengeSlot::default(),
        deployed: RwLock::new(None),
        challenge_seen: AtomicBool::new(false),
    });
    let mut tls = rustls::ServerConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_cert_resolver(resolver.clone());
    tls.alpn_protocols = [ACME_ALPN, b"h2", b"http/1.1"].map(Vec::from).into();

    let server = axum_server::from_tcp_rustls(socket, RustlsConfig::from_config(Arc::new(tls)))?
        .handle(handle.clone());
    let poller = tokio::spawn(async move {
        if handle.listening().await.is_none() {
            return;
        }
        let cert_path = cache.entry("cert", &[ip.to_string()], directory.as_str());
        let mut restoring = true;
        let mut next = AtomicCache::read(cert_path.clone())
            .await
            .map_err(|_| cache_failure())
            .and_then(|pem| {
                pem.map(|pem| {
                    parse_certificate(&pem).ok_or_else(|| {
                        CertFailure::Other("Không đọc được chứng chỉ HTTPS đã lưu.".into())
                    })
                })
                .transpose()
            });
        loop {
            match next {
                Ok(Some((key, (not_after, renew_at)))) => {
                    *resolver.deployed.write().unwrap() = Some(key);
                    let now = Instant::now();
                    let now_ts = chrono::Utc::now().timestamp();
                    let due = if restoring && (check_now || failures > 0 || start_after > now) {
                        start_after
                    } else {
                        now + Duration::from_secs(renew_at.saturating_sub(now_ts).max(0) as u64)
                    };
                    let renew_at = now_ts + due.saturating_duration_since(now).as_secs() as i64;
                    let (event, manual_wait) = if restoring {
                        (
                            CertEvent::Restored {
                                not_after,
                                renew_at,
                            },
                            Duration::ZERO,
                        )
                    } else {
                        failures = 0;
                        (
                            CertEvent::Issued {
                                not_after,
                                renew_at,
                                fresh_validation: resolver
                                    .challenge_seen
                                    .swap(false, Ordering::Relaxed),
                            },
                            manual_cooldown(now_ts, not_after),
                        )
                    };
                    // Install the manual gate before publishing issuance. Scheduled renewal
                    // keeps its own deadline even if the manual cooldown is still in force.
                    let wake = recheck.idle(manual_wait);
                    if events.send(event).await.is_err() {
                        return;
                    }
                    tokio::select! {
                        _ = tokio::time::sleep_until(due.max(start_after)) => {},
                        _ = wake => {},
                    }
                }
                Ok(None) => {
                    recheck.active();
                    tokio::time::sleep_until(order_after).await;
                }
                Err(kind) => {
                    resolver.challenge_seen.store(false, Ordering::Relaxed);
                    failures = failures.saturating_add(1);
                    let deadline = Instant::now() + retry_delay(failures);
                    recheck.backoff(deadline);
                    if events.send(CertEvent::Failed { kind }).await.is_err() {
                        return;
                    }
                    tokio::time::sleep_until(deadline.max(if restoring {
                        order_after
                    } else {
                        start_after
                    }))
                    .await;
                }
            }
            restoring = false;
            recheck.active();
            next = issue_certificate(
                &resolver,
                &cache,
                &cert_path,
                &directory,
                #[cfg(test)]
                test_root.as_deref(),
            )
            .await
            .map(Some);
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

const ACME_ALPN: &[u8] = b"acme-tls/1";

#[derive(Debug, PartialEq, Eq)]
enum Pick {
    Deployed,
    Challenge,
    Reject,
}

fn pick(sni: Option<&str>, acme_alpn: bool, ip: Ipv4Addr) -> Pick {
    match (sni, acme_alpn) {
        (Some(name), true) if name == acme::reverse_name(ip) => Pick::Challenge,
        (None, false) => Pick::Deployed,
        (Some(name), false) if name.parse() == Ok(ip) => Pick::Deployed,
        _ => Pick::Reject,
    }
}

#[derive(Debug)]
struct IpResolver {
    ip: Ipv4Addr,
    challenge: ChallengeSlot,
    deployed: RwLock<Option<Arc<CertifiedKey>>>,
    challenge_seen: AtomicBool,
}

impl ResolvesServerCert for IpResolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let sni = hello.server_name();
        let acme_alpn = hello.alpn().into_iter().flatten().any(|p| p == ACME_ALPN);
        match pick(sni, acme_alpn, self.ip) {
            Pick::Deployed => self.deployed.read().unwrap().clone(),
            Pick::Challenge => self.challenge.get(sni?, || {
                self.challenge_seen.store(true, Ordering::Relaxed);
            }),
            Pick::Reject => None,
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
    writes: Arc<tokio::sync::Mutex<()>>,
    #[cfg(test)]
    write_pause: Option<Arc<tests::CacheWritePause>>,
}

impl AtomicCache {
    #[cfg(test)]
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            writes: Default::default(),
            #[cfg(test)]
            write_pause: None,
        }
    }

    fn entry(&self, kind: &str, names: &[String], directory: &str) -> PathBuf {
        self.path
            .join(format!("cached_{kind}_{}", cache_id(names, directory)))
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

pub(super) fn cache_id(names: &[String], directory: &str) -> String {
    let mut hash = Sha256::new();
    for name in names {
        hash.update(name.as_bytes());
        hash.update([0]);
    }
    hash.update(directory.as_bytes());
    URL_SAFE_NO_PAD.encode(hash.finalize())
}

type ParsedCertificate = (Arc<CertifiedKey>, (i64, i64));

fn parse_certificate(pem: &[u8]) -> Option<ParsedCertificate> {
    let times = certificate_times(pem)?;
    let chain = CertificateDer::pem_slice_iter(pem)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let key = PrivateKeyDer::from_pem_slice(pem).ok()?;
    let key = CertifiedKey::from_der(chain, key, &rustls::crypto::ring::default_provider()).ok()?;
    Some((Arc::new(key), times))
}

fn cache_failure() -> CertFailure {
    CertFailure::Other("Không đọc hoặc lưu được thông tin chứng chỉ HTTPS.".into())
}

async fn issue_certificate(
    resolver: &IpResolver,
    cache: &AtomicCache,
    cert_path: &Path,
    directory: &Url,
    #[cfg(test)] root: Option<&Path>,
) -> Result<ParsedCertificate, CertFailure> {
    // instant-acme's default client requires HTTPS and can panic building file:// requests.
    if directory.scheme() != "https" {
        return Err(CertFailure::Other(
            "Địa chỉ máy chủ ACME phải dùng HTTPS.".into(),
        ));
    }
    let path = cache.entry("account", &[], directory.as_str());
    let saved = AtomicCache::read(path.clone())
        .await
        .map_err(|_| cache_failure())?;
    let (account, credentials) = acme::account(
        directory,
        saved.as_deref(),
        #[cfg(test)]
        root,
    )
    .await
    .map_err(|error| {
        error
            .downcast_ref()
            .map(acme::classify)
            .unwrap_or_else(|| CertFailure::Other("Không cấp được chứng chỉ HTTPS.".into()))
    })?;
    if let Some(credentials) = credentials {
        cache
            .write(path, &credentials)
            .await
            .map_err(|_| cache_failure())?;
    }
    let pem = acme::order(&account, resolver.ip, &resolver.challenge).await?;
    let cert = parse_certificate(pem.as_bytes())
        .ok_or_else(|| CertFailure::Other("Không đọc được chứng chỉ HTTPS mới.".into()))?;
    cache
        .write(cert_path.to_owned(), pem.as_bytes())
        .await
        .map_err(|_| cache_failure())?;
    Ok(cert)
}

fn certificate_times(pem: &[u8]) -> Option<(i64, i64)> {
    let der = CertificateDer::from_pem_slice(pem).ok()?;
    let (_, cert) = x509_parser::parse_x509_certificate(&der).ok()?;
    let not_after = cert.validity().not_after.timestamp();
    let not_before = cert.validity().not_before.timestamp();
    // Renew two thirds of the way through the certificate lifetime.
    Some((not_after, not_after - (not_after - not_before) / 3))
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
    use std::env;
    use tokio::time::timeout;

    type WriteGate = (oneshot::Sender<PathBuf>, oneshot::Receiver<()>);

    pub(in crate::services::sharing) struct CacheWritePause {
        gate: Mutex<Option<WriteGate>>,
        pub(super) ca_root: PathBuf,
    }

    impl CacheWritePause {
        pub(in crate::services::sharing) fn new(
            ca_root: PathBuf,
        ) -> (Arc<Self>, oneshot::Receiver<PathBuf>, oneshot::Sender<()>) {
            let (entered, writing) = oneshot::channel();
            let (release, resume) = oneshot::channel();
            (
                Arc::new(Self {
                    gate: Mutex::new(Some((entered, resume))),
                    ca_root,
                }),
                writing,
                release,
            )
        }

        pub(super) fn before_write(&self, path: &Path) {
            let pause = self.gate.lock().unwrap().take();
            if let Some((entered, resume)) = pause {
                let _ = entered.send(path.to_owned());
                let _ = resume.blocking_recv();
            }
        }
    }

    #[test]
    fn pick_serves_ip_certificate_without_sni() {
        let ip = Ipv4Addr::new(1, 2, 3, 4);
        for (sni, acme_alpn, expected) in [
            (None, false, Pick::Deployed),
            (Some("1.2.3.4"), false, Pick::Deployed),
            (Some("4.3.2.1.in-addr.arpa"), true, Pick::Challenge),
            (Some("4.3.2.1.in-addr.arpa"), false, Pick::Reject),
            (Some("example.com"), false, Pick::Reject),
            (None, true, Pick::Reject),
        ] {
            assert_eq!(pick(sni, acme_alpn, ip), expected);
        }
    }

    #[tokio::test]
    async fn expired_cached_certificate_orders_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("acme");
        let directory = Url::parse("file:///directory").unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["127.0.0.1".into()]).unwrap();
        params.not_before = rcgen::date_time_ymd(2000, 1, 1);
        params.not_after = rcgen::date_time_ymd(2000, 1, 2);
        seed_cached_cert_with_params(&cache, &directory, "127.0.0.1", params).await;
        let handle = Handle::new();
        let (tx, mut rx) = mpsc::channel(4);
        let server = tokio::spawn(serve_https(
            Ipv4Addr::LOCALHOST,
            cache,
            directory,
            (Ipv4Addr::LOCALHOST, 0).into(),
            Router::new(),
            handle.clone(),
            tx,
        ));
        assert!(matches!(
            timeout(Duration::from_secs(3), rx.recv()).await.unwrap(),
            Some(CertEvent::Restored { not_after, .. }) if not_after < chrono::Utc::now().timestamp()
        ));
        assert!(matches!(
            timeout(Duration::from_secs(3), rx.recv()).await.unwrap(),
            Some(CertEvent::Failed { .. })
        ));
        handle.shutdown();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn cached_certificate_for_ip_is_reused_after_returning_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("acme");
        let ca = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let directory =
            Url::parse(&format!("https://{}/directory", ca.local_addr().unwrap())).unwrap();
        seed_cached_cert(&cache, &directory, "127.0.0.1").await;
        let handle = Handle::new();
        let (tx, mut rx) = mpsc::channel(4);
        let server = tokio::spawn(serve_https(
            Ipv4Addr::LOCALHOST,
            cache,
            directory,
            (Ipv4Addr::LOCALHOST, 0).into(),
            Router::new(),
            handle.clone(),
            tx,
        ));
        assert!(matches!(
            timeout(Duration::from_secs(3), rx.recv()).await.unwrap(),
            Some(CertEvent::Restored { not_after, renew_at })
                if renew_at > chrono::Utc::now().timestamp() && renew_at < not_after
        ));
        assert!(timeout(Duration::from_millis(100), ca.accept())
            .await
            .is_err());
        handle.shutdown();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn recheck_before_cache_restore_wakes_renewal() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("acme");
        let ca = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let directory =
            Url::parse(&format!("https://{}/directory", ca.local_addr().unwrap())).unwrap();
        seed_cached_cert(&cache, &directory, "127.0.0.1").await;
        let now = Instant::now();
        let recheck = Arc::new(Recheck::new(now));
        let handle = Handle::new();
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let (tx, mut events) = mpsc::channel(4);
        let listener = serve_https_listener(
            Ipv4Addr::LOCALHOST,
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
        identifier: &str,
    ) -> String {
        seed_cached_cert_with_params(
            cache,
            directory,
            identifier,
            rcgen::CertificateParams::new(vec![identifier.to_owned()]).unwrap(),
        )
        .await
    }

    async fn seed_cached_cert_with_params(
        cache: &Path,
        directory: &Url,
        identifier: &str,
        params: rcgen::CertificateParams,
    ) -> String {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(cache).unwrap();
        let key_pair = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key_pair).unwrap();
        let pem = format!("{}\n{}", key_pair.serialize_pem(), cert.pem());
        let cache = AtomicCache::new(cache.to_owned());
        cache
            .write(
                cache.entry("cert", &[identifier.to_owned()], directory.as_str()),
                pem.as_bytes(),
            )
            .await
            .unwrap();
        cert.pem()
    }

    pub(super) fn pebble_root(directory: &Url) -> Option<PathBuf> {
        if env::var("PEBBLE_DIRECTORY").as_deref() != Ok(directory.as_str())
            || directory.host_str() != Some("127.0.0.1")
        {
            return None;
        }
        Some(PathBuf::from(
            env::var_os("PEBBLE_API_CA").expect("set PEBBLE_API_CA for the Pebble test"),
        ))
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
            Ipv4Addr::LOCALHOST,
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
        let directory = "https://127.0.0.1/directory";
        let account = cache.entry("account", &[], directory);
        let cert = cache.entry("cert", &["127.0.0.1".to_owned()], directory);
        cache.write(account.clone(), b"old account").await.unwrap();
        cache.write(cert.clone(), b"old cert").await.unwrap();
        let mut old_files = Vec::new();
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let entry = entry.unwrap();
            let snapshot = snapshots.path().join(entry.file_name());
            std::fs::hard_link(entry.path(), &snapshot).unwrap();
            old_files.push((snapshot, std::fs::read(entry.path()).unwrap()));
        }
        assert_eq!(old_files.len(), 2);

        cache.write(account.clone(), b"new account").await.unwrap();
        cache.write(cert.clone(), b"new cert").await.unwrap();
        assert_eq!(
            AtomicCache::read(account).await.unwrap().unwrap(),
            b"new account"
        );
        assert_eq!(AtomicCache::read(cert).await.unwrap().unwrap(), b"new cert");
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
            Ipv4Addr::LOCALHOST,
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

    #[test]
    fn explicitly_selected_pebble_requires_setup() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "services::sharing::tls::tests::acme_issues_certificate_with_pebble",
            ])
            .env_remove("PEBBLE_DIRECTORY")
            .env_remove("PEBBLE_IP")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !output.status.success(),
            "Pebble silently passed with no setup: {stdout}"
        );
        assert!(stdout.contains("tests/support/pebble.md"), "{stdout}");
    }

    #[tokio::test]
    #[ignore = "requires local Pebble; see tests/support/pebble.md"]
    async fn acme_issues_certificate_with_pebble() {
        let required = |name| {
            env::var(name).unwrap_or_else(|_| {
                panic!("Set {name} before running the Pebble test; see tests/support/pebble.md")
            })
        };
        let directory = Url::parse(&required("PEBBLE_DIRECTORY")).unwrap();
        let ip = required("PEBBLE_IP");
        assert!(
            env::var_os("PEBBLE_API_CA").is_some(),
            "Set PEBBLE_API_CA; see tests/support/pebble.md"
        );
        let issued_ca = env::var_os("PEBBLE_ISSUED_CA")
            .expect("Set PEBBLE_ISSUED_CA; see tests/support/pebble.md");
        assert_eq!(directory.scheme(), "https");
        assert_eq!(directory.host_str(), Some("127.0.0.1"));
        let port: u16 = required("PEBBLE_TLS_PORT").parse().unwrap();
        assert_ne!(
            port, 0,
            "Pebble must know the randomly allocated validation port"
        );
        let ip: Ipv4Addr = ip.parse().unwrap();
        assert_eq!(ip, Ipv4Addr::LOCALHOST);
        let addr = SocketAddr::from((ip, port));
        let cache = tempfile::tempdir().unwrap();
        let origin = format!("https://{ip}/");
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
                ip,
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
                super::super::runtime::sharing_router(state.clone(), ip),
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
            let issued_ca = std::fs::read(&issued_ca).unwrap();
            let client = reqwest::Client::builder()
                .no_proxy()
                .tls_built_in_root_certs(false)
                .add_root_certificate(reqwest::Certificate::from_pem(&issued_ca).unwrap())
                .tls_info(true)
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            let get = |path: &str| {
                client
                    .get(format!("https://{ip}:{port}{path}"))
                    .header(reqwest::header::HOST, ip.to_string())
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
            assert!(xml.contains(&format!("https://{ip}{feed}")));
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
            let san = leaf.subject_alternative_name().unwrap().unwrap();
            assert_eq!(
                san.value.general_names,
                [x509_parser::extensions::GeneralName::IPAddress(
                    &ip.octets()
                )]
            );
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
