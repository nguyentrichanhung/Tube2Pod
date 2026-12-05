# Tube2Pod Remote Publisher (TRP) — review kiến trúc và thiết kế

Ngày: 05/12/2026. Trạng thái: chủ dự án đã đồng ý hướng và phần thiết kế tóm tắt trong hội thoại. Builder check độc lập đã xong; câu hỏi được trả lời trong tài liệu. Chủ dự án đã duyệt tài liệu đầy đủ ngày 05/12/2026.

Đây là review và thiết kế. Không có test nào đã chạy để chứng minh thiết kế này. Mọi chỗ ghi "chưa kiểm chứng" là giả thuyết, phải qua PoC (§19).

Quy ước nhãn:
- **[Repo]**: đã đọc trong mã nguồn ngày 05/12/2026.
- **[Nguồn]**: tài liệu chính thức, có link.
- **[Giả thuyết]**: chưa kiểm chứng.
- **[Đề xuất]**: quyết định thiết kế.

---

## 1. Tóm tắt

**Câu hỏi.** Kiến trúc nào đơn giản, an toàn và tin cậy nhất để Tube2Pod chạy sau NAT hoặc CGNAT vẫn phục vụ được MP3 lớn cho Apple Podcasts? Điều kiện: không bắt tạo tài khoản, không bắt cài tunnel bằng tay, không mở cổng router, không tốn phí định kỳ, và báo cho người dùng khi URL đổi.

**Kết luận.**

1. **Các yêu cầu xung đột nhau.** Khi máy sau CGNAT và không có máy chủ riêng, điểm truy cập công khai bắt buộc là hạ tầng miễn phí của bên thứ ba. Các hạ tầng loại này có mấy điểm chung:
   - Không cam kết uptime.
   - URL tạm thời, đổi khi kết nối lại.
   - Điều khoản có thể hạn chế việc phục vụ audio.

   Kênh báo URL mới cũng phải nằm ngoài máy nhà và luôn hoạt động. Không có kiến trúc nào thoả đủ cả 15 yêu cầu mà lại có một URL feed cố định.
2. **Chủ dự án đã chọn phạm vi A, và nghe bằng Apple Podcasts** (không phải trình phát trong app Tube2Pod; app chỉ là kênh nhận URL mới và hỗ trợ theo dõi lại). Người nghe duy nhất là chính chủ máy, trên iPhone đã cài app Tube2Pod và đã ghép cặp qua LAN. Nhờ vậy, app được dùng làm kênh nhận URL mới.
3. **MVP đã chọn: Quick Tunnel tạm thời + báo URL mới qua ntfy (A2).**
   - Tube2Pod tự tải và giám sát `cloudflared`. Tunnel chỉ trỏ vào public router đã có.
   - URL mới phải qua kiểm tra feed, HEAD và Range trước khi được công bố.
   - URL mới được mã hoá rồi đăng lên một topic ntfy bí mật. App đọc topic, báo cho người dùng và giúp theo dõi lại feed trong Apple Podcasts.
4. **Giá phải trả, ghi rõ cho người dùng:**
   - Mỗi lần URL đổi, phải theo dõi lại feed trong Apple Podcasts và mất lịch sử nghe.
   - Cloudflare không cam kết gì với Quick Tunnel. Điều khoản CDN gói Free cho phép họ giới hạn việc phục vụ audio.
   - Toàn bộ nội dung đi qua Cloudflare ở dạng không mã hoá (TLS kết thúc tại edge của Cloudflare).
5. **Bản mở rộng (A3, tuỳ chọn):** một Worker miễn phí làm URL feed cố định. Bản này cần tài khoản Cloudflare, nên chỉ là tuỳ chọn.
6. **Chặn trước khi viết code:** PoC P0 (§19). Nếu Apple Podcasts không theo dõi được feed `trycloudflare.com` hoặc không phát được file khoảng 1 GB, thì dừng lại.

---

## 2. Phân tích codebase hiện có [Repo]

| Mảng | Hiện trạng | Dùng cho TRP |
|---|---|---|
| Ngôn ngữ, runtime | Rust 2021 (rust-version 1.85), tokio, axum 0.8, Askama + HTMX. Có một binary `tube2pod` và một binary `tube2pod-relay`. | Giữ nguyên |
| Dữ liệu | SQLite (sqlx, migrations `0001`–`0007`). Bảng `shows`, `episodes`, `settings`, `stage_events`, `devices` | Dùng `settings` cho registry; thêm bảng sự kiện (§18) |
| Pipeline | yt-dlp → ffmpeg → MP3, tool tải qua `src/setup/tools.rs`: URL cố định, kiểm sha256, retry khi gặp 429/5xx | Thêm `cloudflared`. Cần làm thêm: hiện `install` cài mọi tool một lượt từ setup wizard, chưa có đường tải một tool theo yêu cầu; định dạng chỉ có Raw/Zip/TarXz (TarXz chỉ Linux) nên cần thêm giải nén `.tgz` cho macOS; bước kiểm version gọi `-version`, `cloudflared` dùng `--version`; uninstall hiện chưa xoá thư mục tool [Repo, theo builder check] |
| Listener | Admin `8400`, public `8401`, owner `8402`: đều bắt buộc loopback (`parse_loopback_bind`). LAN `8403`: TLS, dành cho mobile đã ghép cặp | Tunnel trỏ vào `127.0.0.1:8401` |
| Public router (`src/web/public.rs`) | Chỉ có `/feed/{file}`, `/audio/{token}/{file}`, `/cover/{file}`, `/healthz`. Audio và cover phục vụ bằng `tower_http::ServeFile`, có Range và HEAD. ETag tự tính + `If-None-Match` chỉ có ở feed và cover; audio chỉ có `Last-Modified` của `ServeFile`. `Cache-Control`: audio/cover `public, max-age=31536000, immutable`, feed `public, max-age=300`. `resolve_contained` canonicalize đường dẫn và bắt buộc nằm trong `DATA_DIR` | Tái dùng nguyên, không thêm route |
| Feed (`src/services/feed.rs`) | iTunes RSS. GUID `isPermaLink=false`, không đổi. Origin lấy từ `effective_public_base_url()` mỗi request, không lấy từ header `Host` | URL trong feed tự đổi theo tunnel |
| Token | Feed token 43 ký tự URL-safe, so sánh constant-time. Đổi token có trong UI | Dùng làm quyền truy cập |
| Chia sẻ tích hợp (`src/services/sharing/`) | Chia sẻ qua IP công khai: UPnP (`igd-next`), chứng chỉ IP Let's Encrypt (`instant-acme`), runtime khoảng 3.900 dòng, `Status`, `AddressChange`, `previous_origins`, thông báo đổi địa chỉ trên trang Chia sẻ và trang Feed, transition lock, retire worker | Tái dùng mô hình trạng thái, lịch sử origin và thông báo. Thêm chế độ tunnel |
| Relay tự viết (`src/relay`, `tube2pod-relay`) | Máy nhà kết nối ra ngoài tới relay. Relay chuyển public/admin theo SNI. Cần VPS, tên miền và chứng chỉ của người vận hành | Không dùng trong MVP. Là cơ sở cho A6 |
| Mobile (`apps/mobile`, Flutter) | Đã là trình phát podcast: `HomePlayer` native, danh sách `subscribed_feed_urls`, `subscribe()`/`readFeed()`. Ghép cặp qua QR trên LAN, `flutter_secure_storage`, `shared_preferences`. `rewriteFeedOrigins` đã thay được origin cũ trong các feed đã lưu. Mobile API trả `public_origin` và danh sách origin cũ | Tái dùng ghép cặp, secure storage và `rewriteFeedOrigins` |
| Thông báo | Chỉ có banner trong web UI (đổi IP). Không có desktop notification hay push | Thêm kênh ntfy |
| Vòng đời | Chạy foreground bằng launcher hoặc systemd trên Linux, `shutdown_http` thì tắt sharing. Có `--uninstall` | Tắt `cloudflared` khi shutdown, uninstall thì xoá binary |
| Hệ điều hành | Windows x64, Linux x64, macOS arm64/x64 | `cloudflared` có bản cho cả bốn (§5) |

