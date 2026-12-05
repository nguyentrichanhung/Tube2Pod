use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN},
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use url::Url;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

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

fn channel_path(data_dir: &Path, device_id: &str) -> io::Result<PathBuf> {
    if !valid_device_id(device_id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid device ID",
        ));
    }
    Ok(data_dir.join("notify").join(format!("{device_id}.json")))
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir)?;
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid notify directory",
        ));
    }
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn read_channel(path: &Path) -> io::Result<Channel> {
    let channel: Channel = serde_json::from_slice(&fs::read(path)?)?;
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

pub fn channel_for(data_dir: &Path, device_id: &str) -> io::Result<Channel> {
    let path = channel_path(data_dir, device_id)?;
    let dir = path.parent().expect("channel file is under notify");
    create_private_dir(dir)?;
    match read_channel(&path) {
        Ok(channel) => return Ok(channel),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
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
    // A concurrent first lookup must not replace a channel already given to a device.
    match staged.persist_noclobber(&path) {
        Ok(_) => Ok(channel),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => read_channel(&path),
        Err(error) => Err(error.error),
    }
}

pub fn remove_channel(data_dir: &Path, device_id: &str) -> io::Result<()> {
    match fs::remove_file(channel_path(data_dir, device_id)?) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub fn channels(data_dir: &Path) -> io::Result<Vec<(String, Channel)>> {
    let entries = match fs::read_dir(data_dir.join("notify")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut result = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
            continue;
        };
        if !valid_device_id(id) || !entry.file_type()?.is_file() {
            continue;
        }
        match read_channel(&entry.path()) {
            Ok(channel) => result.push((id.to_owned(), channel)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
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

pub async fn publish(
    client: &reqwest::Client,
    ntfy: &Url,
    data_dir: &Path,
    payload: &Payload,
) -> Delivery {
    let channels = match channels(data_dir) {
        Ok(channels) if channels.is_empty() => return Delivery::NoDevices,
        Ok(channels) => channels,
        Err(error) => return Delivery::Failed(format!("read notify channels: {}", error.kind())),
    };
    let mut failure = None;
    for (_, channel) in channels {
        let mut url = ntfy.clone();
        match url.path_segments_mut() {
            Ok(mut path) => {
                path.pop_if_empty().push(&channel.topic);
            }
            Err(()) => return Delivery::Failed("invalid ntfy base URL".into()),
        }
        let error = match client
            .post(url.clone())
            .header(reqwest::header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(seal(&channel, payload))
            .send()
            .await
        {
            Ok(response) if response.url() != &url => "ntfy redirected the POST".into(),
            Ok(response) if response.status().is_success() => continue,
            Ok(response) => format!("ntfy returned HTTP {}", response.status().as_u16()),
            // A reqwest error can include the URL, which contains the secret topic.
            Err(_) => "ntfy request failed".into(),
        };
        failure.get_or_insert(error);
    }
    failure.map_or(Delivery::Delivered, Delivery::Failed)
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
        reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn publish_posts_to_every_device_topic() {
        let (url, posts, server) = fake_ntfy(StatusCode::CREATED).await;
        let dir = tempfile::tempdir().unwrap();
        let a = channel_for(dir.path(), "phone").unwrap();
        let b = channel_for(dir.path(), "tablet").unwrap();
        assert_eq!(
            publish(&local_client(), &url, dir.path(), &payload()).await,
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
    async fn publish_reports_failure_on_5xx() {
        let (url, posts, server) = fake_ntfy(StatusCode::SERVICE_UNAVAILABLE).await;
        let dir = tempfile::tempdir().unwrap();
        let a = channel_for(dir.path(), "phone").unwrap();
        let b = channel_for(dir.path(), "tablet").unwrap();
        let result = publish(&local_client(), &url, dir.path(), &payload()).await;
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
    async fn redirect_to_success_is_not_delivery() {
        use axum::{response::Redirect, routing::get};
        let app = Router::new()
            .route("/{topic}", post(|| async { Redirect::to("/accepted") }))
            .route("/accepted", get(|| async { StatusCode::NO_CONTENT }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        channel_for(dir.path(), "phone").unwrap();
        let result = publish(&local_client(), &url, dir.path(), &payload()).await;
        server.abort();
        assert!(matches!(result, Delivery::Failed(_)), "got {result:?}");
    }

    #[tokio::test]
    async fn publish_without_channels_returns_no_devices() {
        let (url, posts, server) = fake_ntfy(StatusCode::CREATED).await;
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            publish(&local_client(), &url, dir.path(), &payload()).await,
            Delivery::NoDevices
        );
        server.abort();
        assert!(posts.lock().unwrap().is_empty());
    }
}
