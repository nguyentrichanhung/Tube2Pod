# README mới, màn hình chia sẻ tunnel và video hướng dẫn — thiết kế

Ngày: 06/12/2026. Trạng thái: đã qua builder check, chờ chủ dự án duyệt.

## 1. Mục đích và lý do

Tube2Pod vừa có thêm cách chia sẻ qua tunnel (v0.4.0). README, màn hình chia sẻ và video
hướng dẫn (quay ở v0.1.0) chưa theo kịp. Có hai nhóm người đọc:

- **Người tải phần mềm**: không rành công nghệ. Sau khi đọc README và xem video, họ cần cài
  được, tạo podcast và chia sẻ ra Internet.
- **Người đóng góp**: cần hiểu các thành phần chính, build và chạy test.

## 2. Mục tiêu, ngoài phạm vi, điều không được xảy ra

Mục tiêu:
1. README có sơ đồ "hệ thống vận hành thế nào" mà người không rành công nghệ hiểu được, và một
   sơ đồ kỹ thuật cho người đóng góp.
2. README gọn: phần đầu chỉ chứa những gì người dùng bộ cài cần. Các phần setup nâng cao
   chuyển sang `docs/guide.md`.
3. Màn hình **Cài đặt → Chia sẻ ra Internet** làm lại theo phương án A (trang chọn chế độ),
   áp dụng các phần phù hợp của taste-skill.
4. Video hướng dẫn mới, tiếng Việt, lời đọc bằng OmniVoice.

Ngoài phạm vi:
- Không đổi hành vi server: route, form action, CSRF, thứ tự ưu tiên origin, logic tunnel/IP.
- Không làm video tiếng Anh/Trung, không quay trên Mac/Windows.
- Không thêm tính năng chia sẻ mới.

Điều không được xảy ra (dù kỹ thuật vẫn chạy):
- Màn hình mới làm người dùng tưởng có thể bật tunnel và IP nhà cùng lúc.
- Màn hình mới làm mất hoặc giấu các cảnh báo về rủi ro: địa chỉ đổi, đi qua Cloudflare,
  Cloudflare không cam kết dịch vụ.
- README xoá nội dung vận hành mà không còn nơi nào giữ lại.
- Video hoặc README để lộ token RSS thật, IP nhà thật, link feed thật hay dữ liệu riêng.

## 3. Ràng buộc

- Giao diện server-render bằng Askama + htmx, CSS chung `assets/app.css` (sáng/tối).
  Không thêm framework hay dependency.
- Các test trong `src/web/sharing.rs` đang kiểm tra chữ trên trang (ví dụ
  `sharing_page_shows_tunnel_consent_text`). Khi đổi chữ thì cập nhật test, không bỏ test.
- Có ba README song song: `README.md` (tiếng Việt, mặc định), `README.en.md` và
  `README.zh-CN.md`. Cả ba phải cùng cấu trúc.
- OmniVoice chạy bằng GPU trên máy này, trong env `occt-step`. Giọng mẫu là
  `/home/workspace/omnivoice/audio.wav` (chủ dự án đã chọn).
- Video không đưa vào git, cũng không nhét vào ZIP của từng nền tảng. Video là một file đính
  kèm riêng trong bản phát hành **v0.5.0** (chủ dự án chọn). README dẫn link qua
  `releases/latest` để link không hỏng ở các bản sau. Bước cài đặt trong README bỏ câu
  "bên trong có video".
- Quyền: người làm được tự gộp từng PR khi CI xanh và review xong, rồi tự nâng phiên bản,
  tạo tag v0.5.0 và đính kèm video (chủ dự án đồng ý).

## 4. Các cách đã cân nhắc

**Màn hình chia sẻ** (chủ dự án chọn **A** trên visual companion):
- **A. Trang chọn chế độ.** Dải trạng thái ở đầu trang, hai thẻ "Qua tunnel" và "Qua IP nhà"
  đặt cạnh nhau, thẻ đang bật có viền nổi bật. Chỉ sửa template, CSS, một chút JS và phần
  dựng dữ liệu cho view. Rủi ro thấp.
