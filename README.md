# ![Tube2Pod](docs/images/tube2pod-banner.webp)

**Tiếng Việt (mặc định)** · [English](README.en.md) · [简体中文](README.zh-CN.md)

Tube2Pod biến âm thanh từ video YouTube thành podcast, lưu và phục vụ từ máy tính nhà bạn. Bạn quản lý bằng trình duyệt; người nghe theo dõi podcast trong ứng dụng của họ.

[Cách hoạt động](#how-it-works) · [Demo](#demo) · [Cài đặt](#installation) · [Video](#video) · [Sử dụng](#usage) · [Khắc phục lỗi](#troubleshooting) · [Đóng góp](#development)

<a id="how-it-works"></a>
## Hệ thống vận hành thế nào

```mermaid
flowchart LR
  yt["Video YouTube"] --> home["Máy tính nhà bạn<br/>lấy âm thanh · làm MP3 · tạo feed"]
  home --> share{"Chia sẻ ra Internet"}
  share -->|"Qua tunnel<br/>không cần chỉnh router"| net["Internet"]
  share -->|"Qua IP nhà<br/>cần mở cổng router"| net
  net --> app["App podcast trên điện thoại người nghe"]
  you["Bạn"] -.->|"quản lý bằng trình duyệt trên máy nhà<br/>phần này không ra Internet"| home
```

Feed là đường link mà app podcast theo dõi để tự nhận tập mới. Máy nhà phải bật thì người nghe mới tải được các tập. Chỉ feed, MP3 và ảnh bìa được đưa ra ngoài; phần quản lý không ra Internet.

<a id="demo"></a>
## Bản trình diễn

Ảnh chụp từ ứng dụng thật.

![Thư viện Tube2Pod với một tập đã phát hành](docs/images/demo-library.webp)

<details>
<summary>Xem preview, trình phát và Feed RSS</summary>

![Preview nguồn YouTube thật trong Chrome](docs/images/demo-studio.webp)

![Trình phát Chrome đang ở giây 30 của tập thật](docs/images/demo-player.webp)

![Trang quản lý Feed RSS với URL local dùng cho demo](docs/images/demo-feed.webp)

</details>

<a id="installation"></a>
## Tải và cài đặt

1. Trong [Releases](https://github.com/nguyentrichanhung/Tube2Pod/releases/latest), chọn bộ cài đúng máy trong **Assets**: **Windows x64**, **Ubuntu 24.04 x64**, **Mac Apple Silicon** hoặc **Mac Intel**. Trên Mac, xem loại chip trong menu Apple → **Giới thiệu về máy Mac này**.
2. Mở trực tiếp bộ cài đã tải (Windows `.exe`, Ubuntu `.deb` hoặc macOS `.pkg`), không cần giải nén; sau khi cài, mở **Tube2Pod** từ danh sách ứng dụng.
3. Kết nối Internet và bấm **Cài đặt** để tải công cụ lần đầu. Khi màn hình báo sẵn sàng, bấm **Mở Tube2Pod**.

Các gói Windows và macOS chưa có chữ ký nhà phát hành; xem hướng dẫn cho [Windows](docs/install/windows.md) hoặc [macOS](docs/install/macos.md) nếu hệ điều hành chặn bộ cài.

[Hướng dẫn cài và cấu hình gói portable](docs/guide.md#installation).

<a id="video"></a>
## Video hướng dẫn

Video tiếng Việt khoảng 2 phút đi qua từng bước: cài đặt, tạo show, tạo tập, chia sẻ qua tunnel và theo dõi feed trên điện thoại. [Xem video hướng dẫn Tube2Pod](https://github.com/nguyentrichanhung/Tube2Pod/releases/latest/download/Huong-dan-Tube2Pod.mp4).

<a id="usage"></a>
## Tạo và chia sẻ podcast

1. Mở **Cài đặt**, nhập tên podcast và email bạn sẵn sàng công khai làm tên/email chủ sở hữu, cùng giới hạn thời lượng nguồn. Cả tên và email đều có trong feed được xuất bản.
2. Mở **Show**, tạo show và điền thông tin cùng ảnh bìa.
3. Mở **Tạo tập**, dán URL YouTube có quyền sử dụng, chọn show và bản audio sau khi preview.
4. Nhấn **Tạo tập**, theo dõi hàng đợi và nghe thử khi tập **Sẵn sàng**.
5. Trong **Cài đặt → Chia sẻ ra Internet**, chọn **Bật tunnel** và xác nhận cảnh báo, hoặc chọn **Bật chia sẻ qua IP nhà**. Dùng **Tải lại trạng thái** cho đến khi dải trạng thái ghi **Đang chia sẻ qua tunnel** hoặc **Đang chia sẻ qua IP nhà**. Sau đó vào show → **Feed RSS**, hoàn tất checklist, bật feed và phát hành tập.
6. Trong **Feed RSS**, bấm **Sao chép liên kết** (không dùng nút **Sao chép** trên màn hình chia sẻ) để theo dõi URL feed trong app podcast. Feed dùng IP không dành để gửi lên thư mục Apple Podcasts; khả năng phát trên Apple Podcasts chưa được kiểm chứng.

**Với v0.4.0:** màn hình cũ chưa có thẻ và dải trạng thái. Trong phần tunnel bấm **Bật tunnel** và xác nhận; tải lại trang bằng trình duyệt đến khi thấy **Đã kết nối**. Với IP nhà, trong phần **IP trực tiếp** bấm **Bật**, dùng **Tải lại trạng thái** đến khi **Truy cập từ Internet** báo **Đã xác minh từ Internet**. Địa chỉ IP xuất hiện chưa có nghĩa là đã xác minh. Sau đó tiếp tục với **Feed RSS** như trên. Chỉ một cách chia sẻ được bật tại một thời điểm.

| | Qua tunnel | Qua IP nhà |
|---|---|---|
| Cần chỉnh router | Không | Có (UPnP hoặc mở cổng 443) |
| Địa chỉ | Có thể đổi khi máy khởi động lại | Đổi khi nhà mạng đổi IP |
| Đi qua bên thứ ba | Cloudflare (không mã hoá ở đó) | Không |

Khi địa chỉ đổi, người nghe phải theo dõi lại trong Apple Podcasts và mất lịch sử nghe. Cloudflare không cam kết dịch vụ tunnel và có thể giới hạn việc phục vụ audio. CGNAT có thể chặn chia sẻ qua IP nhà.

Để ghép điện thoại trong cùng Wi-Fi/LAN, vào **Kết nối → Tạo mã ghép cặp** và quét QR bằng app Tube2Pod; tạo QR mới cho mỗi thiết bị. Xem [hướng dẫn chi tiết](docs/guide.md).

<a id="troubleshooting"></a>
## Khắc phục lỗi

| Hiện tượng | Kiểm tra |
| --- | --- |
| Preview/tải YouTube thất bại | Kiểm tra URL, mạng và yt-dlp mới nhất; xem log nếu nguồn bị timeout hoặc thay đổi. |
| Không bật được feed | Hoàn tất checklist show, chủ sở hữu, ảnh bìa và kiểm tra địa chỉ công khai. |
| Feed không mở ngoài nhà | Kiểm tra trạng thái chia sẻ, IP, router và tường lửa; thử từ mạng ngoài nhà. |
| Không ghép được điện thoại | Kết nối cùng LAN và tạo QR mới nếu mã đã dùng hoặc hết hạn. |
| Tunnel không chia sẻ được | Kiểm tra mạng, chờ tự thử lại và xem **Hoạt động gần đây**. |

Với lỗi media tool, ffmpeg hoặc cổng, xem [hướng dẫn khắc phục lỗi](docs/guide.md#troubleshooting).

<a id="development"></a>
## Dành cho người đóng góp

```mermaid
flowchart TB
  browser["Trình duyệt chủ máy"] --> owner["Web chủ máy<br/>127.0.0.1:8402"]
  admin["Web quản trị<br/>127.0.0.1:8400"] -.->|"dùng chung route"| routes["Route quản trị"]
  owner -.->|"dùng chung route"| routes
  routes --> queue["Hàng đợi worker"]
  queue --> tools["yt-dlp · ffmpeg/ffprobe"]
  tools --> data["SQLite + thư mục dữ liệu"]
  listener["Người nghe"] --> tunnel["cloudflared Quick Tunnel"]
  tunnel --> public["Listener công khai<br/>127.0.0.1:8401"]
  listener --> https["HTTPS chia sẻ<br/>0.0.0.0:8443 + UPnP + ACME"]
  public -.->|"dùng chung route"| publicroutes["Public router"]
  https -.->|"dùng chung route"| publicroutes
  publicroutes --> data
  ntfy["ntfy"] --> mobile["App mobile"]
  mobile <--> api["Mobile API LAN<br/>0.0.0.0:8403"]
```

Các thư mục chính: `src/web`, `src/services`, `src/worker`, `templates`, `apps/mobile`.

```sh
cargo build --release --locked --bin tube2pod
cargo test --locked --all-targets
cargo fmt --all -- --check
# Cần ffmpeg/ffprobe thực trong PATH hoặc biến *_PATH
cargo test --locked --bin tube2pod real_media_conversion_with_spaces -- --ignored
```

Xem [hướng dẫn phát triển và đóng gói](docs/guide.md#development).

Khi báo lỗi, ghi OS/kiến trúc, cách chạy, phiên bản công cụ, bước tái hiện và log đã bỏ bí mật. Không đưa token ghép thiết bị, khóa hoặc dữ liệu riêng vào issue. Với sửa code, chạy kiểm tra liên quan và mô tả kết quả trong PR.

## Giấy phép

Mã nguồn dùng [Apache License 2.0](LICENSE). Chỉ tải và phân phối nội dung bạn có quyền sử dụng.
