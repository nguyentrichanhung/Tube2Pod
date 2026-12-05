use anyhow::{bail, Context};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::AsyncWriteExt;

#[derive(Clone, Copy)]
enum Format {
    Raw,
    Zip,
    TarXz,
    TarGz,
}
struct Asset {
    name: &'static str,
    url: String,
    sha256: String,
    format: Format,
}

fn asset(name: &'static str, url: &str, sha256: &str, format: Format) -> Asset {
    Asset {
        name,
        url: url.into(),
        sha256: sha256.into(),
        format,
    }
}

fn assets() -> anyhow::Result<Vec<Asset>> {
    assets_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn assets_for(os: &str, arch: &str) -> anyhow::Result<Vec<Asset>> {
    let (yt_name, yt_hash) = match (os, arch) {
        ("linux", "x86_64") => (
            "yt-dlp_linux",
            "249ddb058234276bc449b9cd9492aad9f133bda5923c61a9e39983ae114ef17d",
        ),
        ("windows", "x86_64") => (
            "yt-dlp.exe",
            "622ed48023cac1daa52a3bf3a6ac38f03514de214b5f0fa069389fd0f6d17e5c",
        ),
        ("macos", "x86_64" | "aarch64") => (
            "yt-dlp_macos",
            "57654854886d0398a798895aadf5173e2749fbb5e249b9f3728022ab376e11fb",
        ),
        _ => bail!("no verified media tools for this operating system and architecture"),
    };
    let suffix = if os == "windows" { ".exe" } else { "" };
    let names = if suffix.is_empty() {
        ["yt-dlp", "ffmpeg", "ffprobe"]
    } else {
        ["yt-dlp.exe", "ffmpeg.exe", "ffprobe.exe"]
    };
    let mut result = vec![asset(
        names[0],
        &format!("https://github.com/yt-dlp/yt-dlp/releases/download/2026.11.23/{yt_name}"),
        yt_hash,
        Format::Raw,
    )];
    if os == "macos" {
        // evermeet.cx rate-limits CI runners, so Intel uses the same mirror as Apple silicon.
        let (build, ffmpeg, ffprobe) = if arch == "aarch64" {
            (
                "arm64/1795207104_9.1",
                "1f66e9a690a7f1c9e60b012379f8869c11818d1797f45b21dbb2f2564ba61ae1",
                "6ef2df5f575042923a28537ab37adf936f28bf3e7b85de23a1447ed447ec1dbd",
            )
        } else {
            (
                "amd64/1795212433_9.1",
                "35b3d82cccc2c1d644d49d15f5e57eb913a08ef68f798042c90eecec62c51f1e",
                "41ca7b7cba7992e33f1da3f1bf54db8ec103a4d387b1bfac3162062e8b1074ad",
            )
        };
        for (name, hash) in [("ffmpeg", ffmpeg), ("ffprobe", ffprobe)] {
            result.push(asset(
                name,
                &format!("https://ffmpeg.martin-riedl.de/download/macos/{build}/{name}.zip"),
                hash,
                Format::Zip,
            ));
        }
    } else {
        let (file, hash, format) = if os == "windows" {
            (
                "ffmpeg-n9.0.2-39-g7adfbe40dc-win64-gpl-9.0.zip",
                "693f3e224bc184b40524a62ca47526cfebaf2504414021b92fe75f677ad868b9",
                Format::Zip,
            )
        } else {
            (
                "ffmpeg-n9.0.2-39-g7adfbe40dc-linux64-gpl-9.0.tar.xz",
                "73e29a56974ae5a651133a04584c7483b21afe941e17dc91d79814a758b608d3",
                Format::TarXz,
            )
        };
        let url = format!("https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-10-31-12-59/{file}");
        result.push(asset(names[1], &url, hash, format));
        result.push(asset(names[2], &url, hash, format));
    }
    Ok(result)
}

fn cloudflared_asset_for(os: &str, arch: &str) -> anyhow::Result<Asset> {
    let (file, hash, format) = match (os, arch) {
        ("linux", "x86_64") => (
            "cloudflared-linux-amd64",
            "55a73f40dfac9bee4a3bde83d8e8ff9364ba35816c4921adca949dc4fb9ba3ef",
            Format::Raw,
        ),
        ("windows", "x86_64") => (
            "cloudflared-windows-amd64.exe",
            "d0e5ea55d46d0d28e5b55029f5a960b08751594634eb75e43652aeeb0082bcba",
            Format::Raw,
        ),
        ("macos", "aarch64") => (
            "cloudflared-darwin-arm64.tgz",
            "898c3fbb9660b56c1badc03e9cb978e9c503c206dc9ce611126da681de726d60",
            Format::TarGz,
        ),
        ("macos", "x86_64") => (
            "cloudflared-darwin-amd64.tgz",
            "09d1bf18ac1659e14d008e4111be2e312b0227173ace39f96219c8e1fa3bf5a7",
            Format::TarGz,
        ),
        _ => bail!("no verified cloudflared for this operating system and architecture"),
    };
    Ok(asset(
        if os == "windows" {
            "cloudflared.exe"
        } else {
            "cloudflared"
        },
        &format!("https://github.com/cloudflare/cloudflared/releases/download/2026.12.0/{file}"),
        hash,
        format,
    ))
}

pub async fn install_cloudflared(dir: &Path) -> anyhow::Result<PathBuf> {
    let item = cloudflared_asset_for(std::env::consts::OS, std::env::consts::ARCH)?;
    let path = dir.join(item.name);
    install_assets(dir, &[item], |_| {}).await?;
    Ok(path)
}

/// Installs missing tools in `dir`; reports the name of each tool being downloaded.
pub async fn install(dir: &Path, progress: impl FnMut(&str)) -> anyhow::Result<()> {
    install_assets(dir, &assets()?, progress).await
}

fn version_flag(name: &str) -> &'static str {
    if name.starts_with("yt-dlp") || name.starts_with("cloudflared") {
        "--version"
    } else {
        "-version"
    }
}