- B. Tách thành hai trang con. Mỗi trang gọn hơn nhưng phải sửa route, redirect và test.
- C. Sửa nhẹ bố cục cũ. Nhanh, nhưng trang vẫn hai khối chồng nhau và khó hiểu.

**Sơ đồ README**: dùng Mermaid (quyết định của tôi, chủ dự án không phản đối). GitHub hiển thị
trực tiếp, người đóng góp sửa được như văn bản. Cách khác là ảnh vẽ tay: đẹp hơn nhưng khó
cập nhật, và phải làm lại cho ba ngôn ngữ.

**Video**: quay app thật trên Ubuntu, lời đọc OmniVoice ghép theo từng đoạn (chủ dự án đồng ý).

## 5. Phần 1 — Màn hình "Chia sẻ ra Internet" (phương án A)

Áp dụng taste-skill (skill viết cho website công ty, nên chỉ lấy phần hợp với trang quản trị):
chữ ngắn, rõ; nút ghi "động từ + đối tượng"; một kiểu nút và một kiểu thẻ (của `app.css`);
lề đều; đủ tương phản ở cả chế độ sáng và tối; nút có phản hồi khi rê chuột và khi bấm.
Không dùng hero, ảnh, hiệu ứng hay animation khi cuộn.

Bố cục, từ trên xuống:

1. **Tiêu đề** "Chia sẻ ra Internet".
2. **Thông báo đổi địa chỉ** (`change`): giữ nguyên chức năng, hiện thành thẻ nổi bật ở đầu
   trang, có nút "Đã hiểu".
3. **Dải trạng thái**: một dòng cho biết đang chia sẻ bằng gì.
   - Tunnel bật: "Đang chia sẻ qua tunnel". Nếu tunnel đang lỗi hoặc đang kết nối lại thì
     ghi đúng trạng thái đó, không ghi "đang chia sẻ".
   - IP nhà bật: "Đang chia sẻ qua IP nhà" chỉ khi chứng chỉ đã xác minh từ Internet.
     Chuyển sang màu cảnh báo, kèm lý do ngắn, khi: kiểm tra từ Internet thất bại
     (`CertState::Failed`), cổng đang bị chiếm (`port_in_use`), hoặc dọn quy tắc router lỗi
     (`cleanup_failed`). Khi `CertState::Pending` thì ghi "Đang kiểm tra từ Internet".
     NAT/CGNAT/IP lệch chỉ là gợi ý, nên giữ trong thẻ, không đổi màu dải.
     *(Quyết định của người viết, sau builder check.)*
   - Cả hai tắt: "Chưa chia sẻ — chỉ máy này xem được podcast".
   - Có `PUBLIC_BASE_URL`: giữ thẻ "Địa chỉ cấu hình sẵn" như hiện nay, ẩn hai thẻ chế độ.
   - Màu dải: xanh khi đang chia sẻ ổn, trung tính khi tắt, màu cảnh báo khi lỗi. Dùng token
     có sẵn (`--tint`, `--err-bg`…), chạy được ở chế độ tối.
