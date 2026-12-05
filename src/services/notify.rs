use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN},
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::{
    fs,
    io::{self, BufReader},
    path::{Path, PathBuf},
};
use url::Url;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
#[cfg(windows)]
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
};

// Order channel provisioning and each authorized POST against owner revocation.
pub(crate) static DEVICE_CHANNEL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub topic: String,
    #[serde(with = "key_base64")]
    pub key: [u8; 32],
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payload {
    pub v: u8,
    pub rev: u64,
    pub origin: String,
    pub issued_at: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Delivered,
    NoDevices,
    Failed(String),
}

fn valid_device_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[allow(
    dead_code,
    reason = "device channel API is used by the mobile integration"
)]
fn channel_path(data_dir: &Path, device_id: &str) -> io::Result<PathBuf> {
    if !valid_device_id(device_id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid device ID",
        ));
    }
    Ok(data_dir.join("notify").join(format!("{device_id}.json")))
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return true;
    }
    metadata.file_type().is_symlink()
}

fn check_private_dir(dir: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid notify directory",
        ));
    }
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o7777 != 0o700 {
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(dir)?
            .set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn check_regular_file(metadata: &fs::Metadata) -> io::Result<()> {
    if !metadata.is_file() || is_link(metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid notify channel file",
        ));
    }
    #[cfg(unix)]
    if metadata.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "linked notify channel file",
        ));
    }
    Ok(())
}

fn no_follow_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    options
}

fn check_open_file(file: &fs::File) -> io::Result<()> {
    check_regular_file(&file.metadata()?)?;
    #[cfg(windows)]
    {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the file handle is live and the output buffer has the required type.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.nNumberOfLinks != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "linked notify channel file",
            ));
        }
    }
    Ok(())
}

fn read_channel(path: &Path) -> io::Result<Channel> {
    check_regular_file(&fs::symlink_metadata(path)?)?;
    let file = no_follow_options().read(true).open(path)?;
    check_open_file(&file)?;
    #[cfg(unix)]
    if file.metadata()?.permissions().mode() & 0o7777 != 0o600 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "notify channel file must have mode 0600",
        ));
    }
    let channel: Channel = serde_json::from_reader(BufReader::new(file))?;
    if !channel
        .topic
        .strip_prefix("t2p-")
        .is_some_and(|suffix| suffix.len() == 22 && URL_SAFE_NO_PAD.decode(suffix).is_ok())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid notify topic",
        ));
    }
    Ok(channel)
}

fn existing_channel(path: &Path) -> io::Result<Option<Channel>> {
    match read_channel(path) {
        Ok(channel) => Ok(Some(channel)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[allow(
    dead_code,
    reason = "device channel API is used by the mobile integration"
)]
fn lock_creation(dir: &Path) -> io::Result<fs::File> {
    // Keep the lock file across calls; unlinking it could split writers across two locks.
    let mut options = no_follow_options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    options.mode(0o600);
    let lock = options.open(dir.join(".create.lock"))?;
    check_open_file(&lock)?;
    fs2::FileExt::lock_exclusive(&lock)?;
    Ok(lock)
}

#[allow(
    dead_code,
    reason = "device channel API is used by the mobile integration"
)]
pub fn channel_for(data_dir: &Path, device_id: &str) -> io::Result<Channel> {
    let path = channel_path(data_dir, device_id)?;
    let dir = path.parent().expect("channel file is under notify");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir)?;
    check_private_dir(dir)?;
    if let Some(channel) = existing_channel(&path)? {
        return Ok(channel);
    }
    let _creation_lock = lock_creation(dir)?;
    if let Some(channel) = existing_channel(&path)? {
        return Ok(channel);
    }

    let channel = Channel {
        topic: format!("t2p-{}", URL_SAFE_NO_PAD.encode(random_bytes::<16>()?)),
        key: random_bytes()?,
    };
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    serde_json::to_writer(staged.as_file_mut(), &channel)?;
    staged.as_file().sync_all()?;
    // Writers are serialized, so installation can use rename without a hard-link fallback.
    staged.persist(&path).map_err(|error| error.error)?;
    Ok(channel)
}

