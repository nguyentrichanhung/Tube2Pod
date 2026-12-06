# Màn hình "Chia sẻ ra Internet" kiểu chọn chế độ — kế hoạch thực hiện

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Làm lại `/settings/sharing` theo phương án A: dải trạng thái, thẻ "Qua tunnel" và
"Qua IP nhà" đặt cạnh nhau, có nút Sao chép và hỏi xác nhận khi xoá. Không đổi hành vi server.

**Architecture:** Thêm module view thuần `src/web/sharing_view.rs` để tính dải trạng thái và
các bước tiến độ tunnel từ trạng thái có sẵn. `render()` trong `src/web/sharing.rs` truyền kết
quả này vào template. Viết lại `templates/sharing.html`, thêm CSS vào `assets/app.css` và một
file JS nhỏ `assets/sharing.js` (tự được nhúng qua RustEmbed `assets/`).

**Tech Stack:** Rust, axum, Askama, htmx, CSS thuần.

**Spec:** `docs/superpowers/specs/2026-12-06-readme-tunnel-screen-video-design.md` §5

## Global Constraints

- Không đổi route, form action, CSRF, `local_only`, thứ tự ưu tiên origin, service tunnel/sharing.
- Không thêm dependency. Dùng token màu có sẵn (`--tint`, `--err-bg`, `--line`…), chạy ở cả sáng và tối.
- Một kiểu nút (`.btn`, `.btn-secondary`, `.btn-danger`), một kiểu thẻ (`.card`).
- Giữ đủ ý cảnh báo: đi qua Cloudflare, không mã hoá ở Cloudflare, Cloudflare không cam kết và có thể giới hạn audio, đổi địa chỉ phải theo dõi lại trong Apple Podcasts.
- Hộp xác nhận khi bật tunnel giữ nguyên câu cũ: `Feed, MP3 và ảnh bìa sẽ đi qua Cloudflare; Cloudflare không cam kết dịch vụ này và có thể giới hạn audio; mỗi lần địa chỉ đổi bạn phải theo dõi lại trong Apple Podcasts`.
- Không bao giờ ghi "Đang chia sẻ" khi người ngoài chưa chắc vào được.
- Mọi chữ hiển thị tiếng Việt, theo giọng hiện có của app.

## Review Focus

1. Cả hai chế độ cùng `enabled` (trạng thái chuyển dở) → dải theo tunnel, trang không vỡ. Test trong Task 1.
2. Tunnel bật nhưng `Reconnecting`/`Unavailable` → dải cảnh báo, không có ô địa chỉ, `tunnel_notice` vẫn hiện. Test trong Task 1 và Task 2.
3. `PUBLIC_BASE_URL` đặt sẵn → không có dải chế độ, không có thẻ, chỉ thẻ địa chỉ cấu hình sẵn. Test trong Task 2.
4. Trình duyệt không có `navigator.clipboard` (HTTP không phải localhost, trình duyệt cũ) → nút Sao chép tự chọn chữ, không lỗi JS. Kiểm tra tay trong Task 3.
5. Màn hình 390px và chế độ tối → hai thẻ xếp dọc, chữ URL dài không tràn ngang, tương phản đạt. Kiểm tra trong Task 3.

---

### Task 1: Module view thuần cho dải trạng thái và bước tiến độ

**Files:**
- Create: `src/web/sharing_view.rs`
- Modify: `src/web/mod.rs` (thêm `mod sharing_view;` cạnh `mod sharing;`)

**Interfaces:**
- Consumes: `crate::services::tunnel::runtime::TunnelState` (Copy, PartialEq).
- Produces:
  ```rust
  pub(super) struct Band { pub tone: &'static str /* "ok" | "neutral" | "warn" */, pub title: String, pub detail: Option<String> }
  pub(super) struct DirectHealth { pub enabled: bool, pub verified: bool, pub pending: bool, pub port_in_use: bool, pub cleanup_failed: bool, pub port: u16 }
  pub(super) struct Step { pub label: &'static str, pub done: bool, pub current: bool }
  pub(super) fn status_band(tunnel_enabled: bool, tunnel: TunnelState, direct: &DirectHealth) -> Band
  pub(super) fn tunnel_steps(tunnel_enabled: bool, state: TunnelState) -> Vec<Step>
  ```

Bảng chữ cố định (spec §5.3, đây là copy chính xác):

