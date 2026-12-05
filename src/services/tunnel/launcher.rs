use anyhow::{ensure, Context};
use async_trait::async_trait;
use std::{
    future::{pending, Future},
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    process::{Child, Command},
    sync::watch,
    time,
};
use url::Url;

#[async_trait]
pub trait Launcher: Send + Sync {
    async fn start(&self) -> anyhow::Result<Box<dyn Running>>;

    async fn start_until_cancelled(
        &self,
        stop: watch::Receiver<bool>,
    ) -> anyhow::Result<Option<Box<dyn Running>>> {
        tokio::select! {
            biased;
            _ = stop_requested(stop) => Ok(None),
            result = self.start() => result.map(Some),
        }
    }
}

#[async_trait]
pub trait Running: Send {
    fn origin(&self) -> &Url;
    async fn exited(&mut self) -> anyhow::Result<()>;
    async fn stop(self: Box<Self>);
}

pub struct Cloudflared {
    pub binary: PathBuf,
    pub target: SocketAddr,
    pub home: PathBuf,
}

#[async_trait]
impl Launcher for Cloudflared {
    async fn start(&self) -> anyhow::Result<Box<dyn Running>> {
        self.launch(pending())
            .await?
            .context("cloudflared launch cancelled")
    }

    async fn start_until_cancelled(
        &self,
        stop: watch::Receiver<bool>,
    ) -> anyhow::Result<Option<Box<dyn Running>>> {
        self.launch(stop_requested(stop)).await
    }
}

pub(super) async fn stop_requested(mut stop: watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

#[derive(Debug, thiserror::Error)]
#[error("cloudflared exited before receiving a hostname: {0}")]
pub(super) struct ExitedBeforeDiscovery(ExitStatus);

impl Cloudflared {
    async fn launch(
        &self,
        stop: impl Future<Output = ()> + Send,
    ) -> anyhow::Result<Option<Box<dyn Running>>> {
        tokio::pin!(stop);
        ensure!(
            self.target.ip().is_loopback(),
            "cloudflared target must be loopback"
        );
        // Resolve the executable and home before changing the child's cwd.
        let binary = tokio::fs::canonicalize(&self.binary)
            .await
            .context("resolve cloudflared")?;
        let data_root = self.home.parent().context("tunnel home has no data root")?;
        tokio::fs::create_dir_all(data_root).await?;
        let data_root = tokio::fs::canonicalize(data_root).await?;
        let home = data_root.join(self.home.file_name().context("invalid tunnel home")?);
        tokio::fs::create_dir_all(&home).await?;
        let home = tokio::fs::canonicalize(home).await?;
        ensure!(
            home != data_root && home.starts_with(&data_root),
            "tunnel home must be inside the data root"
        );
        // shortcut: releasing the ephemeral port before spawn leaves a small race;
        // a failed bind is recovered by the supervisor's next launch.
        let metrics = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_millis(500))
            .build()?;
        let mut command = Command::new(binary);
        command
            .args([
                "tunnel",
                "--no-autoupdate",
                "--url",
                &format!("http://{}", self.target),
                "--metrics",
                &metrics.to_string(),
            ])
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("XDG_CONFIG_HOME", &home)
            .current_dir(home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        tokio::select! {
            biased;
            _ = &mut stop => return Ok(None),
            _ = std::future::ready(()) => {},
        }
        let child = command.spawn().context("spawn cloudflared")?;
        let mut process = Process {
            #[cfg(unix)]
            group: child
                .id()
                .and_then(|id| rustix::process::Pid::from_raw(id as i32)),
            child,
        };
        let discovery = time::timeout(Duration::from_secs(60), async {
            tokio::select! {
                biased;
                _ = &mut stop => Ok(None),
                result = process.child.wait() => Err(ExitedBeforeDiscovery(result?).into()),
                result = discover(&client, metrics) => result.map(Some),
            }
        })
        .await
        .context("timed out waiting for cloudflared hostname")
        .and_then(|result| result);
        match discovery {
            Ok(Some(origin)) => Ok(Some(Box::new(Tunnel { process, origin }))),
            cancelled_or_failed => {
                process.stop().await;
                cancelled_or_failed.map(|_| None)
            }
        }
    }
}

async fn discover(client: &reqwest::Client, metrics: SocketAddr) -> anyhow::Result<Url> {
    let endpoint = format!("http://{metrics}/quicktunnel");
    let mut tick = time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let Ok(response) = client.get(&endpoint).send().await else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(body) = response.bytes().await else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body) else {
            continue;
        };
        let Some(hostname) = value["hostname"]
            .as_str()
            .filter(|host| !host.trim().is_empty())
        else {
            continue;
        };
        let hostname = hostname.strip_prefix("https://").unwrap_or(hostname);
        ensure!(
            hostname
                .strip_suffix(".trycloudflare.com")
                .is_some_and(|label| !label.is_empty()
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')),
            "cloudflared returned an invalid Quick Tunnel hostname"
        );
        return Ok(Url::parse(&format!("https://{hostname}"))?);
    }
}

