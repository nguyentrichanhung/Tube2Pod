use anyhow::{bail, ensure, Context};
use async_trait::async_trait;
use std::{
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    process::Stdio,
    time::Duration,
};
use tokio::{
    process::{Child, Command},
    time,
};
use url::Url;

#[async_trait]
pub trait Launcher: Send + Sync {
    async fn start(&self) -> anyhow::Result<Box<dyn Running>>;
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
        ensure!(
            self.target.ip().is_loopback(),
            "cloudflared target must be loopback"
        );
        // Resolve the executable and home before changing the child's cwd.
        let binary = tokio::fs::canonicalize(&self.binary)
            .await
            .context("resolve cloudflared")?;
        tokio::fs::create_dir_all(&self.home).await?;
        let home = tokio::fs::canonicalize(&self.home).await?;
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
                result = process.child.wait() => bail!("cloudflared exited before receiving a hostname: {}", result?),
                result = discover(&client, metrics) => result,
            }
        }).await;
        match discovery {
            Ok(Ok(origin)) => Ok(Box::new(Tunnel { process, origin })),
            Ok(Err(error)) => {
                process.stop().await;
                Err(error)
            }
            Err(_) => {
                process.stop().await;
                bail!("timed out waiting for cloudflared hostname")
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