| Điều kiện (xét theo thứ tự) | tone | title | detail |
|---|---|---|---|
| tunnel bật, Online | ok | `Đang chia sẻ qua tunnel` | `Người nghe ở bất kỳ đâu mở được feed của bạn.` |
| tunnel bật, Off/Installing/Starting/Verifying | neutral | `Đang bật tunnel…` | None |
| tunnel bật, Reconnecting | warn | `Tunnel đang kết nối lại` | `Người nghe tạm thời chưa mở được feed.` |
| tunnel bật, Unavailable | warn | `Tunnel không chia sẻ được` | `Người nghe chưa mở được feed. Xem chi tiết bên dưới.` |
| IP nhà bật, port_in_use | warn | `Chia sẻ qua IP nhà đang gặp lỗi` | `Cổng {port} đang được dùng bởi chương trình khác.` |
| IP nhà bật, cleanup_failed | warn | `Chia sẻ qua IP nhà đang gặp lỗi` | `Không xác nhận được quy tắc cổng trên router.` |
| IP nhà bật, verified | ok | `Đang chia sẻ qua IP nhà` | `Người nghe ở bất kỳ đâu mở được feed của bạn.` |
| IP nhà bật, pending | neutral | `Đang kiểm tra từ Internet` | None |
| IP nhà bật, còn lại (Failed) | warn | `Chia sẻ qua IP nhà đang gặp lỗi` | `Người ngoài chưa vào được podcast của bạn.` |
| cả hai tắt | neutral | `Chưa chia sẻ — chỉ máy này xem được podcast` | None |

Các bước tunnel: `["Tải công cụ kết nối", "Mở kết nối", "Kiểm tra feed và MP3 từ Internet", "Công khai địa chỉ"]`.
Installing → bước 0 current; Starting → 0 done, 1 current; Verifying → 0–1 done, 2 current;
Online → cả 4 done, không bước nào current. Off/Reconnecting/Unavailable hoặc `tunnel_enabled == false` → `vec![]`.

- [ ] **Step 1: Viết test thất bại** trong `#[cfg(test)] mod tests` của `sharing_view.rs`:
  - `band_follows_tunnel_states`: với `tunnel_enabled = true` và mỗi trạng thái ở bảng, `tone`/`title`/`detail` đúng từng ô.
  - `band_follows_direct_health`: `DirectHealth { enabled: true, port: 8443, .. }` cho từng hàng IP nhà, kể cả `port_in_use` ưu tiên hơn `verified` (detail `Cổng 8443 đang được dùng bởi chương trình khác.`).
  - `tunnel_wins_when_both_enabled`: tunnel Online + direct verified → title `Đang chia sẻ qua tunnel`.
  - `band_when_nothing_enabled`: neutral, `Chưa chia sẻ — chỉ máy này xem được podcast`.
  - `steps_track_progress`: Verifying → `done == [true,true,false,false]`, `current == [false,false,true,false]`; Online → tất cả done; Reconnecting → rỗng; `tunnel_steps(false, Online)` → rỗng.
- [ ] **Step 2: Chạy** `cargo test --locked --bin tube2pod sharing_view` → FAIL (chưa có hàm).
- [ ] **Step 3: Cài đặt** các struct và hai hàm theo bảng trên.
- [ ] **Step 4: Chạy lại** lệnh Step 2 → PASS. `cargo clippy --locked --all-targets -- -D warnings` sạch (cho phép `dead_code` tạm thời bằng cách gọi từ Task 2 cùng PR; nếu Task 1 commit riêng, thêm `#[allow(dead_code)]` và bỏ ở Task 2).
- [ ] **Step 5: Commit** `feat(sharing): pure view model for status band and tunnel steps`.

### Task 2: Template, CSS, JS và nối `render()`

**Files:**
- Modify: `src/web/sharing.rs` (`SharingTemplate`, `render()`, các test trong `mod tests`)
- Modify: `templates/sharing.html` (viết lại toàn bộ)
- Modify: `assets/app.css` (thêm khối `.sharing-*` cuối file, cả biến thể tối nếu cần)
- Create: `assets/sharing.js`

**Interfaces:**
- Consumes: `status_band`, `tunnel_steps`, `Band`, `DirectHealth`, `Step` từ Task 1.
- Produces: `SharingTemplate` thêm `band: Option<Band>` (None khi có `configured_origin`), `steps: Vec<Step>`. Bỏ trường `tunnel_state` chỉ khi không còn dùng; vẫn hiện nhãn trạng thái tunnel trong thẻ.