async fn version(path: &Path, name: &str) -> anyhow::Result<()> {
    let status = tokio::time::timeout(Duration::from_secs(10), async {
        let mut delay = Duration::from_millis(10);
        for attempt in 0..=5 {
            let child = tokio::process::Command::new(path)
                .arg(version_flag(name))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn();
            match child {
                Ok(mut child) => return child.wait().await,
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 5 =>
                {
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!()
    })
    .await
    .context("version check timed out")??;
    if !status.success() {
        bail!("version check failed: {status}");
    }
    Ok(())
}

async fn install_assets(
    dir: &Path,
    assets: &[Asset],
    mut progress: impl FnMut(&str),
) -> anyhow::Result<()> {
    tokio::fs::create_dir_all(dir)
        .await
        .context("create tools directory")?;
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60));
    #[cfg(test)]
    let client = client.no_proxy();
    let client = client.build()?;
    // Keep partial downloads and binaries under a drop-cleaned directory on
    // the destination filesystem so the final verified rename stays local.
    let staging = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(dir)?;
    let temporary = staging.path().join("download");
    let binary = staging
        .path()
        .join(format!("tool{}", std::env::consts::EXE_SUFFIX));
    let mut cached: Option<(&str, &str)> = None;
    for item in assets {
        let destination = dir.join(item.name);
        if version(&destination, item.name).await.is_ok() {
            continue;
        }
        progress(item.name);
        async {
            if cached != Some((&item.url, &item.sha256)) {
                let mut response = download(&client, &item.url)
                    .await
                    .context("download tool")?;
                let mut file = tokio::fs::File::create(&temporary)
                    .await
                    .context("create download file")?;
                let mut hash = Sha256::new();
                while let Some(chunk) = response.chunk().await.context("download interrupted")? {
                    hash.update(&chunk);
                    file.write_all(&chunk).await.context("write download")?;
                }
                file.flush().await.context("finish download")?;
                drop(file);
                if format!("{:x}", hash.finalize()) != item.sha256 {
                    bail!("{} integrity check failed", item.name);
                }
                cached = Some((&item.url, &item.sha256));
            }
            extract(&temporary, &binary, item)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))?;
            }
            version(&binary, item.name)
                .await
                .with_context(|| format!("check {}", item.name))?;
            tokio::fs::rename(&binary, &destination)
                .await
                .with_context(|| format!("install {}", item.name))?;
            Ok::<_, anyhow::Error>(())
        }
        .await
        .with_context(|| format!("prepare {}", item.name))?;
    }
    Ok(())
}