**Nợ kỹ thuật và ràng buộc liên quan:**
- Chưa ai kiểm chứng Apple Podcasts nhận feed dạng IP (Task 0 của chia sẻ IP chưa chạy).
- Thiết kế 04/12 ghi "Relay hoặc tunnel để vượt CGNAT: không làm". Tài liệu này đảo ngược điểm đó, chủ dự án đã đồng ý.
- `runtime.rs` đã rất lớn. Phần tunnel nên là module riêng (§18). `previous_origins`, `AddressChange` và transition lock hiện nằm trong `sharing::Runtime` gắn với IPv4 (`Status.address: Option<Ipv4Addr>`), nên tái dùng chúng nghĩa là phải refactor `runtime.rs` trước — kế hoạch phải tính phần này.

---

## 3. Yêu cầu và ràng buộc

| # | Yêu cầu | A2 (MVP) | Ghi chú |
|---|---|---|---|
| 1 | Không mở cổng | Đạt | Chỉ có kết nối đi ra |
| 2 | Không cần IP tĩnh/công khai | Đạt | |
| 3 | Chạy được sau NAT/CGNAT | Đạt, có giả định | Cần kết nối ra được Cloudflare. QUIC/UDP 7844, hoặc HTTP/2 nếu UDP bị chặn [Giả thuyết: kiểm ở P0] |
| 4 | Không bắt tạo tài khoản | Đạt | Quick Tunnel và ntfy.sh đều không cần tài khoản |
| 5 | Không bắt cài VPN/tunnel bằng tay | Đạt | Binary được tải và kiểm sha256 tự động |
| 6 | Không cần tên miền | Đạt | |
| 7 | Không phí định kỳ | Đạt | |
| 8 | MP3 nằm ở máy nhà | Đạt | |
| 9 | Chỉ truyền audio khi có request | Đạt | Tunnel vẫn giữ kết nối điều khiển khi rảnh (§7.4) |
| 10 | File 12 giờ, trên 1 GB | Chưa biết | Phụ thuộc Cloudflare (§10). Kiểm ở P0 |
| 11 | Tương thích Apple Podcasts | Chưa biết | Kiểm ở P0 |
| 12 | Phát hiện URL đổi | Đạt | Tube2Pod tự sinh ra URL nên biết ngay khi đổi |
| 13 | Báo URL mới đã kiểm tra | Đạt có điều kiện | App cần chạy (lúc mở hoặc khi iOS cho chạy nền) |
| 14 | Tự khôi phục kết nối | Đạt | Nhưng khôi phục thường kéo theo URL mới |
| 15 | Tốn ít tài nguyên | Đạt có điều kiện | `cloudflared` nặng 20–55 MB trên đĩa. RAM cần đo ở P0 |

**Xung đột cần nói rõ:**
- **(a) URL ổn định ↔ yêu cầu 4, 6, 7.** Để giữ được subscription, URL cũ phải còn sống để trả 301 kèm `<itunes:new-feed-url>` trong ít nhất bốn tuần [Nguồn: Apple, *Change the RSS feed URL*]. Một URL tạm đã chết thì không trả 301 được. Muốn có URL ổn định, cần một điểm luôn chạy dưới quyền mình, tức là tài khoản (A3) hoặc máy chủ và tên miền (A6).
  → Cách nới nhỏ nhất: chấp nhận theo dõi lại mỗi lần URL đổi và có công cụ hỗ trợ, URL ổn định để thành tuỳ chọn.
- **(b) Báo tới iPhone ở ngoài ↔ không có hạ tầng ngoài.** Máy nhà không nói chuyện trực tiếp được với iPhone ở ngoài. Bắt buộc có một điểm trung gian luôn chạy.
  → Cách nới nhỏ nhất: dùng ntfy.sh công cộng, không cần tài khoản, payload mã hoá đầu-cuối, chỉ giữ tin khoảng 12 giờ.
- **(c) "Không bên thứ ba thấy nội dung" ↔ tunnel.** Quick Tunnel kết thúc TLS tại Cloudflare. Yêu cầu không cấm điều này, nhưng người dùng phải được biết.

---

## 4. Review phê phán kiến trúc đề xuất ban đầu

| Điểm trong đề xuất ban đầu | Đánh giá | Thay đổi |
|---|---|---|
| "Podcast Public Gateway" gồm RSS Feed Engine, Audio Streaming Server, Artwork Server | Trùng với public router và `feed.rs` đã có | Không viết mới. Tunnel trỏ vào `8401` |
| Tunnel Provider Abstraction với 3 provider | Quá sớm. Chưa có provider thứ hai nào dùng được: localhost.run free đổi tên sau vài giờ, Pinggy free đổi URL ngẫu nhiên | Chỉ một provider. Khi có provider thứ hai thì tách trait |
| Reverse SSH (localhost.run, Pinggy) | Windows/macOS/Linux đều có OpenSSH, nhưng không có lợi hơn Quick Tunnel: cũng không cam kết và URL cũng đổi | Loại khỏi MVP |
| "Local Network Provider" | Đã có LAN `8403` và mobile | Không cần thêm |
| Public URL Registry (URL, revision, history) | Đúng hướng. `previous_origins` và `AddressChange` đã làm một phần | Mở rộng thêm `rev` tăng đơn điệu |
| Notification: In-app, Desktop, Remote tuỳ chọn | Thiếu kênh duy nhất giải được bài toán "iPhone ở ngoài nhà" | Kênh remote (ntfy, đã mã hoá) là kênh **bắt buộc** cho MVP. Desktop để sau |
| Giữ GUID thì giữ được lịch sử nghe | Sai. Theo dõi một URL mới là một subscription mới. Apple chỉ tự chuyển khi có 301 + `new-feed-url` | Ghi rõ là sẽ mất lịch sử |
| On-demand publishing | Không làm được nếu không có control plane luôn chạy (§7.4) | Bỏ |

---

## 5. Nghiên cứu công nghệ và nguồn đã kiểm chứng

Các nguồn dưới đây truy cập ngày 05/12/2026.