Bố cục template (spec §5.4, phương án A trên visual companion):
1. `<h1>Chia sẻ ra Internet</h1>`; thẻ `change` giữ nguyên form "Đã hiểu", đặt ngay dưới tiêu đề.
2. Nếu `configured_origin`: giữ thẻ "Địa chỉ công khai" cũ, không gì khác (ngoài link quay lại).
3. Ngược lại: dải `<section class="sharing-band sharing-band--{{tone}}" role="status">` với `title` đậm và `detail`.
4. `<div class="sharing-modes">` (grid 2 cột ≥ 769px, 1 cột dưới đó), hai `<section class="card sharing-mode">`, thẻ đang bật thêm class `is-active` (viền `--accent` 2px). Mỗi thẻ có `<h2>` và nhãn `.badge`/`.badge-ok` "Đang bật"/"Tắt".
   - **Thẻ tunnel:** mô tả `Không cần cấu hình router.`; nhãn trạng thái tunnel hiện tại (`tunnel_state`) khi bật; `<ol class="sharing-steps">` từ `steps` (done: `✓`, current: `aria-current="step"`); `tunnel_notice` với `role="status"`; khi có `tunnel_origin`: `<div class="sharing-url"><input readonly id="tunnel-url" value="…"><button type="button" class="btn" data-copy="tunnel-url">Sao chép</button></div>`; cảnh báo một lần: `Nội dung đi qua Cloudflare và không được mã hoá ở đó. Cloudflare không cam kết dịch vụ này và có thể giới hạn audio. Mỗi lần địa chỉ đổi, bạn phải theo dõi lại feed trong Apple Podcasts.` Nút:
     - tắt và IP nhà tắt: `Bật tunnel` (`.btn`), `hx-confirm` = câu đồng ý cũ.
     - tắt và IP nhà bật: `Chuyển sang tunnel` (`.btn-secondary`), `hx-confirm` = câu đồng ý cũ + ` Chia sẻ qua IP nhà sẽ tắt.`
     - bật: `Tắt tunnel` (`.btn-secondary`).
     - luôn có: `Xoá thông tin tunnel…` (`.btn-danger`, form `hx-boost="true"` `hx-confirm="Xoá thông tin tunnel đã lưu trên máy này?"`).
   - **Thẻ IP nhà:** mô tả `Địa chỉ ổn định hơn, nhưng cần router hỗ trợ UPnP hoặc mở cổng 443.`
     - tắt: form `/settings/sharing/enable`; nút `Bật chia sẻ qua IP nhà` nếu tunnel tắt, hoặc `Chuyển sang IP nhà` (`.btn-secondary`) với `hx-boost="true" hx-confirm="Tunnel sẽ tắt và địa chỉ tunnel ngừng hoạt động. Chuyển sang IP nhà?"` nếu tunnel bật; `cleanup_failed` alert giữ nguyên.
     - bật: toàn bộ nội dung chi tiết hiện có (địa chỉ, network, mapping, nat, cert, unreachable, port_in_use, expires/retry/renewal, "Tải lại trạng thái", khối "Mở cổng trên router" khi `manual`), giữ nguyên chữ.
     - `enabled || saved`: hàng nút Kiểm tra lại / Tắt chia sẻ / Xoá thông tin chia sẻ như cũ, trong thẻ này.
   - `notice` (thông báo của thao tác IP nhà) hiện trong thẻ IP nhà.
5. Thẻ "Hoạt động gần đây" nếu có `events`; link "Quay lại Cài đặt".
6. `<script src="/assets/sharing.js" defer></script>`.

`assets/sharing.js`: với mỗi `[data-copy]`, click → `navigator.clipboard.writeText(input.value)` nếu có, ngược lại `input.select()`; đổi chữ nút thành `Đã sao chép` 2 giây rồi trả lại. Input vẫn tự chọn khi click như cũ.

CSS: `.sharing-band` (flex, padding 12–16px, radius `--radius`, nền `--tint` cho ok, `--paper` + viền `--line` cho neutral, `--err-bg` cho warn, chấm tròn 10px trước title), `.sharing-modes` (grid, gap 16px), `.sharing-mode.is-active`, `.sharing-steps` (list không bullet), `.sharing-url` (input flex 1, `font-family: ui-monospace`, `text-overflow: ellipsis`), `.sharing-warning` (chữ `--muted`, viền trái 3px `--line-strong`). Nút có trạng thái `:active` (`transform: translateY(1px)`) nếu `app.css` chưa có.