/// GETs `url`, retrying rate limits and transient server errors (mirrors answer 429 under load).
async fn download(client: &reqwest::Client, url: &str) -> anyhow::Result<reqwest::Response> {
    use reqwest::StatusCode;
    const BACKOFF: [u64; 3] = [10, 30, 60];
    for backoff in BACKOFF.into_iter().map(Some).chain(std::iter::once(None)) {
        let response = client.get(url).send().await?;
        let status = response.status();
        let transient = matches!(
            status,
            StatusCode::TOO_MANY_REQUESTS
                | StatusCode::BAD_GATEWAY
                | StatusCode::SERVICE_UNAVAILABLE
                | StatusCode::GATEWAY_TIMEOUT
        );
        let Some(backoff) = backoff.filter(|_| transient) else {
            return Ok(response.error_for_status()?);
        };
        let wait = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok()?.trim().parse::<u64>().ok())
            .unwrap_or(backoff)
            .min(120);
        tracing::warn!(%url, %status, wait, "tool download busy, retrying");
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    unreachable!()
}

fn extract(source: &Path, destination: &Path, asset: &Asset) -> anyhow::Result<()> {
    let file = std::fs::File::open(source)?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    match asset.format {
        Format::Raw => {
            std::io::copy(&mut std::io::BufReader::new(file), &mut output)?;
        }
        Format::Zip => {
            let mut archive = zip::ZipArchive::new(file)?;
            let mut found = false;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i)?;
                if entry.is_file()
                    && Path::new(entry.name())
                        .file_name()
                        .is_some_and(|n| n == asset.name)
                {
                    if found {
                        bail!("duplicate binary in archive");
                    }
                    std::io::copy(&mut entry, &mut output)?;
                    found = true;
                }
            }
            if !found {
                bail!("binary missing from archive");
            }
        }
        #[cfg(target_os = "linux")]
        Format::TarXz => extract_tar(xz2::read::XzDecoder::new(file), &mut output, asset)?,
        #[cfg(not(target_os = "linux"))]
        Format::TarXz => bail!("tar.xz tools are only supported on Linux"),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Format::TarGz => extract_tar(flate2::read::GzDecoder::new(file), &mut output, asset)?,
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        Format::TarGz => bail!("tar.gz tools are only supported on Linux and macOS"),
    }
    output.flush()?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn extract_tar(
    reader: impl std::io::Read,
    output: &mut std::fs::File,
    asset: &Asset,
) -> anyhow::Result<()> {
    let mut archive = tar::Archive::new(reader);
    let mut found = false;
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.header().entry_type().is_file()
            && entry.path()?.file_name().is_some_and(|n| n == asset.name)
        {
            if found {
                bail!("duplicate binary in archive");
            }
            std::io::copy(&mut entry, output)?;
            found = true;
        }
    }
    if !found {
        bail!("binary missing from archive");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    #[cfg(unix)]
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn cloudflared_assets_pin_release() {
        for (os, arch, file, hash, tgz) in [
            (
                "linux",
                "x86_64",
                "cloudflared-linux-amd64",
                "55a73f40dfac9bee4a3bde83d8e8ff9364ba35816c4921adca949dc4fb9ba3ef",
                false,
            ),
            (
                "windows",
                "x86_64",
                "cloudflared-windows-amd64.exe",
                "d0e5ea55d46d0d28e5b55029f5a960b08751594634eb75e43652aeeb0082bcba",
                false,
            ),
            (
                "macos",
                "aarch64",
                "cloudflared-darwin-arm64.tgz",
                "898c3fbb9660b56c1badc03e9cb978e9c503c206dc9ce611126da681de726d60",
                true,
            ),
            (
                "macos",
                "x86_64",
                "cloudflared-darwin-amd64.tgz",
                "09d1bf18ac1659e14d008e4111be2e312b0227173ace39f96219c8e1fa3bf5a7",
                true,
            ),
        ] {
            let item = cloudflared_asset_for(os, arch).unwrap();
            assert_eq!(
                item.url,
                format!(
                    "https://github.com/cloudflare/cloudflared/releases/download/2026.12.0/{file}"
                )
            );
            assert_eq!(item.sha256, hash);
            assert!(if tgz {
                matches!(item.format, Format::TarGz)
            } else {
                matches!(item.format, Format::Raw)
            });
            assert_eq!(
                item.name,
                if os == "windows" {
                    "cloudflared.exe"
                } else {
                    "cloudflared"
                }
            );
        }
        assert!(cloudflared_asset_for("linux", "aarch64").is_err());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn extracts_cloudflared_from_tgz() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("archive.tgz");
        let encoder = flate2::write::GzEncoder::new(
            std::fs::File::create(&source).unwrap(),
            flate2::Compression::default(),
        );
        let mut archive = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(6);
        header.set_mode(0o755);
        header.set_cksum();
        archive
            .append_data(&mut header, "cloudflared", &b"binary"[..])
            .unwrap();
        archive.into_inner().unwrap().finish().unwrap();
        let destination = dir.path().join("binary");
        let item = cloudflared_asset_for("macos", "aarch64").unwrap();
        extract(&source, &destination, &item).unwrap();
        assert_eq!(std::fs::read(destination).unwrap(), b"binary");
    }

    #[test]
    fn version_flag_for_cloudflared() {
        assert_eq!(version_flag("cloudflared.exe"), "--version");
        assert_eq!(version_flag("yt-dlp"), "--version");
        assert_eq!(version_flag("ffmpeg"), "-version");
    }

    #[test]
    fn macos_arm_assets_use_approved_release() {
        let assets = assets_for("macos", "aarch64").unwrap();
        assert_eq!(
            assets.iter().map(|a| a.name).collect::<Vec<_>>(),
            ["yt-dlp", "ffmpeg", "ffprobe"]
        );
        assert!(assets[0].url.ends_with("/yt-dlp_macos"));
        assert_eq!(
            assets[1].sha256,
            "1f66e9a690a7f1c9e60b012379f8869c11818d1797f45b21dbb2f2564ba61ae1"
        );
        assert_eq!(
            assets[2].sha256,
            "6ef2df5f575042923a28537ab37adf936f28bf3e7b85de23a1447ed447ec1dbd"
        );
        for item in &assets[1..] {
            assert_eq!(
                item.url,
                format!(
                    "https://ffmpeg.martin-riedl.de/download/macos/arm64/1795207104_9.1/{}.zip",
                    item.name
                )
            );
            assert!(matches!(item.format, Format::Zip));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn retries_missing_tools_and_preserves_completed_installations() {
        let dir = tempfile::tempdir().unwrap();
        let script = b"#!/bin/sh\nexit 0\n";
        let hash = format!("{:x}", Sha256::digest(script));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let requests = count.clone();
        let server = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = [0; 1024];
                let n = stream.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]);
                requests.fetch_add(1, Ordering::SeqCst);
                let body = if request.starts_with("GET /corrupt ") {
                    &b"bad"[..]
                } else {
                    &script[..]
                };
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len() + usize::from(request.starts_with("GET /missing "))
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
                stream.write_all(body).await.unwrap();
            }
        });
        let make = |name, route| Asset {
            name,
            url: format!("http://{addr}/{route}"),
            sha256: hash.clone(),
            format: Format::Raw,
        };
        let first = vec![
            make("yt-dlp", "yt"),
            make("ffmpeg", "missing"),
            make("ffprobe", "probe"),
        ];
        assert!(install_assets(dir.path(), &first, |_| {}).await.is_err());
        assert!(dir.path().join("yt-dlp").exists());
        let retry = vec![
            make("yt-dlp", "yt"),
            make("ffmpeg", "ffmpeg"),
            make("ffprobe", "probe"),
        ];
        install_assets(dir.path(), &retry, |_| {}).await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 4);
        let corrupt_dir = tempfile::tempdir().unwrap();
        assert!(
            install_assets(corrupt_dir.path(), &[make("yt-dlp", "corrupt")], |_| {})
                .await
                .is_err()
        );
        assert!(!corrupt_dir.path().join("yt-dlp").exists());
        install_assets(dir.path(), &retry, |_| {}).await.unwrap();
        std::fs::remove_file(dir.path().join("ffprobe")).unwrap();
        std::fs::create_dir(dir.path().join("ffprobe")).unwrap();
        assert!(install_assets(dir.path(), &retry, |_| {}).await.is_err());
        assert!(dir.path().join("yt-dlp").is_file());
        assert!(dir.path().join("ffmpeg").is_file());
        std::fs::remove_dir(dir.path().join("ffprobe")).unwrap();
        install_assets(dir.path(), &retry, |_| {}).await.unwrap();
        server.abort();
        install_assets(dir.path(), &retry, |_| {}).await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_download_removes_staging() {
        use tokio::io::AsyncWriteExt as _;

        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/stalled", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
                .await
                .unwrap();
            std::future::pending::<()>().await;
        });
        let tools = dir.path().to_owned();
        let download = tokio::spawn(async move {
            let asset = Asset {
                name: "cloudflared",
                url,
                sha256: String::new(),
                format: Format::Raw,
            };
            install_assets(&tools, &[asset], |_| {}).await
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                // The installer is mid-body once its staged file exists.
                let has_file = std::fs::read_dir(dir.path()).unwrap().any(|entry| {
                    let path = entry.unwrap().path();
                    path.is_file()
                        || path
                            .read_dir()
                            .is_ok_and(|mut entries| entries.next().is_some())
                });
                if has_file {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        download.abort();
        assert!(download.await.unwrap_err().is_cancelled());
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
        server.abort();
    }

    #[tokio::test]
    async fn download_retries_rate_limits_then_gives_up() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut n = 0_u64;
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = [0; 1024];
                let read = stream.read(&mut buf).await.unwrap();
                let ok = String::from_utf8_lossy(&buf[..read]).starts_with("GET /ok ") && n >= 2;
                let head = if ok {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                } else {
                    "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                stream.write_all(head.as_bytes()).await.unwrap();
                n += 1;
            }
        });
        let client = reqwest::Client::new();
        // Two 429s, then success.
        let body = download(&client, &format!("http://{addr}/ok"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body, "ok");
        // A mirror that never recovers fails after the retries.
        let error = download(&client, &format!("http://{addr}/never"))
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("429"), "{error:#}");
        server.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn extracts_both_binaries_from_one_verified_archive() {
        use std::io::{Cursor, Write};
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for name in ["ffmpeg", "ffprobe"] {
            zip.start_file(
                format!("bin/{name}"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
        }
        let data = zip.finish().unwrap().into_inner();
        let hash = format!("{:x}", Sha256::digest(&data));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/archive", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            assert!(stream.read(&mut request).await.unwrap() > 0);
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            stream.write_all(&data).await.unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let assets = ["ffmpeg", "ffprobe"].map(|name| Asset {
            name,
            url: url.clone(),
            sha256: hash.clone(),
            format: Format::Zip,
        });
        install_assets(dir.path(), &assets, |_| {}).await.unwrap();
        server.await.unwrap();
        assert!(dir.path().join("ffmpeg").is_file());
        assert!(dir.path().join("ffprobe").is_file());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn version_retries_while_executable_is_busy() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ffmpeg");
        std::fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let held = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        let error = std::process::Command::new(&path).spawn().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::ExecutableFileBusy);
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(held);
        });
        let result = version(&path, "ffmpeg").await;
        release.join().unwrap();
        result.unwrap();
    }

    #[tokio::test]
    #[ignore = "downloads release binaries"]
    async fn real_install() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path(), |name| eprintln!("installing {name}"))
            .await
            .unwrap();
    }
}