struct Tunnel {
    process: Process,
    origin: Url,
}

#[async_trait]
impl Running for Tunnel {
    fn origin(&self) -> &Url {
        &self.origin
    }

    async fn exited(&mut self) -> anyhow::Result<()> {
        let status = self.process.child.wait().await?;
        ensure!(status.success(), "cloudflared exited: {status}");
        Ok(())
    }

    async fn stop(mut self: Box<Self>) {
        self.process.stop().await;
    }
}

struct Process {
    child: Child,
    #[cfg(unix)]
    group: Option<rustix::process::Pid>,
}

impl Process {
    async fn stop(&mut self) {
        #[cfg(unix)]
        if let Some(group) = self.group {
            use rustix::process::{kill_process_group, test_kill_process_group, Signal};
            let _ = kill_process_group(group, Signal::TERM);
            let graceful = time::timeout(Duration::from_secs(5), async {
                self.child.wait().await?;
                // The group can still contain children after its leader exits.
                while test_kill_process_group(group).is_ok() {
                    time::sleep(Duration::from_millis(50)).await;
                }
                Ok::<_, std::io::Error>(())
            })
            .await;
            if !matches!(graceful, Ok(Ok(()))) {
                let _ = kill_process_group(group, Signal::KILL);
                let _ = self.child.kill().await;
            }
            self.group = None;
            return;
        }
        let _ = self.child.kill().await;
    }
}

#[cfg(unix)]
impl Drop for Process {
    fn drop(&mut self) {
        // Also cover cancellation while still polling the metrics endpoint.
        if let Some(group) = self.group {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Router};
    use std::sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc,
    };

    #[tokio::test(start_paused = true)]
    async fn discovery_retries_empty_hostname_at_half_second() {
        let polls = Arc::new(AtomicUsize::new(0));
        let endpoint = polls.clone();
        let (url, server) = super::super::tests::serve(Router::new().route(
            "/quicktunnel",
            get(move || {
                let endpoint = endpoint.clone();
                async move {
                    if endpoint.fetch_add(1, SeqCst) == 0 {
                        r#"{"hostname":""}"#
                    } else {
                        r#"{"hostname":"fixture.trycloudflare.com"}"#
                    }
                }
            }),
        ))
        .await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let worker = tokio::spawn(async move {
            let metrics = url.socket_addrs(|| None).unwrap()[0];
            discover(&client, metrics).await
        });
        // Yield with a real deadline so the paused clock only moves explicitly.
        let wall_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while polls.load(SeqCst) == 0 {
            assert!(std::time::Instant::now() < wall_deadline);
            tokio::task::yield_now().await;
        }
        time::advance(Duration::from_millis(499)).await;
        assert_eq!(polls.load(SeqCst), 1);
        time::advance(Duration::from_millis(2)).await;
        while !worker.is_finished() {
            assert!(std::time::Instant::now() < wall_deadline);
            tokio::task::yield_now().await;
        }
        assert_eq!(
            worker.await.unwrap().unwrap().as_str(),
            "https://fixture.trycloudflare.com/"
        );
        assert_eq!(polls.load(SeqCst), 2);
        server.abort();
    }
}
