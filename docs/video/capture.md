# Danh sách ảnh cần chụp

Viewport 1600×900, giao diện sáng, lưu vào `/tmp/t2p-video/shots/<tên>`. App chạy bằng cấu hình thử
`/tmp/t2p-video/tube2pod.env` (`DATA_DIR=/tmp/t2p-video/data`), chủ sở hữu "Tube2Pod Demo" / `demo@example.com`.
Mở app tại `http://localhost:8402`.

| Ảnh | Nguồn | Thao tác trước khi chụp |
|---|---|---|
| `01-banner.png` | `docs/images/tube2pod-banner.webp` | căn giữa trên nền app |
| `02-diagram.png` | sơ đồ "Hệ thống vận hành thế nào" trong README (GitHub) | cuộn tới sơ đồ |
| `03-releases.png` | `https://github.com/nguyentrichanhung/Tube2Pod/releases/latest` | cuộn tới danh sách gói |
| `03-setup.png` | trang thiết lập của app (`desktop_setup`) | trạng thái "Tube2Pod đã sẵn sàng" |
| `04-settings.png` | `/settings` | đã điền chủ sở hữu |
| `05-shows.png` | `/shows` | có một show |
| `05-show-detail.png` | trang show | có ảnh bìa |
| `06-studio.png` | `/` | đã dán link mẫu, preview hiện |
| `06-episode.png` | trang tập | tập Sẵn sàng, trình phát hiện |
| `07-sharing-off.png` | `/settings/sharing` | chưa chia sẻ |
| `07-sharing-on.png` | `/settings/sharing` | tunnel Online (snapshot test nếu không bật thật) |
| `08-sharing-ip.png` | `/settings/sharing` | thẻ "Qua IP nhà" nổi bật |
| `09-feed.png` | trang Feed RSS của show | checklist đã xong |
| `10-connection.png` | `/connection` | chưa tạo mã (không chụp QR thật) |
| `11-library.png` | `/library` | có tập đã phát hành |
| `12-activity.png` | `/settings/sharing` | cuộn tới "Hoạt động gần đây" |

Rà dữ liệu riêng trước khi ghép: token trong link feed, IP LAN, đường dẫn home, URL tunnel thật.
Vùng cần che ghi vào `masks.txt` (`<ảnh>: x,y,w,h`).
