# README mới với sơ đồ vận hành — kế hoạch thực hiện

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Viết lại `README.md`, `README.en.md`, `README.zh-CN.md` theo cấu trúc mới, có sơ đồ
Mermaid cho người dùng và sơ đồ kỹ thuật cho người đóng góp. Phần setup nâng cao dồn về
`docs/guide*.md`.

**Architecture:** Chỉ sửa tài liệu. `docs/guide*.md` hiện đã chứa gần như toàn bộ nội dung
README cũ (cùng các mục: yêu cầu, portable, tunnel, HTTPS, vận hành, systemd, backup, khắc phục
lỗi, phát triển), nên phần lớn việc "chuyển" là đối chiếu rồi xoá khỏi README.

**Tech Stack:** Markdown GitHub, Mermaid.

**Spec:** `docs/superpowers/specs/2026-12-06-readme-tunnel-screen-video-design.md` §6

## Global Constraints

- Làm sau khi PR màn hình chia sẻ đã gộp (README mô tả màn hình mới).
- Ba bản ngôn ngữ cùng cấu trúc, cùng thứ tự mục, cùng sơ đồ (nhãn dịch).
- Không xoá thông tin vận hành mà guide chưa có; guide là nơi giữ.
- Link tải và link video dùng `https://github.com/nguyentrichanhung/Tube2Pod/releases/latest`; link video trỏ `…/releases/latest/download/Huong-dan-Tube2Pod.mp4`.
- Không có token, IP nhà, URL tunnel thật trong README.
- Cổng trong sơ đồ lấy từ `src/config.rs`: admin `127.0.0.1:8400`, public router `127.0.0.1:8401`, chủ máy `127.0.0.1:8402`, mobile LAN `0.0.0.0:8403`, HTTPS chia sẻ `0.0.0.0:8443`.
- Sơ đồ người dùng không dùng từ kỹ thuật (không yt-dlp, ffmpeg, SQLite, cổng, RSS chỉ xuất hiện kèm giải thích "feed").

## Review Focus

1. Mermaid lỗi cú pháp sẽ hiện thành khối code thô trên GitHub → kiểm tra bằng render thật (Task 3).
2. Anchor `#…` trong mục lục đầu trang trỏ sai sau khi đổi tên mục → kiểm tra từng link (Task 3).
3. Ký tự tiếng Việt/Trung trong nhãn Mermaid cần đặt trong ngoặc kép `["…"]` → nếu không sẽ vỡ sơ đồ (Task 1, 2).
4. Link `releases/latest/download/Huong-dan-Tube2Pod.mp4` sẽ 404 cho tới khi v0.5.0 có video → ghi rõ trong PR; kiểm lại sau Task phát hành của kế hoạch video.
5. Người đọc chỉ xem README (không mở guide) vẫn phải biết chọn tunnel hay IP nhà và các rủi ro chính.

---

### Task 1: README tiếng Việt và guide tiếng Việt

**Files:**
- Modify: `README.md` (viết lại)
- Modify: `docs/guide.md` (chỉ bổ sung phần README cũ có mà guide chưa có)

Cấu trúc `README.md` (thứ tự và tiêu đề cố định; id anchor bằng `<a id>` như hiện nay):
1. Banner, dòng chọn ngôn ngữ, đoạn mô tả 2–3 câu, mục lục một dòng.
2. `## Hệ thống vận hành thế nào` (`id="how-it-works"`): Mermaid `flowchart LR`:
   ```mermaid
   flowchart LR
     yt["Video YouTube"] --> home["Máy tính nhà bạn<br/>lấy âm thanh · làm MP3 · tạo feed"]
     home --> share{"Chia sẻ ra Internet"}
     share -->|"Qua tunnel<br/>không cần chỉnh router"| net["Internet"]
     share -->|"Qua IP nhà<br/>cần mở cổng router"| net
     net --> app["App podcast trên điện thoại người nghe"]
     you["Bạn"] -.->|"quản lý bằng trình duyệt trên máy nhà<br/>phần này không ra Internet"| home
   ```
   Dưới sơ đồ 3–4 dòng: feed là gì (một đường link app podcast theo dõi để tự nhận tập mới); máy nhà phải bật thì người nghe mới tải được; chỉ feed, MP3 và ảnh bìa được đưa ra ngoài.
3. `## Bản trình diễn` (`id="demo"`): ảnh `demo-library.webp` + khối `<details>` ba ảnh như cũ; bỏ đoạn mô tả dài, giữ một câu "ảnh chụp từ ứng dụng thật".
4. `## Tải và cài đặt` (`id="installation"`): 3 bước như cũ nhưng link `releases/latest`, bỏ câu "bên trong có video"; giữ link `docs/install/windows.md`, `docs/install/macos.md`; một dòng link `docs/guide.md#installation` cho gói portable.
5. `## Video hướng dẫn` (`id="video"`): một câu + link video (Global Constraints).
6. `## Tạo và chia sẻ podcast` (`id="usage"`): 6 bước dùng app như cũ, rút gọn; bảng chọn cách chia sẻ:
   | | Qua tunnel | Qua IP nhà |
   |---|---|---|
   | Cần chỉnh router | Không | Có (UPnP hoặc mở cổng 443) |
   | Địa chỉ | Có thể đổi khi máy khởi động lại | Đổi khi nhà mạng đổi IP |
   | Đi qua bên thứ ba | Cloudflare (không mã hoá ở đó) | Không |
   Sau bảng giữ: đổi địa chỉ phải theo dõi lại trong Apple Podcasts và mất lịch sử nghe; Cloudflare không cam kết, có thể giới hạn audio; CGNAT có thể chặn IP nhà; ghép điện thoại qua QR trong LAN. Link `docs/guide.md` cho chi tiết.
