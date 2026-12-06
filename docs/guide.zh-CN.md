# Tube2Pod

[Tiếng Việt（默认）](guide.md) · [English](guide.en.md) · **简体中文**

将 YouTube 视频的源音频转换为 RSS 播客，在自己的电脑上存储和提供服务。
通过浏览器管理节目，听众使用播客应用订阅。
从家中直接发布无需 Tailscale 或中继服务器。

![Tube2Pod 音频库中已发布的一期节目](images/demo-library.webp)

[概览](#overview) · [演示](#demo) · [环境要求](#requirements) · [安装](#installation) · [使用](#usage) · [HTTPS](#https) · [运维](#operations) · [故障排查](#troubleshooting) · [开发](#development)

<a id="overview"></a>
## 概览

- 用 `yt-dlp` 选择源音轨，用 `ffmpeg` 将完整音轨转成 MP3，用 `ffprobe` 检查时长。
- 管理节目、单集、任务队列和封面；每个节目有独立的 RSS feed。
- 试听、发布和筛选音频库；支持浅色、深色及跟随系统主题。
- 通过一次性二维码在局域网内配对手机应用；管理入口保留在家中电脑上。
- 使用公网 IPv4 通过内置 HTTPS 分享播客，无需 Caddy。

```text
YouTube → yt-dlp → ffmpeg → 家中电脑上的 MP3 + SQLite
听众 → 公网 IP（HTTPS）→ 路由器（TCP 443）→ Tube2Pod :8443
所有者 → http://localhost:8402 → 管理网站
```

### 平台与验证状态

| 平台 | 目标安装包 | 已验证情况 |
| --- | --- | --- |
| Ubuntu Desktop 24.04 x64 | `tube2pod-x86_64-unknown-linux-gnu.deb` | 干净 Ubuntu 容器：GDebi 安装、下载工具、真实来源/RSS、重装后离线打开 |
| Windows x64 | `tube2pod-x86_64-pc-windows-msvc.exe` | 原生 CI：下载工具及重装后 fixture RSS/MP3 测试通过 |
| macOS Apple Silicon | `tube2pod-aarch64-apple-darwin.pkg` | 原生 CI：下载工具及重装后 fixture RSS/MP3 测试通过 |
| macOS Intel | `tube2pod-x86_64-apple-darwin.pkg` | 原生 CI：下载工具及重装后 fixture RSS/MP3 测试通过 |

已检查本地 HTTPS、RSS/封面/MP3、HEAD/Range 和管理接口隔离。真实 DNS/NAT 及外网播客播放尚未验证。

<a id="demo"></a>
## Chrome 演示

截图于 **2026-11-25** 从真实应用及独立测试数据中取得，并非界面模型。示例使用[用户提供的 Quechua 视频](https://www.youtube.com/watch?v=LnVhJy4yzYQ)，已经通过真实处理流程生成并发布：MP3 时长 **67.05 秒**，大小 **1,073,709 字节**。

通过 Chrome 预览了真实 YouTube 来源，修改了节目信息，打开音频库，播放单集，跳转到第 30 秒并打开 RSS 页面。跳转后继续播放，媒体没有报错。截图中的 `localhost:19844` 是本地测试地址，不是可供读者订阅的公开 feed。

| 页面 | 操作 |
| --- | --- |
| 音频库 / Thư viện | 按节目、状态筛选并打开已发布单集 |
| 单集详情 | 播放 MP3，通过时间轴跳转 |
| Feed RSS | 查看状态、复制链接和检查发布条件 |

<details>
<summary>查看预览、播放器和 RSS feed</summary>

![Chrome 中真实 YouTube 来源的预览](images/demo-studio.webp)

![Chrome 播放真实音频并跳转到第 30 秒](images/demo-player.webp)

![RSS 管理页面，显示本地演示地址](images/demo-feed.webp)

</details>

<a id="requirements"></a>
## 环境要求

桌面安装程序会下载媒体工具；以下手动安装说明仅适用于便携包。

| 组件 | 使用场景 | 安装来源 |
| --- | --- | --- |
| Tube2Pod 原生程序 | 必需 | 从源码构建或下载成功的 workflow 产物 |
| 独立版 `yt-dlp` | 预览、下载音频 | [官方发行文件](https://github.com/yt-dlp/yt-dlp#release-files) |
| `ffmpeg` 和 `ffprobe` | 转换、检查 MP3 | [FFmpeg 下载页面](https://ffmpeg.org/download.html) |
| 公网 IP 与路由器配置权限 | 在家中使用内置分享 | 将 TCP 443 转发到 Tube2Pod |

Linux x64 使用 `yt-dlp_linux`，macOS 使用 `yt-dlp_macos`，Windows 使用 `yt-dlp.exe`。应用会为 yt-dlp 设置独立的 HOME/cache，`pip install --user` 安装的入口可能因此找不到 Python 模块，建议使用独立可执行文件。需要足够的音频存储空间，听众连接时电脑必须保持运行。使用合适的预编译包无需安装 Rust。

<a id="installation"></a>
## 安装与启动

### 安装桌面应用

1. 打开 [Tube2Pod 0.1.0](https://github.com/nguyentrichanhung/Tube2Pod/releases/tag/v0.1.0)，在 **Assets** 中选择适合电脑的安装程序。Mac 用户可从苹果菜单打开“关于本机”，查看使用的是 Apple 芯片还是 Intel 处理器。
2. 解压下载的文件，打开安装程序并按提示操作。随后从 Windows 开始菜单、Ubuntu 应用列表或 macOS 的“应用程序”打开 **Tube2Pod**。
3. 联网后点击 **Cài đặt**（安装）。Tube2Pod 会自动下载 yt-dlp、FFmpeg 和 ffprobe。准备就绪后点击 **Mở Tube2Pod**（打开 Tube2Pod）。
4. 卸载有两种方式：
   - **完全卸载：**打开 **Cài đặt › Gỡ cài đặt**（设置 › 卸载），输入 `GỠ CÀI ĐẶT` 确认。Tube2Pod 会先卸载程序，再删除节目、单集、音频文件、已下载的工具和配置。数据文件夹中你自己的文件会保留。命令行：`tube2pod --uninstall`。
   - **使用系统卸载程序**（Windows 设置 › 应用、在 Ubuntu 上移除软件包、在 Mac 上删除应用）：只卸载程序，保留数据，重新安装后可继续使用。在 Windows 上，卸载程序还会询问是否同时删除数据（默认：否）。
   - systemd 服务器安装：`sudo sh /opt/tube2pod/uninstall-linux-x86_64.sh`。便携版：退出 Tube2Pod，运行 `tube2pod --uninstall-data`（如果用配置文件启动 Tube2Pod，请加上 `--config <文件>`），然后删除解压出的文件夹。

四个平台都通过了[安装包测试](https://github.com/nguyentrichanhung/Tube2Pod/actions/runs/45599981342)。每台机器均下载了所需工具，将音频样本转换为 MP3，卸载并重装后仍能读取 RSS 和 MP3。在本地 Ubuntu 上，0.1.0 版还成功将 YouTube 示例视频发布为 67 秒的播客节目。GitHub Actions 预览同一视频时，YouTube 要求 yt-dlp 登录以验证请求并非来自机器人。[诊断日志](https://github.com/nguyentrichanhung/Tube2Pod/actions/runs/45616026027/job/139211516893)

Windows 和 macOS 安装程序均未进行发行者签名。尚未测试用户在个人电脑上打开下载的安装程序时会看到哪些提示。

### 便携包（手动设置）

以下步骤仅适用于便携包；桌面安装程序会在设置过程中下载工具。

#### 1. 安装媒体工具

- **Ubuntu/Debian：**运行 `sudo apt install ffmpeg`；从上述官方来源下载独立版 yt-dlp，放入工具目录，并执行 `chmod +x /path/to/yt-dlp_linux`。
- **macOS：**如果已使用 Homebrew，运行 `brew install ffmpeg` 安装 ffmpeg/ffprobe；下载 `yt-dlp_macos` 并赋予执行权限。
- **Windows：**下载 FFmpeg 官网链接的 Windows 构建版本，解压并保留 `ffmpeg.exe`、`ffprobe.exe`；另行下载 `yt-dlp.exe`。

工具不在 PATH 时，在配置文件里填写绝对路径。运行 `yt-dlp --version`、`ffmpeg -version`、`ffprobe -version` 检查，或替换为实际安装的路径和文件名。

#### 2. 获取并解压安装包

登录 GitHub 后从 [Actions](https://github.com/nguyentrichanhung/Tube2Pod/actions/runs/45599981342)下载对应架构的便携包，或[从源码构建](#development)。将整个安装包解压到独立目录。

在解压后的目录创建配置文件：

```sh
# Linux / macOS
cp portable.env.example tube2pod.env
```

```powershell
# Windows PowerShell
Copy-Item portable.env.example tube2pod.env
```

#### 3. 配置工具与数据目录

以下为 Windows 示例；Unix 请改为相应的绝对路径：

```dotenv
YTDLP_PATH=C:\Media Tools\yt-dlp.exe
FFMPEG_PATH=C:\Media Tools\ffmpeg.exe
FFPROBE_PATH=C:\Media Tools\ffprobe.exe
# 可选；建议将数据放在安装包目录之外
DATA_DIR=C:\Tube2Pod data
# 仅用于自行管理的 HTTPS 域名（例如使用 Caddy）
# PUBLIC_BASE_URL=https://podcast.example.com
# 可选：内置分享的监听地址
# BIND_SHARING=0.0.0.0:8443
```

配置使用 UTF-8 的 `KEY=VALUE` 格式，支持 BOM/CRLF、空行、行首 `#` 注释及成对的外层引号。不展开 `$HOME`、`~`、shell 命令、转义或行尾注释。重复键或格式错误会导致启动失败。优先级为：**非空环境变量 → 配置文件 → 默认值**。启动脚本会切换到安装包目录，工具和数据请使用绝对路径。

#### 4. 启动服务并打开网站

```sh
# Linux / macOS，第一个终端
./start.sh
# 或：./start.sh '/path with spaces/settings.env'
```

```powershell
# Windows
.\start.ps1
# 或：.\start.ps1 -Config 'C:\Tube2Pod config\settings.env'
```

如果 PowerShell 禁止执行脚本，可直接运行程序：` .\tube2pod.exe --config .\tube2pod.env `，无需关闭整个系统的安全保护。

在运行服务的电脑上打开 **[http://localhost:8402](http://localhost:8402)**。如果改过端口，使用终端打印的 owner 地址。保持终端打开；**Ctrl+C** 停止服务，关闭浏览器标签不会停止服务。Windows/macOS 不会自动后台运行或开机启动。如果使用 Caddy 管理自定义域名，请单独运行 Caddy。

<a id="usage"></a>
## 创建和分享播客

1. 打开 **设置 / Cài đặt**，填写所有者姓名、邮箱及源视频时长限制。视频时长限制为 30–1440 分钟；超出限制的视频会被拒绝，且不会自动重试。
2. 打开 **Show**，创建节目，填写简介、语言、分类并检查封面。
3. 打开 **创建单集 / Tạo tập**，粘贴有权使用的 YouTube URL，选择节目，等待预览并选择音轨。
4. 点击 **Tạo tập**，查看队列。状态变成 **就绪 / Sẵn sàng** 后打开单集试听。
5. 打开节目的 **Feed RSS** 标签页，完成检查清单、启用 RSS 并发布就绪单集。启用 RSS 需要有效的公开地址，例如内置分享提供的地址。
6. 将**完整 feed URL**复制到播客应用，通过 URL 关注。IP feed 不用于提交到 Apple Podcasts 目录；Apple Podcasts 的播放兼容性尚未验证。

手机与服务器连接同一 Wi-Fi 后，打开 **连接 / Kết nối → Tạo mã ghép cặp**，使用 Tube2Pod 手机应用扫码。每台设备生成新二维码；二维码有有效期且只能使用一次。可在同一页面撤销设备。参见[手机应用 README](../apps/mobile/README.md)。

## 通过 tunnel 分享

在 **Cài đặt → Chia sẻ ra Internet** 中选择 **Qua tunnel** → **Bật tunnel**，确认并启用分享。同一时间只能启用 tunnel、直接 IP 或关闭；启用一种会关闭另一种。Tube2Pod 下载并监控 cloudflared，仅转发到 public 路由 `http://<BIND_PUBLIC>`（默认 `127.0.0.1:8401`）；admin、owner 和手机 API 不经过 tunnel。

通过 ntfy 接收加密的地址变更通知，需要更新 Tube2Pod 手机应用（新版将单独发布）。要接收通知，请先让手机与服务器连接同一 Wi-Fi/局域网，然后打开 **Kết nối → Tạo mã ghép cặp**，用应用扫码配对（每台设备生成新二维码）。通知不保证即时送达。

每次 URL 变化都必须在 Apple Podcasts 重新关注订阅源，并会失去收听历史。Cloudflare 对 Quick Tunnel 不作保证；其免费 CDN 条款允许限制音频服务。TLS 在 Cloudflare 边缘终止，因此所有内容经过 Cloudflare 时未加密。

可选配置：`NTFY_URL` 默认为 `https://ntfy.sh`；`CLOUDFLARED_PATH` 默认为 `<DATA_DIR>/tools/cloudflared`（Windows 加 `.exe`）；`TUNNEL_HEALTH_FAIL_MINUTES` 默认为 `5` 分钟。origin 优先级：`PUBLIC_BASE_URL` > tunnel > 直接 IP 分享 > relay。

<a id="https"></a>
## 使用家庭 IP 进行 HTTPS 分享

在 Tube2Pod 电脑上打开 **Cài đặt → Chia sẻ ra Internet**，点击 **Qua IP nhà** → **Bật chia sẻ qua IP nhà**。同意提示为：“Tube2Pod sẽ mở cổng 443 trên router và công khai feed, file MP3 và ảnh bìa qua IP nhà bạn”。Tube2Pod 通过 UPnP 打开 TCP 443，租期为 1 小时并在运行时续租，同时申请和续期 HTTPS 证书。

如果 UPnP 不可用或无法自动打开端口，请在路由器手动转发 TCP `443 → <局域网 IP>:8443`（如果更改了 `BIND_SHARING`，使用对应端口）。在防火墙中放行；不要将 8400–8403 转发到互联网。配置后点击 **Kiểm tra lại**。如果电脑直接拥有公网 IP，请在防火墙打开 443 并转发到分享端口。

启用订阅源后，从 4G/5G 或其他外部网络测试订阅源、封面、MP3 播放和拖动进度。路由器不支持 NAT loopback 时，家庭 Wi-Fi 可能无法打开公网链接；本机测试不能证明公网可访问。CGNAT 或双重 NAT 可能阻止外部连接，请向运营商咨询公网 IPv4。IP 不匹配也可能由 VPN 引起，本身不会阻止申请证书。

公网 IP 变化后旧链接失效，请向听众发送新链接。手机应用重新连接后会自动更新家庭订阅源。从旧版域名分享升级时，内置分享会关闭；请再次点击 **Qua IP nhà** → **Bật chia sẻ qua IP nhà**，并将新链接发送给听众。旧的 Duck DNS 链接将失效，您可以删除旧的子域名。完整数据目录备份包含证书私钥，请妥善保管；SQLite 备份不包含这些密钥。

自有域名可使用 Caddy 并设置 `PUBLIC_BASE_URL`，它优先于内置分享和 relay。参阅 [HTTPS 指南](../deploy/direct-https.md)。

<a id="operations"></a>
## 运维、备份与升级

### 数据位置

| 运行方式 | 默认 DATA_DIR |
| --- | --- |
| Windows 便携包 | `%LOCALAPPDATA%\Tube2Pod` |
| macOS 便携包 | `~/Library/Application Support/Tube2Pod` |
| Linux 便携包 | `$XDG_DATA_HOME/tube2pod` 或 `~/.local/share/tube2pod` |
| Linux systemd | `/var/lib/tube2pod` |

已指定的 DATA_DIR 会被保留。便携模式的默认路径仅在使用 `--config` 时生效；不带该参数时继续使用原有的环境变量模式。

### Linux systemd

请将工具安装在系统目录：unit 使用 `ProtectHome=true`，无法访问 `/home` 中的工具。示例要求 yt-dlp 位于 `/usr/local/bin/yt-dlp`，ffmpeg/ffprobe 位于 `/usr/bin`。将可执行文件放到相应位置，或修改 `/etc/tube2pod/tube2pod.env` 后重新运行安装脚本。

```sh
# 在解压后的 Linux 包内执行；安装并启动服务
sudo deploy/install-linux-x86_64.sh ./tube2pod
sudo systemctl status tube2pod
sudo journalctl -u tube2pod -f
# 停止 / 重启
sudo systemctl stop tube2pod
sudo systemctl restart tube2pod
```

安装脚本会创建服务账户，保留已有配置和数据，替换程序/unit 并重启。只有使用自定义域名的进阶方案时，才需单独管理 Caddy。

### 备份与迁移

停止服务器后，备份**整个 DATA_DIR**和配置文件；运行中备份需使用合适的 SQLite 在线备份方式。将新版本解压到另一个目录并复用配置和数据，避免意外覆盖 env 或修改 token、公网 URL。

**从旧处理流程升级：**首次启动会删除尚未选择音轨、状态为 `queued/running/review` 的旧单集及关联文件，包括正在重新读取的已发布音频。其他单集保留音频、转写、摘要和 URL。请先在副本上测试；中断的清理可能在重启后继续。

清理任务在启动时和每隔 24 小时运行：

- 不再被引用或已被替代的音频：默认 7 天（`retention_old_audio_days`）；保留所有单集的当前音频。关联单集的版本文件按其 `updated_at` 计算，孤立文件按 mtime 计算。
- `failed/cancelled/ready/published` 单集及孤立 UUID 的临时目录：默认 24 小时（`retention_tmp_hours`），按 mtime 计算；跳过 queued/running、`tmp/yt-dlp` 和非 UUID 目录。两项 retention 的最低值分别为 1 天和 1 小时。
- 正式转写文件不会被 retention 删除。`backups/` 中的 SQLite 备份不含音频或证书密钥；请妥善保管完整数据备份。

更换 RSS 令牌会立即使旧 URL 失效。更换域名可能破坏已有订阅；仅在仍控制旧地址时设置重定向。已有中继部署可继续参考[独立部署指南](../deploy/relay.md)。

<details>
<summary>已有部署可选的 Tailscale 方式</summary>

```sh
sudo tailscale serve --bg --https=443 http://127.0.0.1:8400
sudo tailscale funnel --bg --https=8443 http://127.0.0.1:8401
```

Admin 仅在 tailnet 内访问；Funnel 在 8443 提供 public 服务。PUBLIC_BASE_URL 必须与 Funnel origin 一致，包括 `:8443`，末尾不要加 `/`。不要通过 Funnel 暴露 admin。内置分享无需 Tailscale。

</details>

<a id="troubleshooting"></a>
## 故障排查

| 现象 | 检查方法 |
| --- | --- |
| 找不到媒体工具或 Python 模块 | 使用独立版和绝对路径，检查执行权限及 version 命令 |
| ffmpeg 找不到临时文件 | 检查权限和安装包沙箱；Snap 版本可能看不到应用的 `/tmp` |
| YouTube 预览或下载失败 | 检查 URL、网络和最新 yt-dlp；上游可能超时或不可用。查看终端日志，之前预览成功不保证后续下载成功 |
| 端口被占用 | 停止冲突进程或更改端口。更改内置分享端口时，请更新路由器转发规则；更改 Caddy 转发的端口时，请更新 Caddy 配置。 |
| 无法启用 feed | 补全节目、所有者和封面检查项，并检查公开地址 |
| 外网无法访问 feed | 检查域名、证书、公网 IP、TCP 443 转发和防火墙，并从外网测试。若使用 Caddy，也请检查 Caddy 进程和端口 80。 |
| 手机无法配对 | 保持同一 LAN，允许局域网端口 8403，二维码已用或过期时重新生成 |

<a id="development"></a>
## 开发与测试

使用当前稳定版 Rust 和原生工具链（Windows：MSVC/C++ Build Tools；macOS：Xcode Command Line Tools；Linux：C 编译器与链接器）。Cargo.toml 声明最低 Rust 1.85，但尚未在该最低版本验证完整 lockfile。

```sh
cargo build --release --locked --bin tube2pod
cargo test --locked --all-targets
cargo fmt --all -- --check
# 需要真实 ffmpeg/ffprobe，位于 PATH 或通过 *_PATH 环境变量指定
cargo test --locked --bin tube2pod real_media_conversion_with_spaces -- --ignored
```

在源码目录中，将 `deploy/portable.env.example` 复制为自己的配置，然后运行 `cargo run --locked --bin tube2pod -- --config /path/to/tube2pod.env`。构建命令只生成程序，不生成安装压缩包：

```sh
# 在 Linux x64 上执行；macOS 使用与本机架构相符的 target
./deploy/package.sh x86_64-unknown-linux-gnu target/release/tube2pod dist
```

```powershell
# 在 Windows x64 上执行
.\deploy\package.ps1 -Target x86_64-pc-windows-msvc -Binary target/release/tube2pod.exe -OutDir dist
```

工作流在四个原生平台上验证安装、工具下载，以及重装后读取 RSS 和 MP3。手动运行时，可在 `youtube_url` 中输入有权使用的 YouTube 视频，以额外验证从预览到发布的完整流程。

## 贡献与许可证

报告问题时请提供 OS/架构、启动方式、工具版本、复现步骤和已移除秘密信息的日志。不要上传设备配对凭据、密钥或私人数据。修改代码后运行相关测试，并在 PR 中说明结果。

源码采用 [Apache License 2.0](../LICENSE)。仅下载和分发你有权使用的内容。