- [ ] **Step 1: Cập nhật/viết test thất bại** trong `src/web/sharing.rs`:
  - Sửa `sharing_page_shows_tunnel_consent_text`: vẫn chứa câu đồng ý cũ (trong `hx-confirm`), chứa câu cảnh báo mới, chứa `Chưa chia sẻ — chỉ máy này xem được podcast`, chứa `Bật tunnel` và `Bật chia sẻ qua IP nhà`.
  - Sửa `online_tunnel_shows_connected_status_and_address`: bỏ assert `<p>Đã kết nối</p>`; assert có `Đang chia sẻ qua tunnel`, `data-copy="tunnel-url"`, origin, `Công khai địa chỉ`, `Chuyển sang IP nhà`, `Tunnel sẽ tắt và địa chỉ tunnel ngừng hoạt động. Chuyển sang IP nhà?`.
  - Mới `tunnel_forget_asks_for_confirmation`: trang chứa `hx-confirm="Xoá thông tin tunnel đã lưu trên máy này?"`.
  - Mới `direct_sharing_band_and_switch_label`: dùng `FakeNetwork` như `first_enable_retains_discovered_network_status`, bật IP nhà → trang chứa `Đang kiểm tra từ Internet` (cert Pending), `Chuyển sang tunnel`, và `Chia sẻ qua IP nhà sẽ tắt.`
  - Mới `configured_origin_hides_mode_cards`: `app(dir, Some("https://pod.example.com"))` → không chứa `sharing-band`, `Qua tunnel`, `Bật tunnel`; vẫn chứa `Đang dùng địa chỉ cấu hình sẵn`.
  - Các test chữ hiện có của IP nhà (`rendered_network_states_and_bind_destination`, `failed_renewal_…`, `enable_renders_ip_…`, `recheck_too_soon_…`) phải vẫn đúng không sửa assert; nếu một assert phụ thuộc cấu trúc HTML cũ thì sửa assert, không đổi chữ hiển thị.
- [ ] **Step 2: Chạy** `cargo test --locked --bin tube2pod web::sharing` → các test mới/sửa FAIL.
- [ ] **Step 3: Cài đặt** `render()` (dựng `DirectHealth` từ `status`: `verified = matches!(status.cert, CertState::Verified{..})`, `pending = matches!(status.cert, CertState::Pending)`), template, CSS, JS như mô tả.
- [ ] **Step 4: Chạy** `cargo test --locked --all-targets` → PASS toàn bộ; `cargo fmt --all -- --check` và `cargo clippy --locked --all-targets -- -D warnings` sạch.
- [ ] **Step 5: Commit** `feat(sharing): mode-chooser sharing screen with status band, copy and confirmations`.

### Task 3: Kiểm tra trực quan, taste-skill, PR và gộp

**Files:**
- Không đổi code, trừ khi kiểm tra phát hiện lỗi (sửa trong `templates/sharing.html`/`assets/app.css`, commit `fix(sharing): …`).

- [ ] **Step 1: Tạo snapshot** bằng test có sẵn: `T2P_SHARING_SNAPSHOT=/tmp/t2p-sharing/online.html cargo test --locked --bin tube2pod online_tunnel_shows_connected_status_and_address`. Tạo thêm snapshot "chưa chia sẻ" và "IP nhà bật" bằng cách thêm cùng hook env (`T2P_SHARING_SNAPSHOT_OFF`, `T2P_SHARING_SNAPSHOT_DIRECT`) vào `sharing_page_shows_tunnel_consent_text` và `direct_sharing_band_and_switch_label`.
- [ ] **Step 2: Chụp** mỗi snapshot ở 1440×900, 768×1024, 390×844, sáng và tối (tối: trong bản sao snapshot, bỏ thẻ `<script …theme.js>` vì nó ghi đè theo hệ thống, rồi thêm `data-theme="dark"` vào `<html>`) bằng `node <taste-skill>/scripts/shoot.mjs --url <file> --w <w> --out /tmp/t2p-sharing/<tên>.png`. Mở từng ảnh xem: không tràn ngang, thẻ xếp dọc ở 390/768, URL dài cắt bằng ellipsis, dải và nút đủ tương phản.
- [ ] **Step 3: Chạy** `node <taste-skill>/scripts/consistency.mjs <snapshot> --widths 1440,768,390 --page software` và `node <taste-skill>/assets/layout/check.mjs --url <snapshot> --sizes 1440x900,768x1024,390x844`. Sửa mọi FAIL thuộc nhóm lề/tương phản/kiểu nút/tràn; ghi các FAIL thuộc nhóm trang marketing (hero, section-height, photo, copy-headline…) vào mô tả PR là "không áp dụng cho trang quản trị" kèm lý do.
- [ ] **Step 4: Kiểm tra tay trên app thật**: `cargo run --locked --bin tube2pod -- --config <env thử trong /tmp>`, mở `http://localhost:8402/settings/sharing` qua Chrome DevTools MCP; bấm Sao chép (thấy `Đã sao chép`); thử trong ngữ cảnh không có clipboard (`delete navigator.clipboard` trên console rồi bấm) → chữ được chọn, không lỗi console; bấm Xoá thông tin tunnel → hộp xác nhận hiện. Không bật tunnel thật.
- [ ] **Step 5: Đẩy nhánh** `feat/sharing-mode-screen`, mở PR vào `main` kèm ảnh chụp (đính vào mô tả PR, không commit ảnh), kết quả test và mục "không áp dụng". Chờ CI xanh trên cả linux/macOS/windows, review nhánh, rồi gộp (chủ dự án đã cho phép tự gộp).