| Công nghệ | Khả năng (đã kiểm chứng) | Giới hạn, điều khoản | Phù hợp |
|---|---|---|---|
| Cloudflare Quick Tunnel | URL `trycloudflare.com` tạm thời. Không cần tài khoản hay tên miền [1] | Không cam kết uptime. Tối đa 200 request đồng thời, vượt thì trả `429`. Không hỗ trợ SSE [1]. Điều khoản CDN: ngoài gói Enterprise, Cloudflare có thể giới hạn khi dùng CDN để phục vụ "audio files, or other large files" mà không mua dịch vụ trả phí [2] | **Có, cho MVP**, kèm rủi ro điều khoản |
| `cloudflared` | Bản 2026.12.0 (03/12/2026). Có asset cho `linux-amd64` (~40 MB), `darwin-arm64.tgz` (~20 MB), `darwin-amd64.tgz` (~22 MB), `windows-amd64.exe` (~56 MB) [3]. Metrics server có endpoint `/quicktunnel` trả `{"hostname":…}` [4]. Giấy phép Apache 2.0 [3] | Binary lớn | Có |
| localhost.run | SSH, không cần tài khoản (user `nokey`) [5] | "Free domains change after a few hours". Muốn giữ tên phải upload SSH key lên admin portal, tức là có tài khoản [5] | Kém hơn Quick Tunnel |
| Pinggy | `ssh -p 443 -R0:localhost:8000 free.pinggy.io`, URL ngẫu nhiên. Tên tuỳ chỉnh thuộc gói Pro [6] | Không tìm được trang giới hạn của gói free (trang pricing trả 404 khi truy cập) | Kém. Không đủ thông tin |
| ngrok | Gói free cần tài khoản và authtoken [Giả thuyết: không truy cập trong phiên này] | Vi phạm yêu cầu 4 | Loại |
| ntfy.sh | Publish và subscribe qua HTTP, không cần tài khoản. Topic tạo khi dùng. Tên topic là công khai, nên phải khó đoán [7]. Tin được cache 12 giờ (mặc định). Server log tên topic và IP. Mã nguồn mở Apache 2.0/GPLv2, tự host được [8] | Giới hạn tần suất cho người không có tài khoản: chưa đọc trang cụ thể [Giả thuyết: một tin mỗi vài giờ là quá thấp để bị chặn] | **Có**, làm kênh báo URL |
| Let's Encrypt chứng chỉ IP | IPv4 và IPv6, profile `shortlived` 160 giờ [9] | Cần một cổng vào (443) | Chỉ dùng cho A4/A5 |
| WebRTC, ICE/STUN/TURN, libp2p, QUIC P2P | Vượt NAT giữa hai peer tự viết | Apple Podcasts chỉ lấy feed/enclosure qua HTTP(S). Không có cách đưa transport P2P vào Apple Podcasts | **Loại** cho client Apple |
| Apple Podcasts | Feed phải công khai (không mật khẩu), theo RSS 2.0. Server hỗ trợ HEAD và byte-range. GUID không bao giờ đổi [10]. Đổi URL: 301 + `<itunes:new-feed-url>` ít nhất 4 tuần [11] | Không có tài liệu về: host tạm thời, file trên 12 giờ, feed được refresh trên thiết bị hay trên server | Có, kèm PoC |

Nguồn:
1. Cloudflare, *Quick Tunnels*: https://developers.cloudflare.com/tunnel/get-started/quick-tunnels/
2. Cloudflare, *Service-Specific Terms — Application Services* (mục CDN): https://www.cloudflare.com/service-specific-terms-application-services/
3. GitHub `cloudflare/cloudflared` releases/latest (API): https://github.com/cloudflare/cloudflared/releases
4. `cloudflared/metrics/metrics.go`, handler `/quicktunnel`: https://github.com/cloudflare/cloudflared/blob/master/metrics/metrics.go
5. localhost.run FAQ: https://localhost.run/docs/faq
6. Pinggy docs: https://pinggy.io/docs/
7. ntfy, *Getting started*, *Publishing*: https://docs.ntfy.sh/ , https://docs.ntfy.sh/publish/
8. ntfy FAQ (privacy, cache, license): https://docs.ntfy.sh/faq/
9. Let's Encrypt, *6-day and IP Address Certificates are Generally Available* (15/01/2026): https://letsencrypt.org/2026/01/15/6day-and-ip-general-availability
10. Apple, *Podcast requirements*: https://podcasters.apple.com/support/823-podcast-requirements
11. Apple, *Change the RSS feed URL*: https://podcasters.apple.com/support/837-change-the-rss-feed-url

---

## 6. Các kiến trúc thay thế

Bảy hướng đã được xét. A1–A6 dùng được với Apple Podcasts. A7 được ghi lại để giải thích vì sao bị loại.

### A1 — MVP tối giản: Quick Tunnel, URL chỉ hiện trong UI
- **Cách chạy:** Tube2Pod chạy `cloudflared` và hiện URL ở trang Chia sẻ, trang Feed và trên mobile khi kết nối qua LAN.
- **Phụ thuộc ngoài:** Cloudflare. **Thiết lập:** không. **Chi phí:** 0.
- **Giới hạn:** khi ở ngoài nhà, không có cách biết URL mới. Chỉ biết khi về nhà hoặc khi mở web admin.
- **Độ phức tạp:** thấp.

### A2 — Quick Tunnel + báo URL mới qua ntfy, mã hoá (MVP đã chọn)
Xem §16.

### A3 — A2 + URL feed cố định qua Worker (bản mở rộng)
- **Cách chạy:** một Cloudflare Worker trên `<tên>.workers.dev` trả `302` tới tunnel hiện tại. Máy nhà đẩy URL mới vào Worker qua API có ký.
- **Phụ thuộc ngoài:** tài khoản Cloudflare free. **Chi phí:** 0 trong hạn mức free.
- **Được:** URL feed không đổi.
- **Chưa biết:** Apple có lưu URL gốc khi gặp `302` hay đổi theo URL đích. RFC không cho phép client lưu đích của 302, nhưng Apple không công bố cách họ xử lý.
- Vi phạm yêu cầu 4, nên chỉ là tuỳ chọn.

### A4 — IPv6 trực tiếp, Quick Tunnel dự phòng
- **Cách chạy:** dùng IPv6 công khai, mở pinhole trên router bằng UPnP IGDv2 hoặc PCP, cấp chứng chỉ IPv6 của Let's Encrypt [9]. Không có IPv6 thì chuyển sang Quick Tunnel.
- **Được:** audio không đi qua bên thứ ba.
- **Phụ thuộc:** router hỗ trợ pinhole, mạng di động và (có thể) server của Apple dùng được IPv6.
- **Độ phức tạp:** cao. Phải sửa `network.rs` (hiện chỉ IPv4), `public_ip.rs` và `tls.rs`.

### A5 — IP trực tiếp + UPnP (đã có trên `main`)
- Đã làm xong. Hỏng khi gặp CGNAT, khi UPnP tắt, hoặc khi cổng 443 đã bị dùng (đã gặp ở mạng nhà chủ dự án).
- Feed dạng IP chưa được kiểm chứng với Apple.
- Giữ lại làm chế độ "IP trực tiếp".

### A6 — Relay riêng (`tube2pod-relay` đã có)
- **Cách chạy:** VPS + tên miền + chứng chỉ. Máy nhà giữ kết nối điều khiển ra relay.
- **Được:** URL ổn định, có 301, giữ được subscription. Relay có thể gửi báo URL.
- **Giá:** VPS và tên miền tốn phí định kỳ, nên vi phạm yêu cầu 6 và 7.
- Có sẵn code relay. Không phải MVP.

### A7 — Truyền P2P (WebRTC/libp2p) tới trình phát tự viết
- Không cần relay cho media nếu đục được NAT. Nhưng Apple Podcasts không dùng được, nên vi phạm yêu cầu 11.
- Ghi nhận vì kỹ thuật thú vị, nhưng **không phù hợp với client Apple native**.

### Luồng chung của A1/A2/A3 (sơ đồ hệ thống)

```mermaid
flowchart LR
  subgraph Home[Máy nhà — Tube2Pod]
    PR[Public router :8401<br/>/feed /audio /cover /healthz]
    SUP[Tunnel supervisor]
    CF[cloudflared]
    REG[(Registry: origin, rev)]
    NOTI[Publisher ntfy]
    ADM[Admin/Owner :8400/:8402<br/>loopback]
    MP3[(MP3 + SQLite)]
    SUP --> CF
    CF -->|HTTP| PR
    PR --> MP3
    SUP --> REG --> NOTI
  end
  CF ==>|outbound QUIC/HTTP2| EDGE[Cloudflare edge<br/>*.trycloudflare.com]
  APP[Apple Podcasts<br/>iPhone] -->|HTTPS| EDGE
  NOTI -->|POST payload mã hoá| NTFY[(ntfy.sh topic bí mật)]
  T2P[App Tube2Pod<br/>iPhone] -->|poll| NTFY
  T2P -.->|mở / copy URL| APP
  W[Worker workers.dev<br/>chỉ A3] -.->|302| EDGE
```

