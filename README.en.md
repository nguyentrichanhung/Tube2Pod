# ![Tube2Pod](docs/images/tube2pod-banner.webp)

[Tiếng Việt (default)](README.md) · **English** · [简体中文](README.zh-CN.md)

Tube2Pod turns YouTube video audio into podcasts, stored and served from your home computer. You manage them in a browser; listeners follow them in their podcast apps.

[How it works](#how-it-works) · [Demo](#demo) · [Install](#installation) · [Video](#video) · [Usage](#usage) · [Troubleshooting](#troubleshooting) · [Contributing](#development)

<a id="how-it-works"></a>
## How it works

```mermaid
flowchart LR
  yt["YouTube video"] --> home["Your home computer<br/>gets audio · makes MP3 · creates feed"]
  home --> share{"Share on the Internet"}
  share -->|"Via tunnel<br/>no router setup"| net["Internet"]
  share -->|"Via home IP<br/>router port must be opened"| net
  net --> app["Podcast app on listener's phone"]
  you["You"] -.->|"manage in a browser on your home computer<br/>management is not exposed to the Internet"| home
```

A feed is a link that a podcast app follows to receive new episodes. Your home computer must be on for listeners to download episodes. Only feeds, MP3s and artwork are exposed; management stays off the Internet.

<a id="demo"></a>
## Demo

Screenshots from the real application.

![Tube2Pod library with a published episode](docs/images/demo-library.webp)

<details>
<summary>See the preview, player and RSS feed</summary>

![Real YouTube source preview in Chrome](docs/images/demo-studio.webp)

![Chrome player at 30 seconds of a real episode](docs/images/demo-player.webp)

![RSS feed management with a local demo URL](docs/images/demo-feed.webp)

</details>

<a id="installation"></a>
## Download and install

1. In [Releases](https://github.com/nguyentrichanhung/Tube2Pod/releases/latest), choose the installer for your computer under **Assets**: **Windows x64**, **Ubuntu 24.04 x64**, **Mac Apple Silicon** or **Mac Intel**. On a Mac, check the chip in the Apple menu → **About This Mac**.
2. Open the downloaded installer directly (Windows `.exe`, Ubuntu `.deb`, or macOS `.pkg`); no extraction is needed. After installation, open **Tube2Pod** from your applications list.
3. Connect to the Internet and select **Cài đặt** (Install) to download the tools on first setup. When ready, select **Mở Tube2Pod** (Open Tube2Pod).

The Windows and macOS packages are unsigned; see the [Windows](docs/install/windows.md) or [macOS](docs/install/macos.md) instructions if your system blocks the installer.

[Portable package installation and configuration](docs/guide.en.md#installation).

<a id="video"></a>
## Video tutorial

A two-minute walkthrough (Vietnamese narration and subtitles): install, create a show and an episode, share through the tunnel and follow the feed on a phone. [Watch the Tube2Pod tutorial](https://github.com/nguyentrichanhung/Tube2Pod/releases/latest/download/Huong-dan-Tube2Pod.mp4).

<a id="usage"></a>
## Create and share a podcast

1. Open **Settings / Cài đặt**, enter a podcast name and an email address you are comfortable sharing as the owner's name and email, plus the source duration limit. Both the name and email are included in the published feed.
2. Open **Show**, create a show and fill in its details and artwork.
3. Open **Create episode / Tạo tập**, paste a YouTube URL you have permission to use, select a show and choose an audio track after previewing.
4. Select **Tạo tập**, watch the queue and preview the episode when it is **Ready / Sẵn sàng**.
5. Under **Cài đặt → Chia sẻ ra Internet** (Settings → Share on the Internet), select **Bật tunnel** (Enable tunnel) and confirm the warning, or select **Bật chia sẻ qua IP nhà** (Enable home IP sharing). Use **Tải lại trạng thái** (Reload status) until the status bar reads **Đang chia sẻ qua tunnel** (Sharing through tunnel) or **Đang chia sẻ qua IP nhà** (Sharing through home IP). Then open the show's **Feed RSS**, complete the checklist, enable the feed and publish the episode.
6. In **Feed RSS**, select **Sao chép liên kết** (Copy link), not **Sao chép** on the sharing screen, to follow the feed URL in a podcast app. IP feeds are not for submission to the Apple Podcasts directory; playback in Apple Podcasts has not been verified.

**For v0.4.0:** the older screen has no cards or status bar. In the tunnel section select **Bật tunnel** and confirm; reload the page in your browser until it says **Đã kết nối** (Connected). For home IP, select **Bật** (Enable) under **IP trực tiếp** (Direct IP), then use **Tải lại trạng thái** until **Truy cập từ Internet** (Internet access) says **Đã xác minh từ Internet** (Verified from the Internet). An IP address appearing does not mean verification succeeded. Then continue with **Feed RSS** as above. Only one sharing method can be active at a time.

| | Via tunnel | Via home IP |
|---|---|---|
| Router configuration | No | Yes (UPnP or open port 443) |
| Address | May change when the computer restarts | Changes when the ISP changes your IP |
| Third party | Cloudflare (content is unencrypted there) | None |

When the address changes, listeners must follow the feed again in Apple Podcasts and lose listening history. Cloudflare does not guarantee tunnel service and may limit audio serving. CGNAT may block home IP sharing.

To pair a phone on the same Wi-Fi/LAN, open **Kết nối → Tạo mã ghép cặp** (Connection → Create pairing code) and scan the QR with the Tube2Pod app; create a new QR for each device. See the [detailed guide](docs/guide.en.md).

<a id="troubleshooting"></a>
## Troubleshooting

| Symptom | Check |
| --- | --- |
| YouTube preview/download fails | Check the URL, network and latest yt-dlp; inspect logs for timeouts or upstream changes. |
| Feed cannot be enabled | Complete the show, owner and artwork checklist and check the public address. |
| Feed unreachable outside home | Check sharing status, IP, router and firewall; test from another network. |
| Phone pairing fails | Use the same LAN and generate a new QR if the code was used or expired. |
| Tunnel cannot share | Check the network, wait for automatic retry and inspect **Recent activity / Hoạt động gần đây**. |

For media tool, ffmpeg or port issues, see the [troubleshooting guide](docs/guide.en.md#troubleshooting).

<a id="development"></a>
## For contributors

```mermaid
flowchart TB
  browser["Host browser"] --> owner["Owner web<br/>127.0.0.1:8402"]
  admin["Admin web<br/>127.0.0.1:8400"] -.->|"shared routes"| routes["Admin routes"]
  owner -.->|"shared routes"| routes
  routes --> queue["Worker queue"]
  queue --> tools["yt-dlp · ffmpeg/ffprobe"]
  tools --> data["SQLite + data directory"]
  listener["Listener"] --> tunnel["cloudflared Quick Tunnel"]
  tunnel --> public["Public listener<br/>127.0.0.1:8401"]
  listener --> https["Sharing HTTPS<br/>0.0.0.0:8443 + UPnP + ACME"]
  public -.->|"shared routes"| publicroutes["Public router"]
  https -.->|"shared routes"| publicroutes
  publicroutes --> data
  ntfy["ntfy"] --> mobile["Mobile app"]
  mobile <--> api["Mobile API on LAN<br/>0.0.0.0:8403"]
```

Main directories: `src/web`, `src/services`, `src/worker`, `templates`, `apps/mobile`.

```sh
cargo build --release --locked --bin tube2pod
cargo test --locked --all-targets
cargo fmt --all -- --check
# Requires real ffmpeg/ffprobe in PATH or *_PATH variables
cargo test --locked --bin tube2pod real_media_conversion_with_spaces -- --ignored
```

See the [development and packaging guide](docs/guide.en.md#development).

For bug reports, include OS/architecture, launch method, tool versions, reproduction steps and logs with secrets removed. Do not post pairing tokens, keys or private data. Run relevant checks for code changes and describe the results in your PR.

## License

Source code is licensed under [Apache License 2.0](LICENSE). Download and distribute only content you have permission to use.