7. `## Khắc phục lỗi` (`id="troubleshooting"`): bảng còn các dòng: Preview/tải YouTube thất bại, Không bật được feed, Feed không mở ngoài nhà, Không ghép được điện thoại, Tunnel không chia sẻ được (mới: kiểm tra mạng, chờ tự thử lại, xem "Hoạt động gần đây"). Dòng về media tool/ffmpeg/cổng → guide.
8. `## Dành cho người đóng góp` (`id="development"`): Mermaid `flowchart TB` kỹ thuật: trình duyệt chủ máy → web chủ máy :8402 / web quản trị :8400 → hàng đợi worker → yt-dlp, ffmpeg/ffprobe → SQLite + thư mục dữ liệu; public router :8401 → (cloudflared Quick Tunnel | HTTPS chia sẻ :8443 + UPnP + ACME) → người nghe; ntfy → app mobile; app mobile ↔ mobile API LAN :8403. Sau sơ đồ: thư mục chính (`src/web`, `src/services`, `src/worker`, `templates`, `apps/mobile`), 4 lệnh build/test hiện có, link `docs/guide.md#development`, quy tắc báo lỗi/PR (đoạn "Đóng góp" cũ).
9. `## Giấy phép`.

Xoá khỏi README (phải có trong `docs/guide.md` trước khi xoá): bảng nền tảng/kiểm chứng và đoạn kiểm thử bộ cài, bảng Yêu cầu, chi tiết biến môi trường tunnel/ntfy, toàn bộ "Vận hành, backup và nâng cấp" (DATA_DIR, systemd, backup/migration/retention, Tailscale), tên miền riêng với Caddy, đóng gói.

- [ ] **Step 1: Đối chiếu** từng mục sẽ xoá với `docs/guide.md` bằng `diff <(sed -n '/^## Vận hành/,/^## Khắc phục/p' README.md) <(sed -n '/^## Vận hành/,/^## Khắc phục/p' docs/guide.md)` và tương tự cho các mục khác. Ghi lại phần README có mà guide thiếu.
- [ ] **Step 2: Bổ sung** phần thiếu vào `docs/guide.md` đúng mục.
- [ ] **Step 3: Viết lại** `README.md` theo cấu trúc trên.
- [ ] **Step 4: Kiểm tra** `grep -c '```mermaid' README.md` = 2; mỗi `href="#x"`/`](#x)` có `id="x"` tương ứng (lệnh: `grep -o '](#[a-z-]*)' README.md | sort -u` đối chiếu `grep -o 'id="[a-z-]*"' README.md`); mọi link tương đối trỏ tới file tồn tại.
- [ ] **Step 5: Commit** `docs(readme): plain-language architecture diagram and slimmer user README (vi)`.

### Task 2: Bản tiếng Anh và tiếng Trung

**Files:**
- Modify: `README.en.md`, `README.zh-CN.md`, `docs/guide.en.md`, `docs/guide.zh-CN.md`

- [ ] **Step 1: Áp dụng** cùng thay đổi Task 1 cho guide en/zh-CN (phần bổ sung) và viết lại README en/zh-CN với cùng mục, cùng anchor id, cùng hai sơ đồ (nhãn dịch, đặt trong `["…"]`).
- [ ] **Step 2: Kiểm tra** ba README có cùng danh sách `id="…"` theo cùng thứ tự: `for f in README*.md; do grep -o 'id="[a-z-]*"' $f | tr '\n' ' '; echo; done` → ba dòng giống nhau. Kiểm tra anchor/link như Task 1 Step 4.
- [ ] **Step 3: Commit** `docs(readme): mirror new README structure in English and Chinese`.

### Task 3: Kiểm tra hiển thị, PR và gộp

- [ ] **Step 1: Đẩy nhánh** `docs/readme-refresh` (tạo từ `main` mới nhất sau khi PR màn hình đã gộp) và mở PR.
- [ ] **Step 2: Xem bản hiển thị** của cả ba README trên GitHub (trang file của nhánh) bằng Chrome DevTools MCP; chụp hai sơ đồ ở mỗi bản. Sơ đồ phải hiện thành hình, không phải khối code; chữ tiếng Việt/Trung không vỡ. Bấm thử mọi link mục lục.
- [ ] **Step 3: Ghi trong PR** rằng link video sẽ 404 cho tới khi phát hành v0.5.0. Chờ CI xanh, review, gộp.