Sequence của từng luồng nằm ở §8. Phần chung: phát hiện và báo URL mới ở §12, sự cố ở §14.

| | A1 | A2 | A3 | A4 | A5 | A6 | A7 |
|---|---|---|---|---|---|---|---|
| Phụ thuộc ngoài | Cloudflare | Cloudflare, ntfy.sh | + tài khoản CF | Router IPv6, LE | Router UPnP, LE | VPS, tên miền | STUN/TURN |
| Người dùng phải làm | 0 | Ghép cặp LAN (đã có) | Tạo tài khoản, API token | 0 nếu router hỗ trợ | 0 nếu có UPnP | Thuê VPS, DNS | Cài player |
| Chi phí | 0 | 0 | 0 | 0 | 0 | Có | 0 / TURN có phí |
| Bên thứ ba thấy nội dung | Có (CF) | Có (CF). ntfy không thấy | Có (CF) | Không | Không | Không, nếu relay chỉ chuyển SNI | Không |
| Dùng lại code | Cao | Cao | Cao | Trung bình | Toàn bộ | Toàn bộ relay | Không |
| Độ phức tạp | Thấp | Trung bình | Trung bình | Cao | Đã xong | Trung bình (vận hành) | Rất cao |

---

## 7. Phân tích chuyên đề

### 7.1 Tương thích Apple Podcasts

| Câu hỏi | Trạng thái |
|---|---|
| Theo dõi feed cá nhân bằng URL | Có trong ứng dụng ("Follow a Show by URL"). Không cần nộp vào thư mục Apple Podcasts Connect. [Giả thuyết dựa trên tính năng đã biết. Trang hướng dẫn chưa mở được trong phiên này. Kiểm ở P0] |
| Yêu cầu khi nộp thư mục và khi theo dõi bằng URL | Yêu cầu nộp thư mục [10] (URL ổn định, artwork, v.v.) không áp dụng cho theo dõi URL. Chỉ phần HTTP (HEAD, Range, feed công khai) là chung |
| Hostname tạm thời | Không có tài liệu. Kiểm ở P0-1 |
| Feed có token trong path | Path `/feed/{token}.xml` không phải mật khẩu HTTP, nên phù hợp với "publicly addressable" [10] |
| Redirect cho feed và audio | 301 + `new-feed-url` được hỗ trợ cho việc đổi URL [11]. 302 chưa có tài liệu (liên quan A3) |
| HEAD, Range | Bắt buộc [10]. Repo đã hỗ trợ [Repo] |
| Tải tiếp sau khi đứt, file trên 1 GB, tập trên 12 giờ | Không có tài liệu. Kiểm ở P0-1 và P0-4 |
| Enclosure đổi URL nhưng GUID giữ nguyên | Apple khuyên GUID không đổi kể cả khi enclosure đổi [11]. Trong cùng một subscription, tập không bị nhân đôi |
| Giữ lịch sử khi đổi URL feed | Chỉ khi có 301 từ URL cũ [11]. Với A1/A2, URL cũ đã chết nên **không giữ được** |
| Feed refresh ở thiết bị hay ở server Apple | Không có tài liệu. Kiểm ở P0-2. Nếu server Apple refresh: nó cũng phải tới được tunnel, và feed URL bị lộ cho Apple (chấp nhận được) |

**Phần tự động hoá được:** phát hiện URL, kiểm tra URL, phát hành URL, và đưa URL mới lên iPhone. **Phần cần người dùng:** bấm theo dõi lại trong Apple Podcasts, và bỏ theo dõi feed cũ.

### 7.2 Ổn định URL

- Hạ tầng tối thiểu để có URL RSS ổn định là một điểm HTTP(S) luôn chạy, với tên mình kiểm soát lâu dài, trả được 301/302. Các lựa chọn:
  - Worker free: cần tài khoản.
  - Relay/VPS: tốn phí.
  - Tên miền riêng: tốn phí. Hoặc DDNS free kèm cổng vào nhà, nhưng không chạy được sau CGNAT.
- Dưới bộ yêu cầu 1–7, **không thể** có URL ổn định: mọi tên ổn định đều cần hoặc tài khoản, hoặc phí, hoặc cổng vào.
- "Stable metadata endpoint" qua ntfy giải được việc tìm URL mới cho **app Tube2Pod**. Nó không giải được việc giữ subscription cho **Apple Podcasts**, vì Apple không đọc ntfy.

### 7.3 Truyền file lớn

| Mục | Hiện trạng / đánh giá |
|---|---|
| Không nạp cả file vào RAM | `ServeFile` stream theo chunk [Repo] |
| Range, `Content-Range`, `206`, `416` | `tower-http` `ServeFile` xử lý. Có test `bytes=0-2` [Repo] |
| Validator | Audio: chỉ `Last-Modified` từ `ServeFile`, không có ETag [Repo]. Feed/cover: ETag tự tính. Đủ cho tải tiếp bằng Range |
| Đứt rồi tải tiếp | Client gửi lại Range. Server không giữ trạng thái |
| Timeout của proxy | Cloudflare có timeout chờ header phản hồi từ origin. File tĩnh trả header ngay, nên không vướng. Thời gian truyền body dài chưa có số liệu cho Quick Tunnel [Giả thuyết: kiểm ở P0-4, tải hết 1 GB qua 4G] |
| Đồng thời | Giới hạn 200 request in-flight [1]. Một người nghe thì không chạm tới |
| Backpressure, file descriptor | Hyper/tokio có backpressure. Mỗi request một fd và đóng khi xong |
| Băng thông lên | Ví dụ: 1 GB qua đường lên 20 Mbit/s mất khoảng 7 phút. Đây là giới hạn vật lý, không phải lỗi |
| Giới hạn băng thông | MVP không thêm. Có thể thêm giới hạn số stream đồng thời ở tầng supervisor nếu P0 thấy cần |
| Điều khoản | Rủi ro [2]. Một người dùng thì lưu lượng thấp, nhưng **không có bảo đảm**. Giao diện phải ghi rõ, không vượt rào |

### 7.4 Publish theo nhu cầu

- Ba trạng thái khác nhau:
  - **(i)** Có kết nối điều khiển rảnh: `cloudflared` giữ kết nối tới edge, gần như không có lưu lượng.
  - **(ii)** Đang truyền audio.
  - **(iii)** Ngắt hẳn.
- Muốn Apple Podcasts khởi tạo được request ở trạng thái (iii), phải có một thứ luôn online nhận request rồi "đánh thức" máy nhà. Thứ đó chính là control plane bên ngoài (A3/A6).
- Thêm nữa, tắt tunnel thì Quick Tunnel cấp URL mới khi bật lại.
- **Kết luận:** không làm. Ở MVP, tunnel chạy liên tục khi chế độ tunnel bật. Không có audio thì không có lưu lượng media (yêu cầu 9 vẫn đạt), nhưng vẫn có kết nối mở.

### 7.5 Bảo mật
Xem §13.

---

## 8. Luồng mạng và dữ liệu (A2)

### Theo dõi feed và tải MP3

