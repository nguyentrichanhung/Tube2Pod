# Máy chủ Tube2Pod tại nhà

Gói giải nén chạy server foreground; quản trị bằng browser trên chính máy đó.
Mục tiêu: Windows x64, Linux x64, macOS Apple Silicon và Intel. Xem bảng kiểm chứng
trong README trước khi coi một nền tảng đã được thử thực tế.

## Công cụ cài riêng

- [yt-dlp chính thức](https://github.com/yt-dlp/yt-dlp#release-files): dùng
  `yt-dlp.exe` (Windows), `yt-dlp_macos` (macOS), `yt-dlp_linux` (Linux x64).
  Đổi tên theo ý bạn rồi đặt `YTDLP_PATH` là đường dẫn tuyệt đối. Trên Unix,
  cấp quyền chạy cho file đã tải bằng `chmod +x /đường/dẫn/yt-dlp`.
  Dùng bản standalone: entrypoint từ `pip install --user` có thể mất module
  Python khi ứng dụng chạy yt-dlp với HOME/cache riêng.
- [FFmpeg](https://ffmpeg.org/download.html): cài cả `ffmpeg` và `ffprobe`.
  Ubuntu/Debian: `sudo apt install ffmpeg`; macOS có thể dùng `brew install ffmpeg`.
  Windows dùng bản build được liên kết tại trang FFmpeg, giải nén và trỏ hai
  đường dẫn `.exe` trong cấu hình. Không cần thêm chúng vào PATH nếu đã trỏ đường dẫn.
- [Caddy chính thức](https://caddyserver.com/docs/install): tải binary phù hợp
  hệ điều hành/kiến trúc nếu dùng tên miền riêng. Chia sẻ tích hợp không cần Caddy.

Kiểm tra `yt-dlp --version`, `ffmpeg -version`, `ffprobe -version`
(và `caddy version` nếu dùng Caddy). Có thể dùng đường dẫn tuyệt đối tương ứng.
Gói không chứa hoặc tự tải các công cụ này. Không cần Rust để sử dụng binary Tube2Pod đã build.

## Chạy server

Giải nén gói đúng kiến trúc. Copy `portable.env.example` thành `tube2pod.env`
và sửa đường dẫn công cụ nếu cần. Để `PUBLIC_BASE_URL` trống nếu dùng chia sẻ
tích hợp hoặc chỉ dùng trong mạng nội bộ.

Linux/macOS, terminal thứ nhất:

```sh
./start.sh
# Hoặc file cấu hình khác (đường dẫn tương đối tính từ terminal hiện tại):
./start.sh '/đường dẫn/settings.env'
```

Windows, PowerShell trong thư mục giải nén:

```powershell
.\start.ps1
# Hoặc:
.\start.ps1 -Config 'C:\Tube2Pod config\settings.env'
```

Nếu chính sách máy chặn script, dùng binary trực tiếp với cùng cấu hình:
` .\tube2pod.exe --config 'C:\Tube2Pod config\settings.env' `.
Không cần tắt bảo vệ hệ điều hành. Sau khi chạy, mở địa chỉ owner được in ra
(mặc định `http://localhost:8402`). Đóng tab không dừng server; Ctrl+C trong
terminal dừng server. Máy ngủ/tắt hoặc mất mạng sẽ ngừng phục vụ podcast.
Không có tự khởi động cùng máy hoặc tự chạy nền Windows/macOS.

## Cấu hình và dữ liệu

File UTF-8 (BOM được chấp nhận), mỗi dòng `KEY=VALUE`; bỏ dòng trống và dòng
bắt đầu bằng `#`. Key gồm chữ ASCII, số và `_`, không bắt đầu bằng số.
Khoảng trắng ngoài key/value được bỏ; một cặp nháy đơn/đôi bao value được bỏ.
Không có nội suy biến, escape shell hoặc comment cuối dòng: `$HOME`, `~`,
`$(...)`, dấu `#` trong value đều là ký tự nguyên văn. Không dùng `export`.
Key trùng hay dòng sai gây lỗi có số dòng. Ví dụ:

```text
YTDLP_PATH=C:\Media Tools\yt-dlp.exe
FFMPEG_PATH=C:\Media Tools\ffmpeg.exe
FFPROBE_PATH=C:\Media Tools\ffprobe.exe
DATA_DIR=C:\Tube2Pod data

# Chỉ đặt nếu dùng tên miền HTTPS riêng (ví dụ qua Caddy)
# PUBLIC_BASE_URL=https://podcast.example.com
# Tuỳ chọn: địa chỉ lắng nghe của tính năng chia sẻ tích hợp
# BIND_SHARING=0.0.0.0:8443
```

Biến môi trường không rỗng ưu tiên hơn file, rồi mới đến mặc định. Chạy không
có `--config` giữ chế độ môi trường cũ; các mặc định portable chỉ áp dụng khi
có `--config`. Dùng đường dẫn tuyệt đối cho công cụ và DATA_DIR; launcher đổi
thư mục làm việc sang thư mục gói. Không ghi token/khóa thật vào cấu hình mẫu.

Khi không đặt DATA_DIR, dữ liệu portable nằm ngoài gói:

| OS | Thư mục |
| --- | --- |
| Windows | `%LOCALAPPDATA%\Tube2Pod` |
| macOS | `~/Library/Application Support/Tube2Pod` |
| Linux | `$XDG_DATA_HOME/tube2pod` hoặc `~/.local/share/tube2pod` |

Nâng cấp: dừng server, sao lưu toàn bộ DATA_DIR và file cấu hình, giải nén gói
mới vào thư mục khác, dùng lại cấu hình và DATA_DIR cũ. Không xóa/đổi feed token
hay public URL. Khi nâng từ pipeline cũ, lần chạy đầu xóa các tập queued/running/review cũ
và file của chúng, kể cả audio đã phát hành đang được đọc lại. Các tập khác
giữ audio, transcript, summary và URL. Thử nâng cấp trên bản sao trước.

## Chia sẻ qua tunnel

Trong **Cài đặt → Chia sẻ ra Internet**, chọn **Qua tunnel — không cần cấu hình router**, xác nhận và bật chia sẻ. Chỉ một chế độ được bật: tunnel, IP trực tiếp hoặc tắt; bật một chế độ sẽ tắt chế độ kia. Tube2Pod tải và giám sát cloudflared, chỉ chuyển tiếp tới public router `http://<BIND_PUBLIC>` (mặc định `127.0.0.1:8401`), không đưa admin, owner hay API mobile qua tunnel.

Thông báo đổi địa chỉ qua ntfy được mã hoá và cần bản cập nhật app Tube2Pod trên điện thoại (phát hành riêng). Để nhận thông báo, ghép điện thoại cùng Wi-Fi/LAN: vào **Kết nối → Tạo mã ghép cặp**, rồi quét QR bằng app (mỗi thiết bị một QR mới). Thông báo không đảm bảo tức thì.

Mỗi lần URL đổi, bạn phải theo dõi lại feed trong Apple Podcasts và mất lịch sử nghe. Cloudflare không cam kết gì với Quick Tunnel; điều khoản CDN gói Free cho phép họ giới hạn việc phục vụ audio. Toàn bộ nội dung đi qua Cloudflare ở dạng không mã hoá vì TLS kết thúc tại edge của Cloudflare.

Cấu hình tuỳ chọn: `NTFY_URL` mặc định `https://ntfy.sh`; `CLOUDFLARED_PATH` mặc định `<DATA_DIR>/tools/cloudflared` (thêm `.exe` trên Windows); `TUNNEL_HEALTH_FAIL_MINUTES` mặc định `5` phút. Thứ tự ưu tiên origin: `PUBLIC_BASE_URL` > tunnel > chia sẻ IP trực tiếp > relay.

## Chia sẻ Internet

Mở **Cài đặt → Chia sẻ ra Internet**, rồi bấm **Bật chia sẻ**. Tube2Pod sẽ mở cổng 443 trên router và công khai feed, file MP3 và ảnh bìa qua IP nhà bạn. Tube2Pod dùng UPnP mở TCP 443 với lease 1 giờ, tự làm mới, đồng thời xin và gia hạn chứng chỉ HTTPS.

Nếu router không hỗ trợ UPnP hoặc không tự mở được cổng, chuyển tiếp TCP `443 → <IP LAN>:8443` trên router (nếu đổi `BIND_SHARING`, dùng cổng tương ứng). Cho phép qua tường lửa; không chuyển tiếp 8400–8403 ra Internet. Bấm **Kiểm tra lại** sau khi cấu hình. Nếu máy có IP công khai trực tiếp, mở cổng 443 trên tường lửa và chuyển về cổng chia sẻ.

Bật feed và kiểm tra feed, ảnh bìa, phát và tua MP3 từ 4G/5G hoặc mạng ngoài nhà. Wi-Fi nhà có thể không mở được link công khai nếu router thiếu NAT loopback; localhost không chứng minh truy cập Internet. CGNAT hoặc hai lớp NAT có thể ngăn kết nối vào; hỏi nhà mạng về IPv4 công khai. Cảnh báo IP lệch có thể do VPN và không tự nó chặn xin chứng chỉ.

Khi IP đổi, link cũ không còn dùng được: gửi link mới cho người nghe. App mobile tự cập nhật các feed của máy nhà khi kết nối lại. Khi nâng cấp từ chia sẻ bằng tên miền cũ, chia sẻ tích hợp sẽ tắt; hãy bấm **Bật chia sẻ** lại và gửi link mới cho người nghe. Link Duck DNS cũ sẽ không còn dùng được và bạn có thể xoá tên miền phụ cũ. Sao lưu toàn bộ thư mục dữ liệu chứa khoá chứng chỉ, nên giữ bản sao riêng tư; sao lưu SQLite không chứa các khoá này.

Nếu dùng tên miền riêng, chạy Caddy và đặt `PUBLIC_BASE_URL`; xem [hướng dẫn HTTPS](direct-https.md).

## Linux systemd có sẵn

Gói Linux có `deploy/install-linux-x86_64.sh`, unit và cấu hình mẫu. Đọc README
nguồn cho điều kiện cài công cụ system-wide và backup, rồi chạy:
`sudo deploy/install-linux-x86_64.sh ./tube2pod`.
Installer giữ `/etc/tube2pod/tube2pod.env` và `/var/lib/tube2pod` hiện có, thay
binary/unit và restart. Đây là lựa chọn thay cho launcher foreground.
