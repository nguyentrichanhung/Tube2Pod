# Tube2Pod

**Tiếng Việt (mặc định)** · [English](guide.en.md) · [简体中文](guide.zh-CN.md)

Biến audio từ video YouTube thành podcast RSS, lưu và phục vụ từ máy của bạn.
Quản trị bằng trình duyệt; người nghe đăng ký feed trong ứng dụng podcast.
Không cần Tailscale hay máy chủ relay để chia sẻ trực tiếp từ nhà.

![Thư viện Tube2Pod với một tập đã phát hành](images/demo-library.webp)

[Tổng quan](#overview) · [Demo](#demo) · [Yêu cầu](#requirements) · [Cài đặt](#installation) · [Sử dụng](#usage) · [HTTPS](#https) · [Vận hành](#operations) · [Khắc phục lỗi](#troubleshooting) · [Phát triển](#development)

<a id="overview"></a>
## Tổng quan

- Chọn bản audio nguồn bằng `yt-dlp`, chuyển toàn bộ sang MP3 bằng `ffmpeg`, đo thời lượng bằng `ffprobe`.
- Quản lý show, tập, hàng đợi, ảnh bìa và feed RSS riêng cho từng show.
- Nghe thử, phát hành, lọc thư viện; giao diện sáng/tối/theo hệ thống.
- Ghép app điện thoại trong LAN bằng QR một lần; quản trị chỉ ở máy nhà.
- Chia sẻ podcast qua HTTPS tích hợp bằng IPv4 công khai, không cần Caddy.

```text
YouTube → yt-dlp → ffmpeg → MP3 + SQLite trên máy nhà
Người nghe → HTTPS/IP công khai → router (TCP 443) → Tube2Pod :8443
Chủ máy  → http://localhost:8402 → web quản trị
```

### Nền tảng và trạng thái kiểm chứng

| Nền tảng | Gói mục tiêu | Đã kiểm chứng |
| --- | --- | --- |
| Ubuntu Desktop 24.04 x64 | `tube2pod-x86_64-unknown-linux-gnu.deb` | GDebi trên container Ubuntu sạch: cài, tải công cụ, nguồn thật/RSS, mở offline sau cài lại |
| Windows x64 | `tube2pod-x86_64-pc-windows-msvc.exe` | CI native: tải công cụ, RSS/MP3 fixture và cài lại đạt |
| macOS Apple Silicon | `tube2pod-aarch64-apple-darwin.pkg` | CI native: tải công cụ, RSS/MP3 fixture và cài lại đạt |
| macOS Intel | `tube2pod-x86_64-apple-darwin.pkg` | CI native: tải công cụ, RSS/MP3 fixture và cài lại đạt |

Đã kiểm tra HTTPS local, RSS/ảnh/MP3, HEAD/Range và cách ly quản trị. Chưa kiểm chứng DNS/NAT/phát podcast từ mạng ngoài nhà.

<a id="demo"></a>
## Demo bằng Chrome

Ảnh chụp từ ứng dụng thật trên dữ liệu thử riêng ngày **25/11/2026**, không phải mockup. Tập minh họa dùng [video Quechua do người dùng cung cấp](https://www.youtube.com/watch?v=LnVhJy4yzYQ), đã được pipeline thật xử lý và phát hành: MP3 **67,05 giây**, **1.073.709 byte**.

Trong Chrome, đã xem trước nguồn YouTube thật, sửa thông tin show, mở Thư viện, phát tập, tua tới giây 30 và mở trang Feed RSS. Trình phát tiếp tục chạy sau khi tua, không báo lỗi media. URL `localhost:19844` trong ảnh là cấu hình thử local, không phải feed công khai để người đọc đăng ký.

| Màn hình | Thao tác |
| --- | --- |
| Thư viện | Lọc theo show/trạng thái, mở tập đã phát hành |
| Chi tiết tập | Phát MP3 và tua bằng thanh thời gian |
| Feed RSS | Xem trạng thái feed, sao chép URL và điều kiện phát hành |

<details>
<summary>Xem preview, trình phát và Feed RSS</summary>

![Preview nguồn YouTube thật trong Chrome](images/demo-studio.webp)

![Trình phát Chrome đang ở giây 30 của tập thật](images/demo-player.webp)

![Trang quản lý Feed RSS với URL local dùng cho demo](images/demo-feed.webp)

</details>

<a id="requirements"></a>
## Yêu cầu

Bộ cài ứng dụng tự tải công cụ media; hướng dẫn cài thủ công dưới đây chỉ áp dụng cho gói portable.

| Thành phần | Khi nào cần | Nguồn cài đặt |
| --- | --- | --- |
| Tube2Pod native | Luôn cần | Build từ source hoặc artifact của workflow thành công |
| `yt-dlp` standalone | Xem trước/tải audio | [Bản chính thức](https://github.com/yt-dlp/yt-dlp#release-files) |
| `ffmpeg` và `ffprobe` | Chuyển và kiểm tra MP3 | [FFmpeg Downloads](https://ffmpeg.org/download.html) |
| IP công khai, quyền cấu hình router | Chia sẻ tích hợp từ nhà | Chuyển tiếp TCP 443 tới Tube2Pod |

Dùng `yt-dlp_linux` cho Linux x64, `yt-dlp_macos` cho macOS, `yt-dlp.exe` cho Windows. Bản `pip install --user` có thể mất module Python vì ứng dụng chạy yt-dlp với HOME/cache riêng; ưu tiên standalone. Máy cần đủ chỗ lưu audio và luôn hoạt động khi người nghe truy cập. Không cần Rust nếu đã có gói native phù hợp.

<a id="installation"></a>
## Cài đặt và chạy

### Cài ứng dụng trên máy cá nhân

1. Mở [Tube2Pod 0.1.0](https://github.com/nguyentrichanhung/Tube2Pod/releases/tag/v0.1.0) và chọn bộ cài khớp với máy trong mục **Assets**. Trên Mac, xem loại chip trong menu Apple → **Giới thiệu về máy Mac này**.
2. Giải nén tệp tải về, mở bộ cài rồi làm theo hướng dẫn. Sau đó mở **Tube2Pod** từ Start trên Windows, danh sách ứng dụng trên Ubuntu hoặc Applications trên Mac.
3. Kết nối Internet và bấm **Cài đặt**. Tube2Pod tự tải yt-dlp, FFmpeg và ffprobe. Khi màn hình báo sẵn sàng, bấm **Mở Tube2Pod**.
4. Gỡ cài đặt có hai cách:
   - **Gỡ sạch:** vào **Cài đặt › Gỡ cài đặt**, gõ `GỠ CÀI ĐẶT` để xác nhận. Tube2Pod gỡ chương trình rồi xoá show, tập, file audio, công cụ đã tải và cấu hình. Tệp riêng của bạn trong thư mục dữ liệu được giữ lại. Từ dòng lệnh: `tube2pod --uninstall`.
   - **Gỡ bằng hệ điều hành** (Cài đặt Windows › Ứng dụng, gỡ gói trên Ubuntu, xoá app trên Mac): chỉ gỡ chương trình, dữ liệu còn nguyên để cài lại dùng tiếp. Trên Windows, trình gỡ hỏi thêm có xoá cả dữ liệu không (mặc định là Không).
   - Bản máy chủ systemd: `sudo sh /opt/tube2pod/uninstall-linux-x86_64.sh`. Bản giải nén (portable): tắt Tube2Pod, chạy `tube2pod --uninstall-data` (thêm `--config <tệp>` nếu bạn mở Tube2Pod bằng tệp cấu hình), rồi xoá thư mục đã giải nén.

[Kiểm thử bộ cài](https://github.com/nguyentrichanhung/Tube2Pod/actions/runs/45599981342) đã đạt trên cả bốn nền tảng. Mỗi máy đều tải công cụ, chuyển tệp âm thanh mẫu thành MP3 và đọc lại được RSS cùng MP3 sau khi gỡ rồi cài lại. Trên Ubuntu cục bộ, bản 0.1.0 cũng đã phát hành được tập dài 67 giây từ video YouTube mẫu. Khi thử cùng video trên GitHub Actions, YouTube yêu cầu yt-dlp đăng nhập để xác nhận người dùng ở bước xem trước. [Nhật ký chẩn đoán](https://github.com/nguyentrichanhung/Tube2Pod/actions/runs/45616026027/job/139211516893)

Bộ cài Windows và macOS chưa có chữ ký nhà phát hành. Cảnh báo khi người dùng mở bộ cài đã tải xuống chưa được kiểm tra.

### Dùng gói portable (cài thủ công)

Các bước dưới đây chỉ dành cho gói portable; bộ cài ứng dụng tải công cụ trong màn hình thiết lập.

#### 1. Cài công cụ media

- **Ubuntu/Debian:** `sudo apt install ffmpeg`; tải yt-dlp standalone từ nguồn ở trên, đặt trong thư mục công cụ và cấp quyền chạy bằng `chmod +x /đường/dẫn/yt-dlp_linux`.
- **macOS:** cài `ffmpeg`/`ffprobe` bằng `brew install ffmpeg` nếu đã dùng Homebrew; tải `yt-dlp_macos` và cấp quyền chạy tương tự.
- **Windows:** giải nén bản FFmpeg được liên kết trên trang FFmpeg, lấy cả `ffmpeg.exe` và `ffprobe.exe`; tải `yt-dlp.exe`.

Trỏ đường dẫn tuyệt đối trong cấu hình nếu công cụ không có trong PATH. Kiểm tra bằng `yt-dlp --version`, `ffmpeg -version`, `ffprobe -version` hoặc đường dẫn/tên file thực tế đã cài.

#### 2. Lấy và giải nén gói

Tải gói portable đúng target từ [Actions](https://github.com/nguyentrichanhung/Tube2Pod/actions/runs/45599981342) sau khi đăng nhập GitHub, hoặc xem [build từ source](#development). Giải nén cả gói vào thư mục riêng.

Trong thư mục gói, tạo file cấu hình:

```sh
# Linux / macOS
cp portable.env.example tube2pod.env
```

```powershell
# Windows PowerShell
Copy-Item portable.env.example tube2pod.env
```

#### 3. Sửa cấu hình

Ví dụ Windows; trên Unix thay bằng đường dẫn tuyệt đối tương ứng:

```dotenv
YTDLP_PATH=C:\Media Tools\yt-dlp.exe
FFMPEG_PATH=C:\Media Tools\ffmpeg.exe
FFPROBE_PATH=C:\Media Tools\ffprobe.exe
# Tùy chọn; nên nằm ngoài thư mục gói
DATA_DIR=C:\Tube2Pod data
# Chỉ đặt cho tên miền HTTPS do bạn quản lý (ví dụ qua Caddy)
# PUBLIC_BASE_URL=https://podcast.example.com
# Tuỳ chọn: địa chỉ lắng nghe của tính năng chia sẻ tích hợp
# BIND_SHARING=0.0.0.0:8443
```

File UTF-8 gồm `KEY=VALUE`; hỗ trợ BOM/CRLF, dòng trống, comment đầu dòng `#` và cặp nháy bao value. Không nội suy `$HOME`, `~`, lệnh shell, escape hay comment cuối dòng. Key trùng/dòng sai gây lỗi. Ưu tiên: **biến môi trường không rỗng → file → mặc định**. Launcher đổi thư mục làm việc sang thư mục gói; dùng đường dẫn tuyệt đối cho công cụ và dữ liệu.

#### 4. Chạy và mở giao diện

```sh
# Linux / macOS, terminal thứ nhất
./start.sh
# Hoặc: ./start.sh '/đường dẫn/settings.env'
```

```powershell
# Windows
.\start.ps1
# Hoặc: .\start.ps1 -Config 'C:\Tube2Pod config\settings.env'
```

Nếu PowerShell chặn script, chạy binary trực tiếp: ` .\tube2pod.exe --config .\tube2pod.env `. Không cần tắt bảo vệ toàn hệ điều hành.

Mở **[http://localhost:8402](http://localhost:8402)** trên máy chạy server, hoặc địa chỉ owner được in ra nếu đổi cổng. Giữ terminal mở; **Ctrl+C** dừng server, đóng tab browser không dừng server. Windows/macOS không tự chạy nền hoặc tự khởi động cùng máy. Nếu dùng Caddy với tên miền riêng, chạy Caddy thành tiến trình riêng.

<a id="usage"></a>
## Tạo và chia sẻ podcast

1. Mở **Cài đặt**: nhập tên/email chủ sở hữu và giới hạn thời lượng nguồn. Giới hạn độ dài video: 30–1440 phút. Video dài hơn sẽ bị từ chối và không tự thử lại.
2. Mở **Show**: tạo show, điền mô tả/ngôn ngữ/danh mục và kiểm tra ảnh bìa.
3. Mở **Tạo tập**: dán URL YouTube có quyền sử dụng, chọn show, chờ preview và chọn bản audio.
4. Nhấn **Tạo tập**, theo dõi hàng đợi; khi **Sẵn sàng**, mở tập để nghe thử.
5. Vào show → **Feed RSS**, hoàn tất checklist, bật feed và phát hành các tập sẵn sàng. Cần địa chỉ công khai hợp lệ để bật RSS, chẳng hạn địa chỉ từ chia sẻ tích hợp.
6. Sao chép **toàn bộ URL feed** để theo dõi bằng URL trong app podcast. Feed dùng IP không dành để gửi lên thư mục Apple Podcasts; khả năng phát trên Apple Podcasts chưa được kiểm chứng.

Ghép điện thoại trong cùng Wi-Fi: **Kết nối → Tạo mã ghép cặp**, quét bằng app Tube2Pod; tạo QR mới cho mỗi thiết bị. QR dùng một lần/có hạn; thu hồi thiết bị ở cùng trang. Xem [app mobile](../apps/mobile/README.md).

## Chia sẻ qua tunnel

Trong **Cài đặt → Chia sẻ ra Internet**, chọn **Qua tunnel** → **Bật tunnel**, xác nhận và bật chia sẻ. Chỉ một chế độ được bật: tunnel, IP trực tiếp hoặc tắt; bật một chế độ sẽ tắt chế độ kia. Tube2Pod tải và giám sát cloudflared, chỉ chuyển tiếp tới public router `http://<BIND_PUBLIC>` (mặc định `127.0.0.1:8401`), không đưa admin, owner hay API mobile qua tunnel.

Thông báo đổi địa chỉ qua ntfy được mã hoá và cần bản cập nhật app Tube2Pod trên điện thoại (phát hành riêng). Để nhận thông báo, ghép điện thoại cùng Wi-Fi/LAN: vào **Kết nối → Tạo mã ghép cặp**, rồi quét QR bằng app (mỗi thiết bị một QR mới). Thông báo không đảm bảo tức thì.

Mỗi lần URL đổi, bạn phải theo dõi lại feed trong Apple Podcasts và mất lịch sử nghe. Cloudflare không cam kết gì với Quick Tunnel; điều khoản CDN gói Free cho phép họ giới hạn việc phục vụ audio. Toàn bộ nội dung đi qua Cloudflare ở dạng không mã hoá vì TLS kết thúc tại edge của Cloudflare.

Cấu hình tuỳ chọn: `NTFY_URL` mặc định `https://ntfy.sh`; `CLOUDFLARED_PATH` mặc định `<DATA_DIR>/tools/cloudflared` (thêm `.exe` trên Windows); `TUNNEL_HEALTH_FAIL_MINUTES` mặc định `5` phút. Thứ tự ưu tiên origin: `PUBLIC_BASE_URL` > tunnel > chia sẻ IP trực tiếp > relay.

<a id="https"></a>
## Chia sẻ HTTPS bằng IP nhà

Mở **Cài đặt → Chia sẻ ra Internet**, rồi bấm **Qua IP nhà** → **Bật chia sẻ qua IP nhà**. Tube2Pod sẽ mở cổng 443 trên router và công khai feed, file MP3 và ảnh bìa qua IP nhà bạn. Tube2Pod dùng UPnP mở TCP 443 với lease 1 giờ, tự làm mới, đồng thời xin và gia hạn chứng chỉ HTTPS.

Nếu router không hỗ trợ UPnP hoặc không tự mở được cổng, chuyển tiếp TCP `443 → <IP LAN>:8443` trên router (nếu đổi `BIND_SHARING`, dùng cổng tương ứng). Cho phép qua tường lửa; không chuyển tiếp 8400–8403 ra Internet. Bấm **Kiểm tra lại** sau khi cấu hình. Nếu máy có IP công khai trực tiếp, mở cổng 443 trên tường lửa và chuyển về cổng chia sẻ.

Bật feed và kiểm tra feed, ảnh bìa, phát và tua MP3 từ 4G/5G hoặc mạng ngoài nhà. Wi-Fi nhà có thể không mở được link công khai nếu router thiếu NAT loopback; localhost không chứng minh truy cập Internet. CGNAT hoặc hai lớp NAT có thể ngăn kết nối vào; hỏi nhà mạng về IPv4 công khai. Cảnh báo IP lệch có thể do VPN và không tự nó chặn xin chứng chỉ.

Khi IP đổi, link cũ không còn dùng được: gửi link mới cho người nghe. App mobile tự cập nhật các feed của máy nhà khi kết nối lại. Khi nâng cấp từ chia sẻ bằng tên miền cũ, chia sẻ tích hợp sẽ tắt; hãy bấm **Qua IP nhà** → **Bật chia sẻ qua IP nhà** lại và gửi link mới cho người nghe. Link Duck DNS cũ sẽ không còn dùng được và bạn có thể xoá tên miền phụ cũ. Sao lưu toàn bộ thư mục dữ liệu chứa khoá chứng chỉ, nên giữ bản sao riêng tư; sao lưu SQLite không chứa các khoá này.

Tên miền riêng: dùng Caddy và đặt `PUBLIC_BASE_URL`; cấu hình này ưu tiên hơn chia sẻ tích hợp và relay. Xem [hướng dẫn HTTPS](../deploy/direct-https.md).

<a id="operations"></a>
## Vận hành, backup và nâng cấp

### Vị trí dữ liệu

| Cách chạy | DATA_DIR mặc định |
| --- | --- |
| Portable Windows | `%LOCALAPPDATA%\Tube2Pod` |
| Portable macOS | `~/Library/Application Support/Tube2Pod` |
| Portable Linux | `$XDG_DATA_HOME/tube2pod` hoặc `~/.local/share/tube2pod` |
| Linux systemd | `/var/lib/tube2pod` |

DATA_DIR đã cấu hình luôn được giữ. Mặc định portable chỉ áp dụng với `--config`; chạy không có cờ này giữ chế độ biến môi trường cũ.

### Linux systemd

Cài media tools system-wide: unit dùng `ProtectHome=true`, nên công cụ dưới `/home` không truy cập được. Cấu hình mẫu dùng yt-dlp tại `/usr/local/bin/yt-dlp`, ffmpeg/ffprobe tại `/usr/bin`; đặt binary đúng chỗ hoặc sửa đường dẫn trong `/etc/tube2pod/tube2pod.env` rồi chạy lại installer.

```sh
# Trong gói Linux đã giải nén; cài/khởi động dịch vụ
sudo deploy/install-linux-x86_64.sh ./tube2pod
sudo systemctl status tube2pod
sudo journalctl -u tube2pod -f
# Dừng / khởi động lại
sudo systemctl stop tube2pod
sudo systemctl restart tube2pod
```

Installer tạo tài khoản dịch vụ, giữ env/data hiện có, thay binary/unit và restart. Chỉ chạy và quản lý Caddy riêng nếu dùng cách nâng cao với tên miền riêng.

### Backup và migration

Dừng server và sao lưu **toàn bộ DATA_DIR** cùng file cấu hình; nếu đang chạy, dùng SQLite online backup phù hợp. Giải nén phiên bản mới vào thư mục khác, dùng lại cấu hình/data; không ghi đè env, đổi token hay public URL ngoài ý muốn.

**Nâng từ pipeline cũ:** lần chạy đầu xóa các tập cũ chưa có lựa chọn audio ở trạng thái `queued/running/review` cùng file liên quan, kể cả audio đã phát hành đang được đọc lại. Các tập khác giữ audio/transcript/summary/URL. Thử nâng trên bản sao trước; cleanup gián đoạn có thể tiếp tục khi restart.

Cleanup chạy lúc khởi động và mỗi 24 giờ:

- Audio cũ/không còn được tham chiếu: mặc định 7 ngày (`retention_old_audio_days`); giữ audio hiện tại của mọi tập. File phiên bản gắn với tập tính theo `updated_at`, file mồ côi theo mtime.
- Thư mục tạm của tập `failed/cancelled/ready/published` và UUID mồ côi: mặc định 24 giờ (`retention_tmp_hours`), theo mtime; bỏ qua queued/running, `tmp/yt-dlp` và thư mục không phải UUID. Hai giá trị retention được giới hạn tối thiểu 1 ngày/giờ.
- Transcript chuẩn không bị retention xóa. Bản sao SQLite trong `backups/` không chứa audio hoặc khoá chứng chỉ; giữ bản sao toàn bộ dữ liệu riêng tư.

Đổi token RSS vô hiệu URL cũ ngay lập tức. Đổi hostname có thể làm hỏng đăng ký hiện có; chỉ redirect khi còn kiểm soát địa chỉ cũ. Triển khai relay cũ vẫn có [hướng dẫn riêng](../deploy/relay.md).

<details>
<summary>Tailscale tùy chọn cho triển khai đã dùng từ trước</summary>

```sh
sudo tailscale serve --bg --https=443 http://127.0.0.1:8400
sudo tailscale funnel --bg --https=8443 http://127.0.0.1:8401
```

Admin chỉ trong tailnet; public qua Funnel 8443. PUBLIC_BASE_URL phải khớp origin Funnel, gồm `:8443`, không có dấu `/` cuối. Không expose admin bằng Funnel. Chia sẻ tích hợp không cần Tailscale.

</details>

<a id="troubleshooting"></a>
## Khắc phục lỗi

| Hiện tượng | Kiểm tra |
| --- | --- |
| Không tìm thấy media tool / thiếu Python module | Dùng standalone và đường dẫn tuyệt đối; kiểm tra quyền chạy và lệnh version |
| ffmpeg không thấy file trong thư mục tạm | Kiểm tra quyền/sandbox của bản cài; bản Snap có thể không thấy `/tmp` của ứng dụng |
| Preview/tải YouTube thất bại | Kiểm tra URL, mạng và yt-dlp mới nhất; nguồn ngoài có thể timeout/đổi khả dụng. Kiểm tra log terminal, không coi preview cũ là bảo đảm lần tải sau |
| Cổng đang được dùng | Dừng tiến trình chiếm cổng hoặc đổi cổng. Nếu đổi cổng chia sẻ tích hợp, sửa quy tắc router; nếu đổi cổng mà Caddy trỏ tới, sửa cấu hình Caddy. |
| Không bật được feed | Hoàn tất danh sách kiểm tra show/chủ sở hữu/bìa và kiểm tra địa chỉ công khai |
| Feed không mở ngoài nhà | Kiểm tra trạng thái tên miền/chứng chỉ, IP công khai, chuyển tiếp TCP 443 và tường lửa; thử mạng ngoài. Nếu dùng Caddy, kiểm tra thêm Caddy và cổng 80. |
| Không ghép được điện thoại | Cùng LAN, cho phép 8403 trong mạng nội bộ, tạo QR mới nếu đã dùng/hết hạn |

<a id="development"></a>
## Phát triển và kiểm thử

Dùng Rust stable hiện hành và toolchain native (Windows: MSVC/C++ Build Tools; macOS: Xcode Command Line Tools; Linux: C compiler/linker). Cargo.toml khai báo Rust 1.85 tối thiểu; chưa xác minh toàn bộ lockfile trên phiên bản tối thiểu này.

```sh
cargo build --release --locked --bin tube2pod
cargo test --locked --all-targets
cargo fmt --all -- --check
# Cần ffmpeg/ffprobe thực trong PATH hoặc biến *_PATH
cargo test --locked --bin tube2pod real_media_conversion_with_spaces -- --ignored
```

Từ source checkout, copy `deploy/portable.env.example` thành file cấu hình riêng, rồi chạy `cargo run --locked --bin tube2pod -- --config /đường/dẫn/tube2pod.env`. Lệnh build tạo binary, chưa phải gói giải nén:

```sh
# Chạy trên Linux x64; macOS dùng target đúng kiến trúc native
./deploy/package.sh x86_64-unknown-linux-gnu target/release/tube2pod dist
```

```powershell
# Chạy trên Windows x64
.\deploy\package.ps1 -Target x86_64-pc-windows-msvc -Binary target/release/tube2pod.exe -OutDir dist
```

Workflow kiểm thử trên bốn nền tảng, bao gồm cài đặt, tải công cụ và đọc lại RSS/MP3 sau khi cài lại. Khi chạy thủ công, nhập một video YouTube có quyền sử dụng vào `youtube_url` để kiểm tra thêm luồng từ xem trước đến phát hành.

## Đóng góp và giấy phép

Khi báo lỗi, ghi OS/kiến trúc, cách chạy, phiên bản công cụ, bước tái hiện và log đã bỏ bí mật. Không đưa token ghép thiết bị, khóa hoặc dữ liệu riêng vào issue. Với sửa code, chạy kiểm tra liên quan và mô tả kết quả trong PR.

Mã nguồn dùng [Apache License 2.0](../LICENSE). Chỉ tải và phân phối nội dung bạn có quyền sử dụng.