```mermaid
sequenceDiagram
  participant AP as Apple Podcasts
  participant E as Cloudflare edge
  participant C as cloudflared
  participant P as Public router :8401
  AP->>E: GET https://x.trycloudflare.com/feed/{token}.xml
  E->>C: (qua kết nối outbound đã mở)
  C->>P: GET /feed/{token}.xml
  P-->>AP: 200 RSS (enclosure = https://x…/audio/{token}/{uuid}.mp3, GUID cố định)
  AP->>E: HEAD /audio/{token}/{uuid}.mp3
  P-->>AP: 200, Content-Length, Accept-Ranges, Last-Modified
  loop tải / tua / tải tiếp
    AP->>E: GET Range: bytes=a-b
    P-->>AP: 206 Content-Range (stream từ đĩa)
  end
```

### Khôi phục tunnel và báo URL mới

```mermaid
sequenceDiagram
  participant S as Supervisor
  participant C as cloudflared
  participant R as Registry (SQLite)
  participant N as ntfy.sh
  participant M as App Tube2Pod
  participant AP as Apple Podcasts
  C--xS: tiến trình thoát / health fail
  S->>S: TUNNEL_DISCONNECTED, backoff
  S->>C: khởi động lại (TUNNEL_RECONNECTING)
  C-->>S: /quicktunnel → hostname mới
  S->>S: kiểm tra từ ngoài: /healthz, feed, HEAD, Range bytes=0-1
  alt đạt
    S->>R: lưu origin + rev+1 (một transaction)
    S->>S: PUBLIC_URL_CHANGED, RSS_URL_CHANGED, TUNNEL_RECOVERED
    S->>N: POST payload AEAD {origin, rev, ts}
    N-->>S: 200 → ghi delivered
    M->>N: poll (mở app / chạy nền)
    M->>M: giải mã, kiểm rev > rev đã biết
    M->>M: rewriteFeedOrigins, hiện "Địa chỉ đã đổi"
    M->>AP: mở theo dõi URL mới (deep link hoặc copy)
  else không đạt
    S->>S: PUBLISHING_UNAVAILABLE, thử lại với backoff
  end
```

Nếu hostname mới trùng hostname đã lưu (ví dụ chỉ mất kết nối tới edge một lúc mà tiến trình không chết): phát `TUNNEL_RECOVERED`, không phát `PUBLIC_URL_CHANGED`, không gửi thông báo.

---

## 9. Tương thích Apple Podcasts
Xem §7.1. Tóm lại: mọi điểm cốt lõi chưa có tài liệu đều được đưa vào PoC P0, và P0 chặn mọi việc phía sau.

## 10. Truyền file lớn
Xem §7.3. Rủi ro chính không nằm ở code Tube2Pod mà ở (a) đường lên của nhà, (b) giới hạn hoặc điều khoản của Quick Tunnel.

## 11. Ổn định URL và chiến lược chuyển

- **MVP:** không giữ subscription. Chiến lược là **theo dõi lại có hỗ trợ**: app báo, rồi mở Apple Podcasts hoặc copy URL. Người dùng tự bỏ theo dõi feed cũ.
- **Giảm số lần URL đổi:**
  - Không khởi động lại `cloudflared` khi không cần.
  - Health check dựa trên `/quicktunnel` và một request `/healthz` qua edge. Request lỗi một lần thì không giết tiến trình. Chỉ khởi động lại khi tiến trình thoát, hoặc khi health fail liên tục trong N phút (N cấu hình được, mặc định 5).
- **Bản mở rộng A3:** URL Worker cố định, nên không phải theo dõi lại nữa.

---

## 12. Kiến trúc thông báo

### Sự kiện
`TUNNEL_STARTED`, `TUNNEL_DISCONNECTED`, `TUNNEL_RECONNECTING`, `TUNNEL_RECOVERED`, `PUBLIC_URL_CHANGED`, `RSS_URL_CHANGED`, `PUBLISHING_UNAVAILABLE`, `NOTIFICATION_DELIVERY_FAILED`.

- Mỗi sự kiện được ghi vào bảng `publish_events` (§18).
- `PUBLIC_URL_CHANGED` và `RSS_URL_CHANGED` luôn đi cùng nhau, vì feed URL = origin + path cố định. Giữ cả hai tên cho khớp yêu cầu. Chỉ gửi **một** thông báo ra ngoài.

### Quy trình khi URL đổi (12 bước theo yêu cầu)
1–3. Kiểm tra qua chính URL công khai: `/healthz`, rồi feed của một show đang bật RSS, rồi `HEAD` và `GET Range: bytes=0-1` trên một enclosure có trong feed. Không có show nào bật thì chỉ kiểm `/healthz`.
4. Ghi `tunnel_origin`, `tunnel_rev` và đẩy origin cũ vào `previous_origins` trong cùng một transaction SQLite. Cập nhật bộ nhớ sau khi commit.
5. Không cần dựng lại feed, vì feed được tính theo từng request [Repo].
6. GUID và token không đổi.
7–9. Tạo thông báo: trong app (banner sẵn có của trang Chia sẻ và trang Feed), và qua ntfy với payload `{v:1, rev, origin, issued_at}`. App tự ghép feed URL của từng show từ origin, vì nó đã biết path và token.
10. Ghi trạng thái gửi (`pending`, `delivered`, `failed`) cho từng sự kiện.
11. Chống trùng: khoá theo `rev`. App bỏ qua tin có `rev` không lớn hơn rev đã biết.
12. Thử lại: backoff 1, 5, 15, 60 phút. Ngoài ra **đăng lại tin hiện hành mỗi 6 giờ**, vì ntfy chỉ giữ tin 12 giờ [8]. Đăng lại dùng cùng `rev`, nên không sinh thông báo trùng.

### Định dạng kênh ntfy [Đề xuất]
- **Mỗi thiết bị một topic và một key riêng** (quyết định của người viết, sau builder check): thu hồi một máy không làm máy khác mất kênh khi đang ở ngoài. Máy nhà đăng một tin cho mỗi thiết bị còn hiệu lực. Thiết bị đã ghép từ trước nhận topic/key qua `/v1/connection` **chỉ trên route LAN** (không trả trên route relay).
- **Lúc ghép cặp qua LAN:** server sinh `topic` (ít nhất 128 bit ngẫu nhiên, base64url) và `key` (32 byte), lưu trong `DATA_DIR` với quyền 0600, và trao cho app qua mobile API của LAN 8403. App lưu cả hai trong `flutter_secure_storage`.
- Message body = base64url(nonce ‖ AEAD(key, nonce, json)). Thuật toán AEAD (ChaCha20-Poly1305 hoặc AES-256-GCM) và thư viện cụ thể để người làm chọn. AEAD vừa giấu URL khỏi ntfy, vừa chặn người đoán được topic chèn URL giả, ví dụ để lừa theo dõi một feed độc.
- Server ntfy cấu hình bằng `NTFY_URL`, mặc định `https://ntfy.sh`. Ai cần tự host ntfy thì đổi biến này.
- Thu hồi: bỏ ghép cặp một thiết bị thì xoá topic/key của riêng thiết bị đó. Topic/key lưu theo thiết bị trong một file 0600 ở `DATA_DIR`.

### Đánh giá các kênh