4. **Hai thẻ cạnh nhau** (xếp dọc khi màn hình hẹp, từ khoảng 768px trở xuống).
   - **Thẻ "Qua tunnel"**, có nhãn Đang bật/Tắt:
     - Mô tả một dòng: "Không cần cấu hình router."
     - Các bước tiến độ suy ra từ `TunnelState`: Installing → "Tải công cụ kết nối",
       Starting → "Mở kết nối", Verifying → "Kiểm tra feed và MP3 từ Internet",
       Online → "Đã công khai địa chỉ". Bước đã xong có dấu ✓, bước đang chạy được đánh dấu
       riêng. Reconnecting và Unavailable hiện `tunnel_notice` như hiện nay. Chỉ hiện
       danh sách bước khi tunnel đang bật.
     - Khi Online: ô địa chỉ chỉ đọc kèm nút **Sao chép**. JS dùng `navigator.clipboard`;
       nếu không có thì tự chọn chữ để người dùng tự copy. Có phản hồi "Đã sao chép".
     - Cảnh báo rủi ro chỉ hiện một lần trong thẻ, giữ đủ ý: nội dung đi qua Cloudflare
       (không mã hoá ở đó), Cloudflare không cam kết và có thể giới hạn audio, địa chỉ đổi
       thì phải theo dõi lại trong Apple Podcasts. Hộp xác nhận khi bật tunnel giữ nguyên.
     - Nút: **Bật tunnel** (nút chính) khi đang tắt; **Tắt tunnel** (nút phụ) khi đang bật;
       **Xoá thông tin tunnel…** (nút nguy hiểm, giờ có hỏi xác nhận).
   - **Thẻ "Qua IP nhà"**, có nhãn Đang bật/Tắt:
     - Khi tắt: mô tả một dòng ("Địa chỉ ổn định hơn, nhưng cần router hỗ trợ UPnP hoặc mở
       cổng 443") và nút **Bật chia sẻ qua IP nhà**. Nếu tunnel đang bật, nút ghi
       **Chuyển sang IP nhà** và hỏi xác nhận rằng tunnel sẽ tắt.
     - Khi bật: toàn bộ nội dung chi tiết hiện có (địa chỉ, mạng, router, NAT, chứng chỉ,
       hướng dẫn mở cổng bằng tay, Kiểm tra lại, Tắt, Xoá thông tin), sắp xếp lại trong
       thẻ, không bỏ thông tin nào.
     - Tương tự, khi IP nhà đang bật thì nút ở thẻ tunnel ghi **Chuyển sang tunnel** và hỏi
       xác nhận.
5. **Hoạt động gần đây**: thẻ riêng ở cuối, như hiện nay.
6. Link "Quay lại Cài đặt".

Thay đổi phía Rust chỉ nằm ở phần dựng view trong `render()`: thêm trường cho bước tiến độ
và trạng thái dải. Không đổi route hay service.

Kiểm tra:
- `cargo test` xanh, các test về chữ cập nhật theo câu mới. Thêm test cho: dải trạng thái ở
  ba chế độ, nút "Chuyển sang…", và xác nhận khi xoá tunnel.
- Chụp màn hình app thật ở 1440, 768 và 390, sáng và tối.
- Chạy các script đo được của taste-skill (lề, tương phản, kích thước), ghi rõ mục nào
  không áp dụng cho trang quản trị.

## 6. Phần 2 — README

Cấu trúc mới, áp dụng cho cả ba bản ngôn ngữ:

1. Banner, chọn ngôn ngữ, một đoạn mô tả Tube2Pod là gì.
2. **Hệ thống vận hành thế nào**: sơ đồ Mermaid bằng từ đời thường.
   `Video YouTube → Máy tính nhà bạn (lấy âm thanh, làm MP3, tạo feed) → Chia sẻ qua tunnel
   hoặc IP nhà → App podcast trên điện thoại người nghe`, kèm nhánh "Bạn quản trị trên máy
   nhà bằng trình duyệt — phần này không ra Internet". Có thêm 3–4 dòng giải thích dưới sơ đồ.
3. Ảnh demo (giữ ảnh hiện có, gọn lại).
4. **Tải và cài**: 3 bước, link Releases dùng bản mới nhất (không ghim v0.1.0), link cảnh
   báo Windows/macOS.
5. **Video hướng dẫn**: link tới video trong bản phát hành.
6. **Tạo và chia sẻ podcast**: các bước dùng app, chọn tunnel hay IP nhà (một bảng nhỏ:
   tunnel không cần router nhưng địa chỉ có thể đổi; IP nhà ổn định hơn nhưng cần router).
   Giữ các lưu ý rủi ro.
7. **Khắc phục lỗi**: rút gọn còn các lỗi người dùng gặp; lỗi về cài thủ công chuyển sang guide.
8. **Dành cho người đóng góp**: sơ đồ Mermaid kỹ thuật (web quản trị :8400, web chủ máy
   :8402 — màn hình người dùng mở, public router :8401, mobile API trong LAN :8403, HTTPS chia sẻ :8443, worker/hàng đợi, yt-dlp/ffmpeg/ffprobe,
   SQLite + thư mục dữ liệu, tunnel cloudflared / UPnP + ACME, ntfy, app mobile), các lệnh
   build/test chính, link `docs/guide.md` và quy tắc báo lỗi/PR.
9. Giấy phép.

Chuyển sang `docs/guide.md` (và bản en/zh-CN tương ứng), không xoá: bảng nền tảng/kiểm chứng
chi tiết, yêu cầu công cụ cho gói portable, biến môi trường tunnel/ntfy, vị trí DATA_DIR,
systemd, backup/migration/retention, Tailscale, tên miền riêng với Caddy, đóng gói. Trước
khi chuyển, kiểm tra guide đã có phần nào để tránh trùng lặp.

Số cổng và tên thành phần trong sơ đồ kỹ thuật phải đối chiếu với mã nguồn (`config.rs`,
`main.rs`), không lấy theo trí nhớ.

Kiểm tra: Mermaid hiển thị được trên GitHub (xem bản preview của nhánh hoặc PR); mọi link
nội bộ và anchor hoạt động; ba bản ngôn ngữ có cùng mục lục.

## 7. Phần 3 — Video hướng dẫn

- Tiếng Việt, khoảng 2–3 phút, 1600×900 hoặc 1920×1080, H.264 + AAC, phụ đề tiếng Việt kèm
  sẵn (mov_text) như bản cũ.
- Nội dung:
  1. Tải đúng gói và cài; lần đầu bấm **Cài đặt** để tải công cụ.
  2. Nhập thông tin chủ sở hữu, tạo show.
  3. Dán link YouTube, tạo tập, chờ đến **Sẵn sàng**, nghe thử.
  4. Vào **Chia sẻ ra Internet**, bật tunnel trên màn hình mới, sao chép địa chỉ.
  5. Bật feed RSS, sao chép link, theo dõi trong app podcast.
  6. Lưu ý: địa chỉ tunnel có thể đổi, máy phải luôn bật.
- Hình quay từ app thật (bản build có màn hình mới) với dữ liệu thử riêng, trên Ubuntu.
  Video YouTube dùng loại có quyền sử dụng; dùng lại video mẫu trong README nếu được.
- Lời đọc: viết kịch bản theo từng đoạn, đọc bằng OmniVoice với giọng `omnivoice/audio.wav`
  và `ref_text` tương ứng. Mỗi đoạn là một file. Hình mỗi đoạn được kéo dài hoặc cắt cho khớp
  độ dài lời đọc. Ghép bằng ffmpeg. Phụ đề lấy từ kịch bản, thời gian theo độ dài từng đoạn.
- Che hoặc tránh quay token, IP thật và URL tunnel thật. Nếu phải hiện URL tunnel, đó là URL
  của phiên thử và tắt ngay sau khi quay.
- Đầu ra: `Huong-dan-Tube2Pod.mp4`, đính kèm vào bản phát hành v0.5.0. Kịch bản và script
  dựng video được lưu trong repo (ví dụ `docs/video/`) để lần sau dựng lại được. File media
  không vào git.

Kiểm tra: `ffprobe` đúng codec, độ dài và có luồng phụ đề; nghe lại toàn bộ để bắt lỗi phát
âm (tên riêng như "Tube2Pod", "RSS", "tunnel" có thể cần viết lại theo cách đọc); xem lại
từng khung để chắc không lộ dữ liệu riêng.

## 8. Thứ tự

Màn hình chia sẻ → README (sơ đồ và cấu trúc) → video → phát hành v0.5.0 kèm video.
Mỗi phần là một nhánh/PR riêng. Video quay từ bản build của `main` sau khi đã gộp màn hình
mới. Link video trong README dùng `releases/latest` nên có thể gộp trước; chỉ kiểm tra
được link sau khi phát hành v0.5.0.

## 9. Để lại cho người làm

- Chữ chính xác trên màn hình, miễn giữ đủ ý cảnh báo và theo giọng hiện có của app.
- Cách quay màn hình (CDP/Playwright chụp khung hay quay desktop) và việc quay bước cài đặt
  trên Ubuntu.
- Tên file và cấu trúc thư mục script video.
- Cách viết lại chữ cho OmniVoice đọc đúng.