#[allow(
    dead_code,
    reason = "device channel API is used by the mobile integration"
)]
pub fn remove_channel(data_dir: &Path, device_id: &str) -> io::Result<()> {
    let path = channel_path(data_dir, device_id)?;
    let result = check_private_dir(&data_dir.join("notify")).and_then(|()| {
        check_regular_file(&fs::symlink_metadata(&path)?)?;
        #[cfg(windows)]
        check_open_file(
            &no_follow_options()
                .access_mode(FILE_READ_ATTRIBUTES)
                .open(&path)?,
        )?;
        fs::remove_file(path)
    });
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn channel_ids(data_dir: &Path) -> io::Result<Vec<io::Result<String>>> {
    let dir = data_dir.join("notify");
    let entries = match check_private_dir(&dir).and_then(|()| fs::read_dir(dir)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    Ok(entries
        .filter_map(|entry| match entry {
            Ok(entry) => {
                let name = entry.file_name();
                let id = name.to_str()?.strip_suffix(".json")?;
                valid_device_id(id).then(|| Ok(id.to_owned()))
            }
            Err(error) => Some(Err(error)),
        })
        .collect())
}

#[cfg(test)]
pub fn channels(data_dir: &Path) -> io::Result<Vec<(String, Channel)>> {
    let mut result = Vec::new();
    for id in channel_ids(data_dir)? {
        let id = id?;
        if let Some(channel) = existing_channel(&channel_path(data_dir, &id)?)? {
            result.push((id, channel));
        }
    }
    Ok(result)
}

fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("could not obtain secure random bytes"))?;
    Ok(bytes)
}

impl Channel {
    fn aead_key(&self) -> LessSafeKey {
        LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &self.key).expect("32-byte AEAD key"))
    }
}

pub fn seal(channel: &Channel, payload: &Payload) -> String {
    let nonce = random_bytes::<NONCE_LEN>().expect("secure random notification nonce");
    let mut ciphertext = serde_json::to_vec(payload).expect("serializable notification payload");
    channel
        .aead_key()
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(channel.topic.as_bytes()),
            &mut ciphertext,
        )
        .expect("seal notification payload");
    let mut frame = Vec::with_capacity(nonce.len() + ciphertext.len());
    frame.extend_from_slice(&nonce);
    frame.extend_from_slice(&ciphertext);
    URL_SAFE_NO_PAD.encode(frame)
}

#[allow(
    dead_code,
    reason = "device channel API is used by the mobile integration"
)]
pub fn open(channel: &Channel, message: &str) -> Option<Payload> {
    let mut frame = URL_SAFE_NO_PAD.decode(message).ok()?;
    let (nonce, ciphertext) = frame.split_at_mut_checked(NONCE_LEN)?;
    let plaintext = channel
        .aead_key()
        .open_in_place(
            Nonce::try_assume_unique_for_key(nonce).ok()?,
            Aad::from(channel.topic.as_bytes()),
            ciphertext,
        )
        .ok()?;
    serde_json::from_slice(plaintext).ok()
}

/// Builds the dedicated ntfy client, overriding any redirect policy on the builder.
pub fn publisher_client(builder: reqwest::ClientBuilder) -> reqwest::Result<reqwest::Client> {
    builder.redirect(reqwest::redirect::Policy::none()).build()
}