| Kênh | Tới được iPhone ở ngoài? | Cần gì thêm | MVP |
|---|---|---|---|
| Banner trong web admin | Không | — | Có (đã có) |
| Desktop notification (macOS/Windows/Linux) | Không | Quyền thông báo của OS, crate mới | Không (P5) |
| Browser notification / Web Push | Không, vì admin là loopback | Service worker, VAPID, trang HTTPS public | Không |
| ntfy.sh, app Tube2Pod poll | Có, khi app chạy | Không cần tài khoản | **Có** |
| App ntfy chính thức (push thật) | Có, push tức thì | Người dùng cài app ntfy. Payload phải là văn bản thường thì mới đọc được, nên lộ URL trừ khi chỉ gửi "URL đã đổi, mở Tube2Pod" | Tuỳ chọn |
| APNs riêng của Tube2Pod | Có, push tức thì | Tài khoản Apple Developer và một server gửi APNs luôn chạy | Không |
| Email | Có | Thông tin SMTP hoặc dịch vụ email (thường cần tài khoản) | Không |
| Telegram / Discord | Có | Bot token hoặc webhook: phải có tài khoản | Không |

**Kịch bản "đang ngoài đường, tunnel đổi URL":**
- Máy nhà đăng tin lên ntfy trong vòng vài phút sau khi kiểm tra xong.
- Lần tới người dùng mở app Tube2Pod, hoặc iOS cho app chạy nền, app nhận URL mới mà không cần chạm tới URL cũ.
- **Không có push tức thì** nếu không có APNs, hoặc nếu người dùng không chọn cài app ntfy (với payload không chứa URL).
- Nếu điện thoại tắt hơn 12 giờ thì vẫn nhận được, nhờ máy nhà đăng lại mỗi 6 giờ.
- Nếu máy nhà mất Internet thì không có gì để báo. App hiện "Không có tin mới. Máy nhà có thể đang offline".

---

## 13. Mô hình mối đe doạ

| Tài sản | Mối đe doạ | Biện pháp |
|---|---|---|
| Bản sao audio ngoài máy nhà | Cloudflare cache MP3 ở edge | `Cache-Control: private, no-store` cho request qua tunnel (§16.7); P0-4 kiểm `cf-cache-status` |
| Admin, owner, API mobile | Lộ qua tunnel | Tunnel chỉ trỏ vào `127.0.0.1:8401`, là router chỉ có 4 route [Repo]. Các listener khác là loopback hoặc LAN, có ghép cặp. Có test bảo đảm `/admin`, `/v1/*` qua `8401` trả 404 |
| Filesystem | Path traversal, liệt kê file | `resolve_contained` + canonicalize. Route cần token 43 ký tự. Không có route liệt kê [Repo] |
| Feed token | Lộ qua log | Token nằm trong path, mà Cloudflare thấy path. Log của Tube2Pod không ghi path đầy đủ ở public router [Giả thuyết: rà khi làm]. `cloudflared` chạy ở mức log không in URL request |
| Nội dung audio | Cloudflare đọc được | TLS kết thúc tại edge. Chấp nhận và **ghi rõ trên UI** |
| Kênh thông báo | Đọc hoặc giả mạo URL | Topic ngẫu nhiên + AEAD + `rev` tăng đơn điệu |
| Tài nguyên máy nhà | Bị dò hoặc tải liên tục | Cloudflare chặn ở 200 in-flight [1]. Thêm giới hạn stream đồng thời ở Tube2Pod nếu P0 thấy cần |
| Binary `cloudflared` | Chuỗi cung ứng | URL phiên bản cố định + sha256 trong `tools.rs` (như yt-dlp/ffmpeg). Chạy với `--no-autoupdate` |
| Danh tính endpoint | Hostname không phải của mình | Supervisor chỉ nhận hostname từ metrics `/quicktunnel` của chính tiến trình con (bind `127.0.0.1`, cổng ngẫu nhiên). Kiểm tra từ ngoài phải trả về đúng feed đang có |
| Thu hồi | Lộ link | Đổi token feed (đã có). Đổi kênh ntfy. Tắt chế độ tunnel |

---

## 14. Phân tích sự cố

| Sự cố | Phát hiện | Phản ứng | Ảnh hưởng tới người nghe |
|---|---|---|---|
| `cloudflared` crash | Tiến trình con thoát | Khởi động lại với backoff 1, 2, 4… tối đa 5 phút | URL mới, phải theo dõi lại |
| Mất Internet tạm thời | Health fail | Chờ. `cloudflared` tự kết nối lại tới edge | Giữ URL nếu tiến trình còn sống [Giả thuyết: P0-3] |
| UDP bị chặn | `cloudflared` không lên bằng QUIC | Chạy với `--protocol http2`, hoặc để `auto` [Giả thuyết] | — |
| Quick Tunnel bị giới hạn hoặc khoá | Health fail hoặc 429 kéo dài | `PUBLISHING_UNAVAILABLE`. Gợi ý chế độ IP trực tiếp, A3 hoặc A6 | Feed chết |
| Máy ngủ, tắt hoặc restart | — | Khởi động: nếu chế độ tunnel đang bật thì chạy lại (URL mới) | Theo dõi lại |
| Có `~/.cloudflared/config.yml` sẵn trên máy | `cloudflared` từ chối quick tunnel [Giả thuyết] | Chạy tiến trình con với HOME/cwd riêng trong `DATA_DIR` | — |
| ntfy.sh không tới được | POST lỗi | `NOTIFICATION_DELIVERY_FAILED` + thử lại. Banner trong app vẫn hiện | Biết chậm |
| URL đổi nhiều lần liên tiếp | `rev` tăng | Mỗi lần chỉ giữ tin mới nhất. App nhảy thẳng tới rev cao nhất | — |
| Kiểm tra URL mới thất bại | Bước 1–3 | Không công bố. Thử lại | Feed cũ đã chết |
| Hai chế độ cùng bật | Lỗi trạng thái | Loại trừ bằng transition lock sẵn có | — |

---

## 15. Ma trận quyết định

**Kiểm tra bắt buộc** (trượt = không đạt, bất kể điểm):

| | Không mở cổng | Chạy sau CGNAT | Không tài khoản | Không phí | Apple native | Kết quả |
|---|---|---|---|---|---|---|
| A1 | ✓ | ✓ | ✓ | ✓ | ✓* | Đạt* |
| A2 | ✓ | ✓ | ✓ | ✓ | ✓* | Đạt* |
| A3 | ✓ | ✓ | ✗ | ✓ | ✓* | **Không đạt** (chỉ làm tuỳ chọn) |
| A4 | ✓ (pinhole tự động) | Một phần (cần IPv6) | ✓ | ✓ | ✓* | Đạt có điều kiện |
| A5 | ✓ (UPnP tự động) | ✗ | ✓ | ✓ | ✓* | **Không đạt** CGNAT |
| A6 | ✓ | ✓ | ✓ | ✗ | ✓ | **Không đạt** |
| A7 | ✓ | ✓ | ✓ | ✓ | ✗ | **Không đạt** |

\* Phụ thuộc PoC P0.

**Điểm (0–10), trọng số gốc:**

| Tiêu chí | Trọng số | A1 | A2 | A3 | A4 | A5 | A6 | A7 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Tương thích Apple | 20 | 7 | 7 | 7 | 6 | 6 | 8 | 0 |
| Không cần thiết lập | 15 | 9 | 9 | 6 | 5 | 5 | 3 | 4 |
| File lớn | 15 | 6 | 6 | 6 | 8 | 9 | 8 | 7 |
| Hạ tầng miễn phí | 10 | 8 | 8 | 8 | 10 | 10 | 2 | 10 |
| Không tài khoản | 10 | 10 | 10 | 2 | 10 | 10 | 8 | 10 |
| Lưu trữ tại máy | 10 | 10 | 10 | 10 | 10 | 10 | 10 | 10 |
| Tin cậy, khôi phục | 5 | 4 | 5 | 6 | 5 | 4 | 8 | 4 |
| Quản lý đổi URL | 5 | 3 | 7 | 9 | 6 | 5 | 10 | 5 |
| Bảo mật | 5 | 7 | 7 | 7 | 6 | 6 | 8 | 7 |
| Độ phức tạp (cao điểm = đơn giản) | 5 | 9 | 7 | 5 | 3 | 8 | 6 | 1 |
| **Tổng** | 100 | 7,60 | **7,75** | 6,55 | 7,15 | 7,45 | 6,85 | 5,50 |

