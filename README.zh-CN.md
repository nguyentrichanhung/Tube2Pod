# ![Tube2Pod](docs/images/tube2pod-banner.webp)

[Tiếng Việt（默认）](README.md) · [English](README.en.md) · **简体中文**

Tube2Pod 将 YouTube 视频音频转换成播客，在家中电脑上存储和提供服务。你通过浏览器管理，听众通过播客应用关注。

[工作原理](#how-it-works) · [演示](#demo) · [安装](#installation) · [视频](#video) · [使用](#usage) · [故障排查](#troubleshooting) · [参与贡献](#development)

<a id="how-it-works"></a>
## 系统如何运行

```mermaid
flowchart LR
  yt["YouTube 视频"] --> home["家中电脑<br/>获取音频 · 制作 MP3 · 创建订阅源"]
  home --> share{"分享到互联网"}
  share -->|"通过 tunnel<br/>无需配置路由器"| net["互联网"]
  share -->|"通过家庭 IP<br/>需要打开路由器端口"| net
  net --> app["听众手机上的播客应用"]
  you["你"] -.->|"在家中电脑上通过浏览器管理<br/>管理界面不对互联网开放"| home
```

订阅源（feed）是播客应用关注以自动接收新单集的链接。听众下载单集时，家中电脑必须保持开机。只有订阅源、MP3 和封面会对外开放；管理界面不会开放到互联网。

<a id="demo"></a>
## 演示

来自真实应用的截图。

![Tube2Pod 音频库中已发布的单集](docs/images/demo-library.webp)

<details>
<summary>查看预览、播放器和 RSS 订阅源</summary>

![Chrome 中真实 YouTube 来源的预览](docs/images/demo-studio.webp)

![Chrome 播放真实单集至第 30 秒](docs/images/demo-player.webp)

![RSS 订阅源管理页面，使用本地演示地址](docs/images/demo-feed.webp)

</details>

<a id="installation"></a>
## 下载与安装

1. 在 [Releases](https://github.com/nguyentrichanhung/Tube2Pod/releases/latest) 中在 **Assets**（资源）中选择适合电脑的安装程序：**Windows x64**、**Ubuntu 24.04 x64**、**Mac Apple Silicon** 或 **Mac Intel**。Mac 用户可从苹果菜单 → **关于本机**查看芯片类型。
2. 直接打开下载的安装程序（Windows `.exe`、Ubuntu `.deb` 或 macOS `.pkg`），无需解压；安装后从应用列表打开 **Tube2Pod**。
3. 连接互联网，点击 **Cài đặt**（安装）以在首次设置时下载工具。准备就绪后点击 **Mở Tube2Pod**（打开 Tube2Pod）。

Windows 和 macOS 安装包没有开发者签名；如果系统阻止安装，请参阅 [Windows](docs/install/windows.md) 或 [macOS](docs/install/macos.md) 说明。

[便携包安装和配置指南](docs/guide.zh-CN.md#installation)。

<a id="video"></a>
## 视频教程

约两分钟的分步演示（越南语旁白和字幕）：安装、创建节目和单集、通过隧道分享，并在手机上订阅 feed。[观看 Tube2Pod 视频教程](https://github.com/nguyentrichanhung/Tube2Pod/releases/latest/download/Huong-dan-Tube2Pod.mp4)。

<a id="usage"></a>
## 创建和分享播客

1. 打开 **设置 / Cài đặt**，将愿意公开的播客名称和邮箱填写为所有者姓名和邮箱，并设置源视频时长限制。姓名和邮箱都会包含在发布的订阅源中。
2. 打开 **Show**，创建节目并填写信息和封面。
3. 打开 **创建单集 / Tạo tập**，粘贴有权使用的 YouTube URL，选择节目，预览后选择音轨。
4. 点击 **Tạo tập**，查看队列；单集 **就绪 / Sẵn sàng** 后试听。
5. 在 **Cài đặt → Chia sẻ ra Internet**（设置 → 分享到互联网）中点击 **Bật tunnel**（启用 tunnel）并确认警告，或点击 **Bật chia sẻ qua IP nhà**（启用家庭 IP 分享）。使用 **Tải lại trạng thái**（重新加载状态），直到状态栏显示 **Đang chia sẻ qua tunnel**（正在通过 tunnel 分享）或 **Đang chia sẻ qua IP nhà**（正在通过家庭 IP 分享）。然后打开节目的 **Feed RSS**，完成检查清单、启用订阅源并发布单集。
6. 在 **Feed RSS** 中点击 **Sao chép liên kết**（复制链接），不要使用分享页面的 **Sao chép**（复制）按钮，然后在播客应用中通过该订阅源 URL 关注。IP 订阅源不用于提交到 Apple Podcasts 目录；尚未验证在 Apple Podcasts 中的播放。

**v0.4.0 用户：**旧页面没有卡片和状态栏。在 tunnel 部分点击 **Bật tunnel** 并确认；在浏览器中重新加载页面，直到显示 **Đã kết nối**（已连接）。使用家庭 IP 时，在 **IP trực tiếp**（直接 IP）部分点击 **Bật**（启用），再使用 **Tải lại trạng thái**，直到 **Truy cập từ Internet**（互联网访问）显示 **Đã xác minh từ Internet**（已从互联网验证）。IP 地址出现并不代表验证成功。之后按上述步骤使用 **Feed RSS**。同一时间只能启用一种分享方式。

| | 通过 tunnel | 通过家庭 IP |
|---|---|---|
| 需要配置路由器 | 否 | 是（UPnP 或打开 443 端口） |
| 地址 | 电脑重启时可能改变 | 运营商更换 IP 时改变 |
| 经过第三方 | Cloudflare（内容在该处未加密） | 否 |

地址改变后，听众需要在 Apple Podcasts 重新关注订阅源，并失去收听历史。Cloudflare 不保证 tunnel 服务，且可能限制音频服务。CGNAT 可能阻止通过家庭 IP 分享。

要在同一 Wi-Fi/局域网内配对手机，请打开 **Kết nối → Tạo mã ghép cặp**（连接 → 创建配对码），使用 Tube2Pod 应用扫描二维码；每台设备生成新二维码。参阅[详细指南](docs/guide.zh-CN.md)。

<a id="troubleshooting"></a>
## 故障排查

| 现象 | 检查方法 |
| --- | --- |
| YouTube 预览或下载失败 | 检查 URL、网络和最新 yt-dlp；如遇超时或上游变动，查看日志。 |
| 无法启用订阅源 | 完成节目、所有者和封面检查清单，检查公开地址。 |
| 家外无法访问订阅源 | 检查分享状态、IP、路由器和防火墙；从外部网络测试。 |
| 手机无法配对 | 使用同一局域网，二维码已用或过期时重新生成。 |
| Tunnel 无法分享 | 检查网络，等待自动重试，并查看 **Hoạt động gần đây**（最近活动）。 |

媒体工具、ffmpeg 或端口问题请参阅[故障排查指南](docs/guide.zh-CN.md#troubleshooting)。

<a id="development"></a>
## 参与贡献

```mermaid
flowchart TB
  browser["主机浏览器"] --> owner["主机管理网站<br/>127.0.0.1:8402"]
  admin["管理员网站<br/>127.0.0.1:8400"] -.->|"共享路由"| routes["管理路由"]
  owner -.->|"共享路由"| routes
  routes --> queue["工作队列"]
  queue --> tools["yt-dlp · ffmpeg/ffprobe"]
  tools --> data["SQLite + 数据目录"]
  listener["听众"] --> tunnel["cloudflared Quick Tunnel"]
  tunnel --> public["公开监听器<br/>127.0.0.1:8401"]
  listener --> https["HTTPS 分享<br/>0.0.0.0:8443 + UPnP + ACME"]
  public -.->|"共享路由"| publicroutes["公开路由"]
  https -.->|"共享路由"| publicroutes
  publicroutes --> data
  ntfy["ntfy"] --> mobile["手机应用"]
  mobile <--> api["局域网手机 API<br/>0.0.0.0:8403"]
```

主要目录：`src/web`、`src/services`、`src/worker`、`templates`、`apps/mobile`。

```sh
cargo build --release --locked --bin tube2pod
cargo test --locked --all-targets
cargo fmt --all -- --check
# 需要真实 ffmpeg/ffprobe，位于 PATH 或通过 *_PATH 变量指定
cargo test --locked --bin tube2pod real_media_conversion_with_spaces -- --ignored
```

参阅[开发与打包指南](docs/guide.zh-CN.md#development)。

报告问题时请提供操作系统/架构、启动方式、工具版本、复现步骤和已移除秘密信息的日志。不要在 issue 中发布配对令牌、密钥或私人数据。修改代码后运行相关检查，并在 PR 中说明结果。

## 许可证

源码采用 [Apache License 2.0](LICENSE)。仅下载和分发你有权使用的内容。