/// Sends directly to each topic. `client` must be built by [`publisher_client`]:
/// reqwest configures redirects per client, not per request.
pub async fn publish(
    client: &reqwest::Client,
    ntfy: &Url,
    data_dir: &Path,
    pool: &SqlitePool,
    payload: &Payload,
) -> Delivery {
    let ids = match channel_ids(data_dir) {
        Ok(ids) => ids,
        Err(error) => return Delivery::Failed(format!("list notify channels: {}", error.kind())),
    };
    let mut failure = None;
    let mut delivered = false;
    for id in ids {
        let id = match id {
            Ok(id) => id,
            Err(error) => {
                failure.get_or_insert_with(|| format!("list notify channel: {}", error.kind()));
                continue;
            }
        };
        let _guard = DEVICE_CHANNEL_LOCK.lock().await;
        match crate::db::devices::is_active(pool, &id).await {
            Ok(true) => {}
            Ok(false) => {
                if let Err(error) = remove_channel(data_dir, &id) {
                    failure
                        .get_or_insert_with(|| format!("remove notify channel: {}", error.kind()));
                }
                continue;
            }
            Err(_) => {
                failure.get_or_insert_with(|| "could not check notify device authorization".into());
                continue;
            }
        }
        // Read the current channel only after authorizing the device under the send lock.
        let channel = match channel_path(data_dir, &id).and_then(|path| existing_channel(&path)) {
            Ok(Some(channel)) => channel,
            Ok(None) => continue,
            Err(error) => {
                failure.get_or_insert_with(|| format!("read notify channel: {}", error.kind()));
                continue;
            }
        };
        let mut url = ntfy.clone();
        match url.path_segments_mut() {
            Ok(mut path) => {
                path.pop_if_empty().push(&channel.topic);
            }
            Err(()) => return Delivery::Failed("invalid ntfy base URL".into()),
        }
        let error = match client
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(seal(&channel, payload))
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => {
                delivered = true;
                continue;
            }
            Ok(response) => format!("ntfy returned HTTP {}", response.status().as_u16()),
            // A reqwest error can include the URL, which contains the secret topic.
            Err(_) => "ntfy request failed".into(),
        };
        failure.get_or_insert(error);
    }
    match failure {
        Some(error) => Delivery::Failed(error),
        None if delivered => Delivery::Delivered,
        None => Delivery::NoDevices,
    }
}