**Lý do cho điểm:**
- **Apple 7 cho tunnel:** HTTPS có chứng chỉ công khai, HEAD/Range chuyển thẳng qua. Còn thiếu kiểm chứng hostname tạm và file lớn.
- **A5/A4 = 6:** feed dạng IP chưa ai kiểm.
- **A6 = 8:** dùng tên miền thật, có 301.
- **File lớn 6 cho tunnel:** do rủi ro điều khoản [2] và chưa có số liệu.
- **A5 = 9:** đi thẳng, chỉ giới hạn bởi đường lên.
- **Quản lý URL:** A2 có kênh báo (7). A1 thì không (3). A3/A6 có URL ổn định.
- **Độ phức tạp:** A5 đã làm xong. A4 phải sửa cả mạng lẫn TLS cho IPv6.

**Trọng số điều chỉnh (đề xuất):** Apple 25, file lớn 10, phần còn lại giữ nguyên. Lý do: với một người nghe, Apple tương thích là điều kiện sống còn, còn file lớn đã có router xử lý tốt. Kết quả: A2 7,80; A1 7,65; A5 7,30; A4 7,05; A6 6,85; A3 6,60; A7 5,15. Thứ hạng không đổi.

**Kết luận:** A2 đứng đầu trong các phương án đạt kiểm tra bắt buộc. A5 điểm gần bằng nhưng trượt CGNAT. Nó được giữ làm chế độ thứ hai cho mạng có IPv4 công khai.

---

## 16. Kiến trúc MVP đề xuất (A2)

1. **Chế độ chia sẻ.** Trang **Cài đặt → Chia sẻ ra Internet** có hai lựa chọn, mỗi lúc chỉ bật một:
   - **"Qua tunnel — không cần cấu hình router"** (mặc định cho người bật mới).
   - **"IP trực tiếp — cần UPnP hoặc mở cổng"** (A5 hiện có).

   Khi bật chế độ tunnel, hiện câu: "Feed, MP3 và ảnh bìa sẽ đi qua Cloudflare; Cloudflare không cam kết dịch vụ này và có thể giới hạn audio; mỗi lần địa chỉ đổi bạn phải theo dõi lại trong Apple Podcasts".
2. **Cài `cloudflared`.** Thêm vào `src/setup/tools.rs`: URL phiên bản cố định và sha256 cho 4 target. Chỉ tải khi người dùng bật chế độ tunnel lần đầu. Gỡ cài đặt thì xoá.
3. **Supervisor** (`src/services/sharing/tunnel.rs`):
   - Lệnh chạy: `cloudflared tunnel --no-autoupdate --url http://127.0.0.1:<BIND_PUBLIC> --metrics 127.0.0.1:<cổng trống>`, HOME/cwd riêng trong `DATA_DIR/tunnel`. Lấy hostname từ `GET /quicktunnel`.
   - Kiểm tra URL theo §12 trước khi công bố.
   - Restart có backoff. Tắt app thì gửi tín hiệu dừng và chờ, hết thời gian thì kill.
   - Không giữ tiến trình mồ côi: Linux/macOS dùng process group, Windows dùng Job Object hoặc kill khi drop.
4. **Origin.** `Runtime::public_origin()` trả origin tunnel khi chế độ tunnel bật. Thứ tự `PUBLIC_BASE_URL` > chế độ đang bật > relay giữ nguyên. Banner đổi địa chỉ và `previous_origins` dùng lại.
5. **Kênh ntfy** theo §12.
6. **App mobile:**
   - Lưu topic và key khi ghép cặp.
   - Poll ntfy khi mở app và khi app trở lại foreground. Cố gắng chạy nền bằng iOS Background App Refresh (cần plugin mới; tần suất do iOS quyết định). Có tin mới thì tạo local notification.
   - Gọi `rewriteFeedOrigins` cho các feed đã lưu.
   - Màn hình "Địa chỉ đã đổi": nút **Mở trong Apple Podcasts** (nếu PoC P0-6 thấy deep link chạy), nút **Sao chép link feed**, và hướng dẫn ba bước theo dõi bằng URL rồi bỏ theo dõi feed cũ.
7. **Không cho Cloudflare lưu bản sao** (chủ dự án chốt): khi request đi qua tunnel, audio và cover trả `Cache-Control: private, no-store`, feed trả `no-cache`. Chế độ IP trực tiếp và LAN giữ header hiện tại. Cách nhận biết request qua tunnel (ví dụ chế độ đang bật, hoặc header `Cf-Ray`) để người làm chọn, miễn có test. P0-4 phải xác nhận `cf-cache-status` không phải `HIT` và Range/tải tiếp vẫn đúng với header mới.
8. **App Tube2Pod và các feed đã theo dõi trong app:** vẫn tự đổi origin bằng `rewriteFeedOrigins` như hiện nay; đây là phụ, không phải cách nghe chính.
9. **Không làm trong MVP:** desktop notification, APNs, Worker/A3, IPv6/A4, giới hạn băng thông, tunnel theo nhu cầu.

## 17. Kiến trúc mở rộng (tuỳ chọn, phụ thuộc ghi rõ)

| Mở rộng | Thêm gì | Phụ thuộc mới |
|---|---|---|
| E1 URL feed cố định (A3) | Worker trả 302 tới origin hiện tại. Máy nhà cập nhật qua request có HMAC | Tài khoản Cloudflare + API token. P0-5 phải xác nhận Apple giữ URL gốc qua 302 |
| E2 Relay riêng (A6) | Dùng `tube2pod-relay` + 301 + `new-feed-url` | VPS, tên miền |
| E3 Push tức thì | App ntfy chính thức (payload không chứa URL) hoặc APNs | App ntfy, hoặc tài khoản Apple Developer + server APNs |
| E4 IPv6 trực tiếp (A4) | Pinhole IGDv2/PCP, chứng chỉ IPv6 | Router và mạng có IPv6 |
| E5 Desktop notification | Thông báo của OS khi URL đổi hoặc khi không publish được | Crate thông báo đa nền tảng |
| E6 ntfy tự host | Đổi `NTFY_URL` | Máy chủ của người dùng |

## 18. Lộ trình triển khai

**Ranh giới module:**
- `services/sharing/tunnel.rs`: supervisor, health check, kiểm tra URL. Interface:
  - `start(state) -> Result<()>`
  - `stop()`
  - `status() -> TunnelStatus { state, origin, rev, last_error, since }`
  - `origin() -> Option<Url>`
- `services/notify.rs`: `publish(event) -> DeliveryResult`, `republish_current()`. Chỉ biết payload và AEAD, không biết gì về tunnel.
- `runtime.rs` chỉ chọn chế độ và chuyển trạng thái (dùng transition lock hiện có). Không chứa logic tunnel.

**Hợp đồng dữ liệu:**
- ntfy payload `{v:1, rev:u64, origin:"https://…", issued_at:unix}`, sau đó AEAD.
- Mobile API (LAN) trả thêm `notify:{url, topic, key_b64}` khi ghép cặp. Chỉ thêm trường mới, không đổi trường cũ.

**Database:**
- Migration `0008_publish_events.sql`: bảng `publish_events(id, kind, origin, rev, created_at, delivery TEXT CHECK IN ('none','pending','delivered','failed'), attempts, last_error)`.
- `settings` thêm các key: `sharing_mode` (`off|tunnel|direct`), `tunnel_origin`, `tunnel_rev`.
- Topic và key ntfy lưu trong file 0600 ở `DATA_DIR`, không lưu trong SQLite, vì bản sao lưu DB không được chứa khoá (nhất quán với §6.5 của thiết kế 04/12).

**Cấu hình:** `NTFY_URL` (mặc định `https://ntfy.sh`), `TUNNEL_HEALTH_FAIL_MINUTES` (mặc định 5).

**Xử lý lỗi:**
- Lỗi của tunnel không được làm hỏng app. Tất cả hiện trên trang Chia sẻ bằng ngôn ngữ thường.
- Lỗi gửi thông báo không được chặn việc cập nhật registry.

**Các pha:**

| Pha | Nội dung | Tiêu chí xong |
|---|---|---|
| **P0 PoC (chặn)** | Chủ dự án chạy tay `cloudflared` + Tube2Pod. Tôi không tự mở dịch vụ ra Internet khi chưa được cho phép | P0-1…P0-6 (§19) có bằng chứng |
| P1 Tunnel | `tools.rs`, `tunnel.rs`, chế độ trên trang Chia sẻ, kiểm tra URL, sự kiện, migration | Test unit/integration với `cloudflared` giả lập. Chạy thật với URL `trycloudflare.com` |
| P2 Thông báo | `notify.rs`, ghép cặp trao topic/key, đăng lại 6 giờ, thử lại | Test với server ntfy giả. Một tin thật trên ntfy.sh được giải mã đúng |
| P3 Mobile | Lưu khoá, poll, giải mã, kiểm rev, rewrite, màn hình đổi địa chỉ, background refresh | Flutter test + chạy trên iPhone thật ngoài nhà |
| P4 Docs, gỡ cài | README 3 thứ tiếng, guide, uninstall xoá binary và dừng tiến trình | Review độc lập |

**Test:**
- Unit: parse `/quicktunnel`, backoff, kiểm `rev`, AEAD round-trip, từ chối payload sai khoá.
- Integration: `cloudflared` giả (binary test trả hostname và proxy tới 8401); test bảo đảm route admin/owner/mobile không đi qua tunnel.
- E2E thật: §19.

**Rollback:**
- Tắt chế độ tunnel: tiến trình dừng, origin không còn được công bố, chế độ IP trực tiếp và relay không bị ảnh hưởng.
- Migration chỉ thêm, không sửa dữ liệu cũ.
- Gỡ bản phát hành: binary `cloudflared` nằm riêng trong thư mục tool.

## 19. Kế hoạch PoC và kiểm chứng

Dùng audio tổng hợp, ví dụ sinh bằng `ffmpeg -f lavfi -i sine=…`. Không dùng audio thật hay dữ liệu thật của chủ dự án.

**Trạng thái hiện tại:** **chưa test nào được chạy.** Bên dưới chỉ là kế hoạch.

| ID | Điều kiện trước | Cách làm | Kỳ vọng / tiêu chí đạt | Đo gì |
|---|---|---|---|---|
| P0-1 Apple + hostname tạm | Tube2Pod bản sao dữ liệu, show test, `cloudflared` chạy tay | iPhone tắt Wi-Fi, dùng 4G → Apple Podcasts → Follow by URL `https://x.trycloudflare.com/feed/…` | Show hiện ra, phát và tua được | Thời gian tới khi phát được |
| P0-2 Ai refresh feed | Như P0-1 | Theo dõi log public router: User-Agent, IP nguồn (qua header `Cf-Connecting-Ip`) sau khi theo dõi và sau khi thêm tập mới | Biết được refresh đến từ iPhone hay từ server Apple | UA, khoảng cách giữa các lần refresh |
| P0-3 URL qua mất mạng ngắn | Tunnel chạy | Rút mạng 30 giây, 2 phút, 10 phút, rồi cắm lại | Ghi được hostname có giữ không | Thời gian khôi phục |
| P0-4 File lớn | Tạo MP3 12 giờ ở 64/96/128/320 kbps (~0,35/0,52/0,69/1,73 GB) | Tải hết qua 4G. Ngắt giữa chừng rồi tải tiếp. `curl -r` các khoảng ngẫu nhiên, so sha256 | Tải hết, Range đúng, sha256 khớp, không lỗi 5xx | Tốc độ, RAM/CPU của Tube2Pod và `cloudflared`; header `cf-cache-status` (Cloudflare có lưu bản sao audio không) |
| P0-5 302 (chỉ cho E1) | Worker test | Theo dõi URL Worker, đổi đích | Apple vẫn giữ URL Worker | — |
| P0-6 Deep link | iPhone | Mở `podcasts://…`/`pcast://…` với feed URL từ app | Biết có mở được màn hình theo dõi không | — |
| T1 Mất tiến trình | P1 xong | `kill -9 cloudflared` | Tự lên lại, kiểm tra URL, báo URL mới một lần | Thời gian tới khi có thông báo |
| T2 Mất Internet | P1 | Tắt WAN 15 phút | Không công bố URL chưa kiểm tra. Khôi phục lại | — |
| T3 Đổi URL nhiều lần | P2 | 3 lần đổi trong 10 phút | App chỉ hiện URL rev cao nhất, không hiện thông báo trùng | — |
| T4 Restart app / OS | P1 | Restart app trên cả 4 target; restart OS chỉ trên Linux systemd (Windows/macOS không tự chạy khi đăng nhập — quyết định của người viết, không thêm autostart) | Chế độ tunnel tự chạy lại khi app chạy, có sự kiện | — |
| T5 Thông báo khi điện thoại tắt hơn 12 giờ | P2+P3 | Tắt điện thoại 14 giờ trong khi URL đổi | App nhận URL nhờ tin đăng lại | — |
| T6 Đồng thời | P1 | 10 tải song song | Không lỗi, RAM ổn định | RAM đỉnh |
| T7 Request trái phép | P1 | Qua tunnel: `/`, `/admin`, `/v1/shows`, `/feed/<token sai>.xml`, `/audio/../../etc/passwd`, `/cover/x` | 404 cho tất cả | — |
| T8 Payload giả | P2 | POST lên topic một tin không mã hoá hoặc sai khoá | App bỏ qua | — |

**Phân loại:** đã kiểm chứng = chưa có. Có tài liệu = §5. Giả thuyết = mọi dòng P0.

## 20. Câu hỏi mở và quyết định cần chủ dự án

1. **Cho phép chạy PoC P0:** mở một Quick Tunnel tới bản Tube2Pod với dữ liệu test, trên máy nào, và ai cầm iPhone 4G. Đây là bước chặn.
2. Nếu P0-1 trượt (Apple không nhận hostname tạm hoặc file lớn): quay lại chọn A6 (tốn phí), A5/A4 (không chạy được sau CGNAT), hoặc dừng.
3. **Quyết định của người viết, có thể sửa:**
   - Chế độ tunnel là mặc định cho người bật mới.
   - Đăng lại tin mỗi 6 giờ.
   - Khởi động lại tunnel sau 5 phút health fail liên tục.
   - Topic và khoá ntfy để ngoài SQLite.

## Phần để lại cho người làm
- Thư viện AEAD (Rust và Dart). Tên plugin background refresh trên Flutter.
- Câu chữ UI chi tiết, miễn đúng các ý ở §16.
- Cách viết `cloudflared` giả trong test.
- Cách kill tiến trình con trên từng OS.