mod key_base64 {
    use super::*;
    use serde::{de::Error as _, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(
        key: &[u8; 32],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&URL_SAFE_NO_PAD.encode(key))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<[u8; 32], D::Error> {
        let encoded = String::deserialize(deserializer)?;
        URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(D::Error::custom)?
            .try_into()
            .map_err(|_| D::Error::custom("expected 32-byte notification key"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Path as AxumPath, http::StatusCode, routing::post, Router};
    use std::sync::{Arc, Mutex};

    fn payload() -> Payload {
        Payload {
            v: 1,
            rev: 42,
            origin: "https://example.trycloudflare.com".into(),
            issued_at: 1_700_000_000,
        }
    }

    #[test]
    fn channel_is_created_once_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let first = channel_for(dir.path(), "phone").unwrap();
        assert!(channel_for(dir.path(), "phone").unwrap() == first);
        let topic = first.topic.strip_prefix("t2p-").unwrap();
        assert_eq!(topic.len(), 22);
        assert_eq!(URL_SAFE_NO_PAD.decode(topic).unwrap().len(), 16);
        let channel_file = dir.path().join("notify/phone.json");
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(&channel_file).unwrap()).unwrap();
        assert_eq!(json["topic"], first.topic);
        assert_eq!(json["key"], URL_SAFE_NO_PAD.encode(first.key));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(channel_file.parent().unwrap()), 0o700);
            assert_eq!(mode(&channel_file), 0o600);
        }
    }

    #[cfg(unix)]
    #[test]
    fn existing_notify_directory_is_made_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let notify = dir.path().join("notify");
        fs::create_dir(&notify).unwrap();
        fs::set_permissions(&notify, fs::Permissions::from_mode(0o755)).unwrap();
        channel_for(dir.path(), "phone").unwrap();
        assert_eq!(
            fs::metadata(notify).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn concurrent_creation_returns_the_same_channel() {
        let dir = tempfile::tempdir().unwrap();
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        channel_for(dir.path(), "phone").unwrap()
                    })
                })
                .collect();
            let channels: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
            let persisted = channel_for(dir.path(), "phone").unwrap();
            assert!(channels.iter().all(|channel| channel == &persisted));
        });
    }

    #[test]
    fn creation_waits_for_the_store_lock_before_installing() {
        use std::{sync::mpsc, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("notify");
        fs::create_dir(&store).unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(store.join(".create.lock"))
            .unwrap();
        fs2::FileExt::lock_exclusive(&lock).unwrap();
        let (started, start) = mpsc::channel();
        let (finished, finish) = mpsc::channel();
        let path = dir.path().to_owned();
        let worker = std::thread::spawn(move || {
            started.send(()).unwrap();
            finished.send(channel_for(&path, "phone")).unwrap();
        });
        start.recv().unwrap();
        let early = finish.recv_timeout(Duration::from_millis(250));
        let installed_while_locked = store.join("phone.json").exists();
        drop(lock);
        worker.join().unwrap();
        assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
        assert!(!installed_while_locked);
        let installed = finish.recv().unwrap().unwrap();
        assert!(channel_for(dir.path(), "phone").unwrap() == installed);
    }

    #[test]
    fn seal_open_roundtrip() {
        let channel = Channel {
            topic: "t2p-AAECAwQFBgcICQoLDA0ODw".into(),
            key: [1; 32],
        };
        let message = seal(&channel, &payload());
        assert_eq!(open(&channel, &message), Some(payload()));
        assert_ne!(message, seal(&channel, &payload()));
    }

    #[test]
    fn open_rejects_wrong_key_wrong_topic_and_garbage() {
        let channel = Channel {
            topic: "t2p-AAECAwQFBgcICQoLDA0ODw".into(),
            key: [1; 32],
        };
        let message = seal(&channel, &payload());
        assert_eq!(open(&channel, &message), Some(payload()));
        let mut wrong_key = channel.clone();
        wrong_key.key[0] ^= 1;
        let mut wrong_topic = channel.clone();
        wrong_topic.topic.push('x');
        assert_eq!(open(&wrong_key, &message), None);
        assert_eq!(open(&wrong_topic, &message), None);
        assert_eq!(open(&channel, "hello"), None);
    }

    #[test]
    fn opens_interoperability_vector() {
        #[derive(Deserialize)]
        struct Vector {
            #[serde(flatten)]
            channel: Channel,
            nonce: String,
            payload: Payload,
            message: String,
        }
        let vector: Vector =
            serde_json::from_str(include_str!("../../tests/support/notify_vector.json")).unwrap();
        assert!(vector.message.starts_with(&vector.nonce));
        assert_eq!(open(&vector.channel, &vector.message), Some(vector.payload));
    }

    #[test]
    fn revoked_device_channel_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let revoked = channel_for(dir.path(), "revoked").unwrap();
        let active = channel_for(dir.path(), "active").unwrap();
        assert_ne!(revoked.topic, active.topic);
        assert_ne!(revoked.key, active.key);
        assert_eq!(channels(dir.path()).unwrap().len(), 2);
        remove_channel(dir.path(), "revoked").unwrap();
        remove_channel(dir.path(), "revoked").unwrap();
        assert!(channels(dir.path()).unwrap() == vec![("active".into(), active)]);
    }

    #[test]
    fn device_id_cannot_escape_notify_directory() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.json");
        fs::write(&outside, b"keep me").unwrap();
        assert_eq!(
            channel_for(dir.path(), "../outside").err().unwrap().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            remove_channel(dir.path(), "../outside").unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(fs::read(outside).unwrap(), b"keep me");
    }

    #[cfg(unix)]
    #[test]
    fn linked_store_is_rejected_by_all_operations() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        channel_for(outside.path(), "phone").unwrap();
        let dir = tempfile::tempdir().unwrap();
        symlink(outside.path().join("notify"), dir.path().join("notify")).unwrap();
        assert!(channel_for(dir.path(), "phone").is_err());
        assert!(channels(dir.path()).is_err());
        assert!(remove_channel(dir.path(), "phone").is_err());
        assert!(outside.path().join("notify/phone.json").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn linked_channel_files_are_not_used_or_removed() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        channel_for(outside.path(), "phone").unwrap();
        let target = outside.path().join("notify/phone.json");
        let dir = tempfile::tempdir().unwrap();
        channel_for(dir.path(), "active").unwrap();
        let linked = dir.path().join("notify/linked.json");
        symlink(&target, &linked).unwrap();
        assert!(channel_for(dir.path(), "linked").is_err());
        assert!(channels(dir.path()).is_err());
        assert!(remove_channel(dir.path(), "linked").is_err());
        fs::remove_file(&linked).unwrap();
        fs::hard_link(&target, &linked).unwrap();
        assert!(channel_for(dir.path(), "linked").is_err());
        assert!(channels(dir.path()).is_err());
        assert!(remove_channel(dir.path(), "linked").is_err());
        assert!(target.is_file());
    }

    #[cfg(unix)]
    #[test]
    fn non_private_existing_channel_is_never_read() {
        let dir = tempfile::tempdir().unwrap();
        channel_for(dir.path(), "phone").unwrap();
        let path = dir.path().join("notify/phone.json");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(channel_for(dir.path(), "phone").is_err());
        assert!(channels(dir.path()).is_err());
        remove_channel(dir.path(), "phone").unwrap();
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn revocation_removes_unreadable_file_and_unblocks_fanout() {
        let dir = tempfile::tempdir().unwrap();
        channel_for(dir.path(), "revoked").unwrap();
        let active = channel_for(dir.path(), "active").unwrap();
        let path = dir.path().join("notify/revoked.json");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(channels(dir.path()).is_err());
        remove_channel(dir.path(), "revoked").unwrap();
        assert!(!path.exists());
        assert!(channels(dir.path()).unwrap() == vec![("active".into(), active)]);
    }

    type Posts = Arc<Mutex<Vec<(String, String)>>>;

    async fn fake_ntfy(first_status: StatusCode) -> (Url, Posts, tokio::task::JoinHandle<()>) {
        let posts = Posts::default();
        let received = posts.clone();
        let app = Router::new().route(
            "/ntfy/{topic}",
            post(move |AxumPath(topic): AxumPath<String>, body: String| {
                let received = received.clone();
                async move {
                    let mut posts = received.lock().unwrap();
                    posts.push((topic, body));
                    if posts.len() == 1 {
                        first_status
                    } else {
                        StatusCode::NO_CONTENT
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/ntfy", listener.local_addr().unwrap())).unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, posts, task)
    }

    fn local_client() -> reqwest::Client {
        publisher_client(
            reqwest::Client::builder()
                .no_proxy()
                .timeout(std::time::Duration::from_secs(5)),
        )
        .unwrap()
    }

    async fn active_devices(ids: &[&str]) -> SqlitePool {
        let pool = crate::db::test_pool().await;
        for id in ids {
            sqlx::query("INSERT INTO devices (id, label, credential) VALUES (?, ?, ?)")
                .bind(id)
                .bind(id)
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
        }
        pool
    }

    #[tokio::test]
    async fn publish_posts_to_every_device_topic() {
        let (url, posts, server) = fake_ntfy(StatusCode::CREATED).await;
        let dir = tempfile::tempdir().unwrap();
        let a = channel_for(dir.path(), "phone").unwrap();
        let b = channel_for(dir.path(), "tablet").unwrap();
        let pool = active_devices(&["phone", "tablet"]).await;
        assert_eq!(
            publish(&local_client(), &url, dir.path(), &pool, &payload()).await,
            Delivery::Delivered
        );
        server.abort();
        let posts = posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        for channel in [a, b] {
            let (_, body) = posts
                .iter()
                .find(|(topic, _)| topic == &channel.topic)
                .unwrap();
            assert_eq!(open(&channel, body), Some(payload()));
        }
    }

    #[tokio::test]
    async fn publish_removes_intact_orphan_and_revoked_channels_without_sending() {
        use crate::db::{devices, test_pool};
        let (url, posts, server) = fake_ntfy(StatusCode::CREATED).await;
        let dir = tempfile::tempdir().unwrap();
        let pool = test_pool().await;
        let (ticket, _) = devices::issue(&pool, 0).await.unwrap();
        let device = devices::redeem(&pool, &ticket, "phone", 1).await.unwrap();
        channel_for(dir.path(), &device.device_id).unwrap();
        channel_for(dir.path(), "orphan").unwrap();
        // Model a stale channel store that was restored independently of the database.
        devices::revoke(&pool, &device.device_id).await.unwrap();
        let result = publish(&local_client(), &url, dir.path(), &pool, &payload()).await;
        server.abort();
        assert_eq!(result, Delivery::NoDevices);
        assert!(posts.lock().unwrap().is_empty());
        assert!(channels(dir.path()).unwrap().is_empty());
    }

    #[tokio::test]
    async fn publish_delivers_to_healthy_devices_despite_broken_channels() {
        for revoked in [true, false] {
            let (url, posts, server) = fake_ntfy(StatusCode::CREATED).await;
            let dir = tempfile::tempdir().unwrap();
            let pool = active_devices(&["phone", "tablet"]).await;
            channel_for(dir.path(), "phone").unwrap();
            let tablet = channel_for(dir.path(), "tablet").unwrap();
            let broken = dir.path().join("notify/phone.json");
            if revoked {
                crate::db::devices::revoke(&pool, "phone").await.unwrap();
                fs::remove_file(&broken).unwrap();
                fs::create_dir(&broken).unwrap();
            } else {
                fs::write(&broken, b"invalid channel JSON").unwrap();
            }

            let result = publish(&local_client(), &url, dir.path(), &pool, &payload()).await;
            server.abort();
            let posts = posts.lock().unwrap();
            assert_eq!(
                posts.len(),
                1,
                "healthy device got no update (revoked={revoked})"
            );
            assert_eq!(posts[0].0, tablet.topic);
            assert_eq!(open(&tablet, &posts[0].1), Some(payload()));
            assert!(matches!(result, Delivery::Failed(_)), "{result:?}");
        }
    }

    #[tokio::test]
    async fn publish_reports_failure_on_5xx() {
        let (url, posts, server) = fake_ntfy(StatusCode::SERVICE_UNAVAILABLE).await;
        let dir = tempfile::tempdir().unwrap();
        let a = channel_for(dir.path(), "phone").unwrap();
        let b = channel_for(dir.path(), "tablet").unwrap();
        let pool = active_devices(&["phone", "tablet"]).await;
        let result = publish(&local_client(), &url, dir.path(), &pool, &payload()).await;
        server.abort();
        let Delivery::Failed(error) = result else {
            panic!("expected delivery failure, got {result:?}")
        };
        assert!(error.contains("503"));
        assert!(!error.contains(&a.topic) && !error.contains(&b.topic));
        assert_eq!(
            posts.lock().unwrap().len(),
            2,
            "a failed POST must not skip other devices"
        );
    }

    #[tokio::test]
    async fn redirect_is_not_followed() {
        use axum::{response::Redirect, routing::get};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let requests = Arc::new(AtomicUsize::new(0));
        let redirected = requests.clone();
        let app = Router::new()
            .route("/{topic}", post(|| async { Redirect::to("/accepted") }))
            .route(
                "/accepted",
                get(move || async move {
                    redirected.fetch_add(1, Ordering::Relaxed);
                    StatusCode::NO_CONTENT
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        channel_for(dir.path(), "phone").unwrap();
        let pool = active_devices(&["phone"]).await;
        let result = publish(&local_client(), &url, dir.path(), &pool, &payload()).await;
        server.abort();
        assert_eq!(result, Delivery::Failed("ntfy returned HTTP 303".into()));
        assert_eq!(requests.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn publish_without_channels_returns_no_devices() {
        let (url, posts, server) = fake_ntfy(StatusCode::CREATED).await;
        let dir = tempfile::tempdir().unwrap();
        let pool = active_devices(&[]).await;
        assert_eq!(
            publish(&local_client(), &url, dir.path(), &pool, &payload()).await,
            Delivery::NoDevices
        );
        server.abort();
        assert!(posts.lock().unwrap().is_empty());
    }
}
