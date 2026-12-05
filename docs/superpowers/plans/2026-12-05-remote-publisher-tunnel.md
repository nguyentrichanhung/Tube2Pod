# Remote Publisher qua Quick Tunnel — kế hoạch triển khai

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Chế độ chia sẻ "Qua tunnel" chạy được sau NAT/CGNAT, không cần mở cổng hay tạo tài khoản. Khi URL đổi, URL mới được kiểm tra rồi báo về app Tube2Pod trên iPhone qua ntfy (đã mã hoá), để chủ máy theo dõi lại feed trong Apple Podcasts.

**Architecture:**
- Tube2Pod tự tải `cloudflared` và chạy nó như tiến trình con, trỏ vào public router loopback đã có (`BIND_PUBLIC`).
- Module `services/tunnel` mới lo các việc: giám sát tiến trình, kiểm tra URL, lưu origin và `rev` vào SQLite, ghi bảng `publish_events`.
- Module `services/notify` mới lo việc mã hoá payload bằng ChaCha20-Poly1305 với khoá riêng của từng thiết bị, rồi POST lên ntfy (có thử lại và đăng lại định kỳ).
- App Flutter nhận topic và khoá qua route LAN-only `/v1/notify`. App poll ntfy, giải mã, cập nhật origin, rồi hiện màn hình "Địa chỉ đã đổi".
- **Không** refactor `services/sharing/runtime.rs`. Tunnel là một runtime độc lập. Thứ tự ưu tiên origin được quyết định ở `AppState`.

**Tech Stack:** Rust 1.85, tokio, axum 0.8, sqlx/SQLite, reqwest, `ring` (AEAD), Askama/HTMX. Flutter (Dart ^3.14), gói `cryptography`.

**Spec:** `docs/superpowers/specs/2026-12-05-remote-publisher-review-design.md` (đã duyệt 05/12/2026). Đọc §12, §13, §16 và §18 trước khi làm bất kỳ task nào.

## Global Constraints

- Chỉ một chế độ chia sẻ được bật tại một thời điểm: tunnel, IP trực tiếp, hoặc tắt. Bật chế độ này phải tắt chế độ kia trong cùng thao tác.
- Thứ tự origin: `PUBLIC_BASE_URL` > tunnel > chia sẻ IP > relay.
- Tunnel chỉ trỏ vào `http://<BIND_PUBLIC>` (mặc định `127.0.0.1:8401`). Admin, owner và API mobile không bao giờ đi qua tunnel.
- `cloudflared` phiên bản `2026.12.0`, chạy với `--no-autoupdate`. URL tải và sha256 (lấy từ GitHub API ngày 05/12/2026, phải xác minh lại khi tải):
  - `cloudflared-linux-amd64`: `55a73f40dfac9bee4a3bde83d8e8ff9364ba35816c4921adca949dc4fb9ba3ef`
  - `cloudflared-windows-amd64.exe`: `d0e5ea55d46d0d28e5b55029f5a960b08751594634eb75e43652aeeb0082bcba`
  - `cloudflared-darwin-arm64.tgz`: `898c3fbb9660b56c1badc03e9cb978e9c503c206dc9ce611126da681de726d60`
  - `cloudflared-darwin-amd64.tgz`: `09d1bf18ac1659e14d008e4111be2e312b0227173ace39f96219c8e1fa3bf5a7`
  - Base URL: `https://github.com/cloudflare/cloudflared/releases/download/2026.12.0/`
- Cấu hình mới:
  - `CLOUDFLARED_PATH`: mặc định `<DATA_DIR>/tools/cloudflared` (thêm `.exe` trên Windows).
  - `NTFY_URL`: mặc định `https://ntfy.sh`.
  - `TUNNEL_HEALTH_FAIL_MINUTES`: mặc định `5`.
- Topic và khoá ntfy lưu trong `<DATA_DIR>/notify/<device_id>.json`. Thư mục quyền 0700, file quyền 0600. **Không** lưu trong SQLite.
- Payload ntfy: JSON `{"v":1,"rev":<u64>,"origin":"https://…","issued_at":<unix>}`.
  - Khung tin: `base64url_nopad(nonce[12] ‖ ciphertext ‖ tag[16])`.
  - AEAD là ChaCha20-Poly1305, khoá 32 byte, AAD = bytes UTF-8 của topic.
  - Topic = `t2p-` + base64url_nopad(16 byte ngẫu nhiên).
- Khi request đi qua tunnel (tunnel đang bật **hoặc** request có header `cf-ray`), dùng các header sau (chủ dự án chốt: không cho Cloudflare giữ bản sao):
  - Audio và cover: `Cache-Control: private, no-store`.
  - Feed: `Cache-Control: no-cache`.
  - Các trường hợp khác giữ header hiện có.
- Câu xác nhận khi bật tunnel, giữ đúng nội dung: "Feed, MP3 và ảnh bìa sẽ đi qua Cloudflare; Cloudflare không cam kết dịch vụ này và có thể giới hạn audio; mỗi lần địa chỉ đổi bạn phải theo dõi lại trong Apple Podcasts".
- Thông báo đổi địa chỉ của tunnel: "Địa chỉ đã đổi từ {from} sang {to} lúc {giờ}. Hãy mở app Tube2Pod hoặc theo dõi lại feed mới trong Apple Podcasts."
- Mỗi lần URL đổi phải đủ ba bước theo thứ tự: kiểm tra → ghi registry (một transaction) → phát thông báo. Không công bố URL chưa qua kiểm tra.
- UI tiếng Việt. Không hiện SHA, ID kỹ thuật hay topic ra giao diện.
- **Hai chỗ lệch spec** (quyết định của người viết kế hoạch, để không phải refactor `sharing/runtime.rs` và không migrate key cũ):
  - Spec §18 nêu key `sharing_mode`. Kế hoạch dùng `tunnel_enabled` cùng với `sharing_enabled` đang có, loại trừ nhau ở handler.
  - Spec §16.4 nói `Runtime::public_origin()` trả origin tunnel. Kế hoạch quyết định thứ tự ưu tiên ở `AppState`.
- Không tự mở dịch vụ ra Internet trong lúc phát triển hay test tự động. Test chỉ dùng launcher giả và ntfy giả (local). Mọi lần chạy `cloudflared` thật phải có chủ dự án cho phép (Task 0, Task 11).

## Review Focus

1. **`cloudflared` thoát ngay vì máy có sẵn `~/.cloudflared/config.yml`.** Tiến trình con phải chạy với HOME/USERPROFILE và cwd riêng trong `<DATA_DIR>/tunnel`. Test nằm ở Task 4 (`spawn_uses_isolated_home`).
2. **Hostname mới chưa resolve được ngay** (DNS của `trycloudflare.com` cần vài giây). Bước kiểm tra phải thử lại tối đa 120 giây trước khi coi là lỗi, chứ không thất bại ngay lần đầu. Test ở Task 3 (`verify_retries_until_ready`).
3. **Tunnel bật nhưng chưa có show nào bật RSS và có tập đã phát hành.** Chỉ kiểm tra `/healthz` thì vẫn coi là đạt và vẫn báo URL. Test ở Task 3 (`verify_without_published_show_checks_health_only`).
4. **Thiết bị bị thu hồi vẫn nhận tin.** Thu hồi thiết bị phải xoá file kênh của nó; lần publish sau không gửi tới topic đó. Test ở Task 2 (`revoked_device_channel_is_removed`) và Task 7.
5. **Tin cũ đến sau tin mới, hoặc tin giả mạo.** Mỗi lần đăng lại sau 6 giờ, hoặc khi nhiều URL đổi liên tiếp, app nhận lại tin `rev` cũ; ai đó cũng có thể POST rác lên topic. App phải giữ origin của `rev` cao nhất và bỏ qua mọi tin giải mã lỗi. Test ở Task 8 (`ignores_stale_and_forged_messages`).

---

### Task 0: PoC P0 — chủ dự án chạy tay (chặn mọi task sau)

**Files:** ghi kết quả vào cuối file này, mục "Kết quả Task 0". Che hostname và token.

- [ ] **Bước 1:** Chạy Tube2Pod với một `DATA_DIR` riêng, không dùng dữ liệu thật. Tạo một show test. Tạo MP3 12 giờ ở 64/96/128/320 kbps bằng `ffmpeg -f lavfi -i "sine=frequency=440:duration=43200" -b:a 128k test128.mp3` (đổi `-b:a` cho từng mức), rồi đưa thành tập đã phát hành. Nếu UI không nhận file local, làm theo đường "source audio" đang có.
- [ ] **Bước 2:** Tải `cloudflared` 2026.12.0, kiểm sha256, rồi chạy `cloudflared tunnel --no-autoupdate --url http://127.0.0.1:8401 --metrics 127.0.0.1:20241`. Lấy hostname bằng `curl -s 127.0.0.1:20241/quicktunnel`.
- [ ] **Bước 3 (P0-1):** Trên iPhone, tắt Wi-Fi, dùng 4G. Mở Apple Podcasts → Thư viện → "Theo dõi chương trình bằng URL" và dán `https://<host>/feed/<token>.xml`. **Đạt** khi show hiện ra, phát được và tua được tập 128 kbps.
- [ ] **Bước 4 (P0-2):** Ghi log `User-Agent` và `cf-connecting-ip` của các request `/feed` trong 24 giờ, để biết feed được refresh từ iPhone hay từ server của Apple.
- [ ] **Bước 5 (P0-3):** Ngắt mạng máy nhà 30 giây, 2 phút và 10 phút. Mỗi lần ghi lại hostname có còn như cũ không.
- [ ] **Bước 6 (P0-4):** Từ một mạng ngoài nhà, chạy `curl -o` để tải hết từng file. Ngắt giữa chừng rồi `curl -C -` để tải tiếp. Thử `curl -r` với 20 khoảng byte ngẫu nhiên. So sha256 với file gốc. Ghi tốc độ tải, RAM/CPU của cả hai tiến trình, và header `cf-cache-status`, `cf-ray`.
- [ ] **Bước 7 (P0-6):** Trên iPhone, mở `podcasts://<host>/feed/<token>.xml` bằng Safari hoặc Notes. Ghi lại kết quả: mở được màn theo dõi hay không.
- [ ] **Bước 8:** Chấm đạt/không đạt. Nếu P0-1 hoặc P0-4 không đạt thì **dừng kế hoạch**, quay lại spec §20 câu 2.

### Task 1: Tải `cloudflared` theo yêu cầu

**Files:**
- Modify: `src/setup/tools.rs`, `Cargo.toml` (thêm `flate2 = "1"`; chuyển `tar` sang `[target.'cfg(any(target_os = "linux", target_os = "macos"))'.dependencies]`)
- Modify: `src/config.rs` (thêm `cloudflared_path: PathBuf`, `ntfy_url: Url`, `tunnel_health_fail: Duration`)

**Interfaces:**
- Produces:
  - `pub async fn install_cloudflared(dir: &Path) -> anyhow::Result<PathBuf>` trả đường dẫn binary đã cài.
  - `Config.cloudflared_path`, `Config.ntfy_url`, `Config.tunnel_health_fail`.

- [ ] **Bước 1:** Viết các test fail sau:
  - `cloudflared_assets_pin_release`: `cloudflared_asset_for(os, arch)` với 4 cặp (`linux/x86_64`, `windows/x86_64`, `macos/aarch64`, `macos/x86_64`) trả đúng URL, sha256 và format (`Raw`, `Raw`, `TarGz`, `TarGz`). Cặp không hỗ trợ trả `Err`.
  - `extracts_cloudflared_from_tgz`: tạo một `.tgz` chứa file `cloudflared`; `extract` lấy đúng bytes.
  - `version_flag_for_cloudflared`: hàm chọn cờ version trả `"--version"` cho tên bắt đầu bằng `cloudflared`.
  - `config_tunnel_defaults`: `cloudflared_path` = `<data_dir>/tools/cloudflared{EXE_SUFFIX}`, `ntfy_url` = `https://ntfy.sh/`, `tunnel_health_fail` = 300 giây. Mỗi biến env ghi đè được.
- [ ] **Bước 2:** Chạy `cargo test setup::tools config::` và xác nhận các test trên FAIL.
- [ ] **Bước 3:** Cài đặt:
  - Thêm `Format::TarGz`, `fn cloudflared_asset_for(os: &str, arch: &str) -> anyhow::Result<Asset>`.
  - `install_cloudflared(dir)` gọi `install_assets(dir, &[asset], |_| {})`. `install()` của setup wizard **không** cài `cloudflared`.
  - Tách cờ version thành `fn version_flag(name: &str) -> &'static str`.
- [ ] **Bước 4:** Chạy `cargo test setup::tools config::`: PASS.
- [ ] **Bước 5:** Kiểm tra `src/uninstall/purge.rs`: gỡ cài đặt có xoá `<DATA_DIR>/tools` cùng dữ liệu không. Nếu không, thêm `tools/cloudflared*` vào danh sách xoá, kèm test.
- [ ] **Bước 6:** Commit `feat(tunnel): on-demand cloudflared download`.

### Task 2: Kênh thông báo theo thiết bị (`services/notify`)

**Files:**
- Create: `src/services/notify.rs`; Modify: `src/services/mod.rs`, `Cargo.toml` (thêm `ring = "0.17"`, crate đã có trong cây phụ thuộc)

**Interfaces:**
- Produces:
  - `pub struct Channel { pub topic: String, pub key: [u8; 32] }` (Serialize/Deserialize; key mã hoá base64url).
  - `pub struct Payload { pub v: u8, pub rev: u64, pub origin: String, pub issued_at: i64 }`.
  - `pub fn channel_for(data_dir: &Path, device_id: &str) -> io::Result<Channel>`: tạo mới nếu chưa có.
  - `pub fn remove_channel(data_dir: &Path, device_id: &str) -> io::Result<()>`.
  - `pub fn channels(data_dir: &Path) -> io::Result<Vec<(String, Channel)>>`.
  - `pub fn seal(channel: &Channel, payload: &Payload) -> String`, `pub fn open(channel: &Channel, message: &str) -> Option<Payload>` (`open` dùng cho test Rust và làm vector đối chiếu với Dart).
  - `pub async fn publish(client: &reqwest::Client, ntfy: &Url, data_dir: &Path, payload: &Payload) -> Delivery`, với `pub enum Delivery { Delivered, NoDevices, Failed(String) }`. Trả `Delivered` khi mọi POST `{ntfy}/{topic}` trả 2xx.

- [ ] **Bước 1:** Viết các test fail sau:
  - `channel_is_created_once_and_private`: gọi hai lần thì cùng topic; topic khớp `^t2p-[A-Za-z0-9_-]{22}$`; trên unix file có mode `0o600`, thư mục `0o700`.
  - `seal_open_roundtrip`: `open(seal(p)) == Some(p)`.
  - `open_rejects_wrong_key_wrong_topic_and_garbage`: sai khoá, sai topic (AAD), hoặc chuỗi `"hello"` đều trả `None`.
  - `revoked_device_channel_is_removed`: sau `remove_channel`, `channels()` không còn thiết bị đó.
  - `publish_posts_to_every_device_topic`: dựng server axum local làm ntfy giả với 2 kênh. Nhận được 2 POST, body mở được bằng `open`. Trả `Delivered`.
  - `publish_reports_failure_on_5xx`: ntfy giả trả 503 thì kết quả là `Failed(_)`.
- [ ] **Bước 2:** Chạy `cargo test services::notify` và xác nhận FAIL.
- [ ] **Bước 3:** Cài đặt bằng `ring::aead::{LessSafeKey, UnboundKey, CHACHA20_POLY1305, Nonce, Aad}` với nonce ngẫu nhiên từ `ring::rand::SystemRandom`. Ghi file nguyên tử (temp rồi rename), đặt quyền 0600 trước khi rename.
- [ ] **Bước 4:** Chạy lại: PASS. Ghi một vector cố định (key, topic, nonce, payload → message) vào `tests/support/notify_vector.json` để Task 8 đối chiếu.
- [ ] **Bước 5:** Commit `feat(notify): encrypted per-device ntfy channel`.

### Task 3: Kiểm tra URL và registry tunnel

**Files:**
- Create: `migrations/0008_publish_events.sql`, `src/db/publish_events.rs`, `src/services/tunnel/mod.rs`, `src/services/tunnel/verify.rs`, `src/services/tunnel/registry.rs`
- Modify: `src/db/mod.rs`, `src/services/mod.rs`

**Interfaces:**
- Consumes: `notify::Payload` (Task 2).
- Produces:
  - Bảng `publish_events(id INTEGER PRIMARY KEY, kind TEXT NOT NULL, origin TEXT, rev INTEGER, created_at INTEGER NOT NULL, delivery TEXT NOT NULL DEFAULT 'none' CHECK (delivery IN ('none','pending','delivered','failed')), attempts INTEGER NOT NULL DEFAULT 0, last_error TEXT)`.
  - `pub enum EventKind { TunnelStarted, TunnelDisconnected, TunnelReconnecting, TunnelRecovered, PublicUrlChanged, RssUrlChanged, PublishingUnavailable, NotificationDeliveryFailed }`, lưu dạng `SCREAMING_SNAKE_CASE`.
  - `db::publish_events::{record(pool, kind, origin: Option<&str>, rev: Option<u64>, delivery) -> AppResult<i64>, set_delivery(pool, id, delivery, error: Option<&str>) -> AppResult<()>, recent(pool, limit) -> AppResult<Vec<Event>>}`.
  - `pub async fn verify(client: &reqwest::Client, origin: &Url, probe: Option<Probe>, deadline: Duration) -> Result<(), VerifyError>`, với `pub struct Probe { pub feed_path: String }` (path `/feed/<token>.xml` của một show đang bật RSS, đủ thông tin và có ít nhất một tập đã phát hành).
  - `pub async fn probe(pool: &SqlitePool) -> AppResult<Option<Probe>>`.
  - Registry (settings): `tunnel_enabled` ("0"/"1"), `tunnel_origin`, `tunnel_rev`, `tunnel_previous_origins` (mảng JSON, tối đa 10, không trùng), `tunnel_change` (JSON `AddressChange` của module sharing).
  - `pub async fn commit_origin(pool: &SqlitePool, origin: &Url) -> AppResult<Commit>`, với `pub enum Commit { Unchanged, Changed { rev: u64, change: AddressChange } }`. Thực hiện trong một transaction. Origin trùng với `tunnel_origin` thì trả `Unchanged`. Origin mới thì tăng rev, đẩy origin cũ vào `tunnel_previous_origins`, và ghi `tunnel_change` nếu có origin cũ.

- [ ] **Bước 1:** Viết các test fail sau, dùng `db::test_pool()` và public router thật (`web::public::router`) trên `127.0.0.1:0`:
  - `verify_checks_feed_head_and_range`: show đã phát hành → `Ok`. Server giả trả 200 cho Range thay vì 206 → `Err(VerifyError::Range)`.
  - `verify_retries_until_ready`: server bắt đầu trả lời sau 2 giây → `Ok` (deadline 10 giây). Server không bao giờ trả lời → `Err(VerifyError::Timeout)`.
  - `verify_without_published_show_checks_health_only`: `probe` trả `None`, `/healthz` OK → `Ok`.
  - `commit_origin_is_atomic_and_monotonic`: lần đầu → `Changed{rev:1}`, không có `tunnel_change`. Origin khác → `Changed{rev:2}`, `change.from` là origin cũ. Gọi lại cùng origin → `Unchanged`. Đổi 12 lần → previous giữ 10 phần tử.
  - `events_record_and_update_delivery`.
- [ ] **Bước 2:** Chạy `cargo test services::tunnel db::publish_events` và xác nhận FAIL.
- [ ] **Bước 3:** Cài đặt. `verify` lần lượt: `GET /healthz` = 200; nếu có probe thì `GET feed` = 200, đọc URL enclosure đầu tiên trong XML (dùng quick-xml); `HEAD enclosure` = 200 có `Content-Length`; `GET enclosure` với `Range: bytes=0-1` = 206 có `Content-Range: bytes 0-1/…`. Mọi lỗi thì thử lại sau 3 giây cho tới `deadline`. Giá trị thật là 120 giây.
- [ ] **Bước 4:** Chạy lại: PASS.
- [ ] **Bước 5:** Commit `feat(tunnel): endpoint verification and origin registry`.

### Task 4: Supervisor và launcher `cloudflared`

**Files:**
- Create: `src/services/tunnel/launcher.rs`, `src/services/tunnel/runtime.rs`
- Modify: `src/services/tunnel/mod.rs`

**Interfaces:**
- Consumes: `verify`, `probe`, `commit_origin`, `publish_events` (Task 3); `notify::publish` (Task 2); `install_cloudflared` (Task 1).
- Produces:
  - `#[async_trait] pub trait Launcher: Send + Sync { async fn start(&self) -> anyhow::Result<Box<dyn Running>>; }`
  - `#[async_trait] pub trait Running: Send { fn origin(&self) -> &Url; async fn exited(&mut self) -> anyhow::Result<()>; async fn stop(self: Box<Self>); }`
  - `pub struct Cloudflared { pub binary: PathBuf, pub target: SocketAddr, pub home: PathBuf }`, cài đặt `Launcher`.
  - `pub struct Runtime` (dùng qua `Arc<Runtime>`), với các method:
    - `pub async fn start_if_enabled(self: &Arc<Self>, state: AppState) -> AppResult<()>`
    - `pub async fn enable(self: &Arc<Self>, state: AppState) -> AppResult<()>`
    - `pub async fn disable(&self, pool: &SqlitePool) -> AppResult<()>`
    - `pub async fn forget(&self, pool: &SqlitePool, data_dir: &Path) -> AppResult<()>`
    - `pub async fn shutdown(&self)`
    - `pub fn status(&self) -> TunnelStatus`
    - `pub fn public_origin(&self) -> Option<Url>`
    - `pub fn previous_origins(&self) -> Vec<String>`
    - `pub async fn dismiss_change(&self, pool: &SqlitePool, expected: AddressChange) -> AppResult<()>`
    - `#[cfg(test)] pub fn set_launcher(&self, l: Arc<dyn Launcher>)`
  - `pub struct TunnelStatus { pub enabled: bool, pub state: TunnelState, pub origin: Option<Url>, pub change: Option<AddressChange>, pub last_error: Option<String>, pub since: i64 }`.
  - `pub enum TunnelState { Off, Installing, Starting, Verifying, Online, Reconnecting { retry_at: i64 }, Unavailable }`.

Hành vi đã chốt:
- **Khởi động `cloudflared`:** `cloudflared tunnel --no-autoupdate --url http://<target> --metrics 127.0.0.1:<cổng trống>`. Đặt env `HOME`, `USERPROFILE`, `XDG_CONFIG_HOME` = `home`, cwd = `home` (`<DATA_DIR>/tunnel`). Bật `kill_on_drop(true)`. Trên unix chạy trong process group riêng (`process_group(0)`).
- **Lấy hostname:** poll `GET /quicktunnel` mỗi 500 ms, tối đa 60 giây, cho tới khi `hostname` khác rỗng.
- **`stop`:** trên unix gửi SIGTERM tới process group, chờ 5 giây, quá hạn thì kill. Trên Windows kill.
- **Vòng giám sát:**
  1. `start` → `verify` (deadline 120 giây) → `commit_origin`.
  2. Nếu `Changed`: ghi `PUBLIC_URL_CHANGED` và `RSS_URL_CHANGED` (cùng `rev`), rồi `notify::publish`; ghi `delivery` vào sự kiện `PUBLIC_URL_CHANGED`. Nếu `Unchanged`: ghi `TUNNEL_RECOVERED`.
  3. Health: `GET {origin}/healthz` mỗi 60 giây. Lỗi liên tục ≥ `tunnel_health_fail` thì `TUNNEL_DISCONNECTED` và khởi động lại.
  4. Tiến trình thoát: `TUNNEL_DISCONNECTED` → `TUNNEL_RECONNECTING`, backoff 1, 2, 4… tối đa 300 giây.
  5. `verify` thất bại: `PUBLISHING_UNAVAILABLE`, dừng tiến trình rồi backoff như trên.
- **Gửi thông báo thất bại:** ghi `NOTIFICATION_DELIVERY_FAILED`, thử lại sau 1, 5, 15, 60 phút.
- **Đăng lại:** mỗi 6 giờ đăng lại payload của `rev` hiện tại (cùng `rev`).
- **Trạng thái và thứ tự thao tác:**
  - `enable` ghi `tunnel_enabled=1`, ghi `TUNNEL_STARTED`, cài `cloudflared` nếu thiếu (`Installing`), rồi chạy vòng giám sát.
  - `disable` ghi `tunnel_enabled=0`, dừng tiến trình, `public_origin()` trả `None` ngay.
  - `forget` = `disable` + xoá các key `tunnel_*` + xoá `<DATA_DIR>/tunnel`.
  - Mọi thao tác chuyển trạng thái được tuần tự hoá bằng một `tokio::sync::Mutex`.

- [ ] **Bước 1:** Viết các test fail sau, dùng `FakeLauncher` trả origin `http://127.0.0.1:<port>` của public router test, và đếm số lần `start`:
  - `enable_publishes_verified_origin_once`
  - `restart_with_same_origin_does_not_notify`
  - `process_exit_restarts_with_backoff_and_new_origin_notifies` (dùng `tokio::time::pause`)
  - `verify_failure_marks_unavailable_and_does_not_commit`
  - `health_failures_restart_after_threshold`
  - `failed_delivery_retries_then_succeeds`
  - `republishes_current_rev_every_six_hours`
  - `disable_stops_process_and_clears_public_origin`
  - `forget_removes_tunnel_settings_and_dir`
- [ ] **Bước 2:** Viết test fail `spawn_uses_isolated_home` (chỉ unix): dùng `test_tools::tool` (hoặc một script tạm) làm `cloudflared` giả. Script ghi `$HOME` và các đối số ra file, rồi phục vụ `/quicktunnel` trên cổng `--metrics`. Kiểm tra `HOME == <DATA_DIR>/tunnel`, có cờ `--no-autoupdate`, và `--url http://127.0.0.1:<port>`. Có thể thay `test_tools` bằng một binary test nhỏ trong `tests/support/` nếu thấy gọn hơn.
- [ ] **Bước 3:** Chạy `cargo test services::tunnel` và xác nhận FAIL.
- [ ] **Bước 4:** Cài đặt cho tới khi PASS. Ghi chú `shortcut:` cho việc chọn cổng metrics bằng bind `:0` rồi đóng lại, vì có race nhỏ.
- [ ] **Bước 5:** Commit `feat(tunnel): cloudflared supervisor`.

### Task 5: Nối vào ứng dụng — AppState, main, cache header, loại trừ chế độ

**Files:**
- Modify: `src/state.rs`, `src/main.rs`, `src/web/public.rs`, các fixture test đang dựng `AppState` (tìm bằng `grep -rn "AppState {" src`)

**Interfaces:**
- Consumes: `tunnel::Runtime` (Task 4).
- Produces:
  - Trường mới `AppState.tunnel: Arc<tunnel::Runtime>`.
  - `AppState::address_change() -> Option<(Source, AddressChange)>`, với `pub enum Source { Tunnel, Direct }`. Trả thay đổi của chế độ đang thắng.
  - `mobile_public_origin()`: khi tunnel thắng, previous = `tunnel.previous_origins()` nối `sharing.previous_origins()`, bỏ trùng.

- [ ] **Bước 1:** Viết các test fail sau:
  - `state::tests::origin_precedence_override_tunnel_ip_relay`: đủ 4 tổ hợp.
  - `public::tests::tunnel_requests_are_not_cacheable`: request có header `cf-ray` → audio và cover có `private, no-store`, feed có `no-cache`. Request không có `cf-ray` và tunnel tắt → header như cũ. Tunnel bật, không có `cf-ray` → `private, no-store`.
  - `public::tests::tunnel_does_not_expose_admin_routes`: qua public router, `/`, `/settings`, `/v1/shows`, `/v1/pair`, `/feed/sai.xml`, `/audio/x/..%2F..%2Fetc%2Fpasswd` đều trả 404.
  - `mobile_api::tests::connection_rewrites_from_ip_to_tunnel`.
- [ ] **Bước 2:** Chạy `cargo test state:: web::public mobile_api::` và xác nhận FAIL.
- [ ] **Bước 3:** Cài đặt:
  - Trong `main.rs`: khởi tạo `tunnel` với launcher `Cloudflared { binary: cfg.cloudflared_path, target: public_addr, home: data_dir/tunnel }`, gọi `start_if_enabled` sau khi public listener đã bind, và gọi `tunnel.shutdown()` trong `shutdown_http` cùng với `sharing`.
  - Cache header: thêm `fn cache_policy(state, headers) -> CachePolicy` trong `public.rs`.
- [ ] **Bước 4:** Chạy `cargo test`: toàn bộ PASS. Chạy `cargo clippy --all-targets -- -D warnings` và `cargo fmt --check`.
- [ ] **Bước 5:** Commit `feat(tunnel): wire tunnel origin into app state and public headers`.

### Task 6: Giao diện web — trang Chia sẻ, trang Feed, thu hồi thiết bị

**Files:**
- Modify: `src/web/sharing.rs`, `templates/sharing.html`, `src/web/shows.rs`, template của trang Feed (tìm bằng `grep -rn "change" templates/show*`), `src/web/connection.rs`

**Interfaces:**
- Consumes: `AppState::address_change`, `tunnel::Runtime::{enable,disable,forget,status,dismiss_change}`, `notify::remove_channel`.
- Produces: các route `POST /settings/sharing/tunnel/enable`, `/settings/sharing/tunnel/disable`, `/settings/sharing/tunnel/forget`, `/settings/sharing/tunnel/dismiss-change`. Dùng cùng middleware `local_only` và CSRF với các route sharing hiện có.

- [ ] **Bước 1:** Viết các test fail sau, trong `web::sharing::tests` và `web::connection::tests`:
  - `tunnel_enable_disables_direct_sharing_first`: chia sẻ IP đang bật, POST tunnel/enable → `sharing_enabled=0`, `tunnel_enabled=1`.
  - `direct_enable_disables_tunnel_first`: chiều ngược lại.
  - `sharing_page_shows_tunnel_consent_text`: trang chứa đúng câu xác nhận ở Global Constraints.
  - `sharing_page_lists_recent_events_in_vietnamese`: 5 sự kiện gần nhất, nhãn tiếng Việt. Không hiện `rev`, topic hay tên enum.
  - `feed_page_shows_tunnel_change_notice`: dùng đúng câu thông báo của tunnel.
  - `tunnel_routes_reject_non_loopback_and_missing_csrf`.
  - `revoking_device_removes_notify_channel`.
- [ ] **Bước 2:** Chạy và xác nhận FAIL.
- [ ] **Bước 3:** Cài đặt. Trang Chia sẻ có hai khối: "Qua tunnel — không cần cấu hình router" và "IP trực tiếp — cần UPnP hoặc mở cổng". Trạng thái tunnel hiện bằng tiếng Việt, tương ứng với `TunnelState`. Khi `Online`, hiện địa chỉ `https://…trycloudflare.com` để copy. Nhãn sự kiện:
  - `TUNNEL_STARTED`: "Đã bật tunnel"
  - `TUNNEL_DISCONNECTED`: "Mất kết nối tunnel"
  - `TUNNEL_RECONNECTING`: "Đang kết nối lại"
  - `TUNNEL_RECOVERED`: "Đã kết nối lại, địa chỉ giữ nguyên"
  - `PUBLIC_URL_CHANGED`: "Địa chỉ đổi"
  - `RSS_URL_CHANGED`: "Link feed đổi"
  - `PUBLISHING_UNAVAILABLE`: "Không chia sẻ được"
  - `NOTIFICATION_DELIVERY_FAILED`: "Chưa gửi được thông báo tới điện thoại"
- [ ] **Bước 4:** Chạy `cargo test web::`: PASS. Mở trang ở 390px và màn rộng (dữ liệu test, launcher giả) để kiểm tra bố cục.
- [ ] **Bước 5:** Commit `feat(tunnel): sharing page tunnel mode and change notices`.

### Task 7: Route `/v1/notify` chỉ trên LAN

**Files:**
- Modify: `src/mobile_api.rs`, `src/db/devices.rs`

**Interfaces:**
- Produces:
  - `pub async fn device_for_credential(pool: &SqlitePool, credential: &str) -> AppResult<Option<String>>`: trả device id của thiết bị chưa bị thu hồi.
  - `GET /v1/notify` (chỉ khi `RouteKind::Lan`) → `{"url": "<NTFY_URL>", "topic": "...", "key": "<base64url 32 byte>"}` của thiết bị đang gọi. Tạo kênh nếu chưa có.

- [ ] **Bước 1:** Viết các test fail sau:
  - `notify_route_is_lan_only`: trên relay trả 404.
  - `notify_returns_stable_channel_per_device`: gọi hai lần thì giống nhau; hai thiết bị nhận topic khác nhau.
  - `notify_requires_valid_device`: thiếu credential hoặc thiết bị đã thu hồi trả 401.
- [ ] **Bước 2:** FAIL → cài đặt → PASS. Lấy device id qua `device_for_credential` trong handler. Không đổi middleware `authenticate`.
- [ ] **Bước 3:** Commit `feat(mobile-api): LAN-only notify channel endpoint`.

### Task 8: App — nhận URL mới và màn hình "Địa chỉ đã đổi"

**Files:**
- Create: `apps/mobile/lib/features/connection/notify_channel.dart`, `apps/mobile/lib/features/listen/address_changed_screen.dart`, `apps/mobile/test/notify_channel_test.dart`
- Modify: `apps/mobile/pubspec.yaml` (thêm `cryptography: ^2.7.0`), `apps/mobile/lib/features/connection/connection_controller.dart`, `apps/mobile/lib/app/app.dart`

**Interfaces:**
- Consumes: `/v1/notify` (Task 7), vector ở `tests/support/notify_vector.json` (Task 2), `rewriteFeedOrigins` đang có.
- Produces:
  - `class NotifyChannel { final Uri url; final String topic; final List<int> key; }`, lưu trong `flutter_secure_storage` key `notify_channel` (JSON).
  - `Future<NotifyPayload?> openMessage(NotifyChannel c, String message)`.
  - `Future<NotifyPayload?> latestPayload(NotifyChannel c, int knownRev, {HttpClient? client})`: gọi `GET {url}/{topic}/json?poll=1&since=12h` (NDJSON, chỉ xét `event == "message"`), trả payload hợp lệ có `rev` lớn nhất và lớn hơn `knownRev`.
  - Prefs: `notify_rev` (int), `home_public_origin`.

- [ ] **Bước 1:** Viết các test fail trong `notify_channel_test.dart`:
  - `opens_rust_vector`: giải mã vector của Task 2 ra đúng payload.
  - `ignores_stale_and_forged_messages`: NDJSON gồm rev 3, rev 5, một tin rác và một tin sai khoá, với `knownRev = 4` → trả rev 5. Với `knownRev = 5` → `null`.
  - `rejects_non_https_origin_and_unknown_version`.
- [ ] **Bước 2:** Chạy `cd apps/mobile && flutter test test/notify_channel_test.dart` và xác nhận FAIL.
- [ ] **Bước 3:** Cài đặt:
  - Kết nối LAN thành công và chưa có `notify_channel` → gọi `/v1/notify`, lưu lại.
  - Mỗi lần app khởi động và mỗi lần trở về foreground (`AppLifecycleState.resumed`) → gọi `latestPayload`. Có payload mới thì:
    1. Lưu `notify_rev` và `home_public_origin`.
    2. Gọi `rewriteFeedOrigins(subscribed_feed_urls, [origin cũ], origin mới)`.
    3. Mở `AddressChangedScreen`, hiện mỗi show công khai đã biết với link feed mới (origin mới + path cũ), nút **Sao chép link feed** (`Clipboard.setData`), và ba bước hướng dẫn:
       - "Mở Apple Podcasts → Thư viện → … → Theo dõi chương trình bằng URL"
       - "Dán link"
       - "Bỏ theo dõi show cũ"
  - Nút **Mở trong Apple Podcasts** chỉ thêm khi Task 0 bước 7 đạt (dùng `url_launcher`, scheme `podcasts://`). Nếu không đạt thì bỏ hẳn nút này.
- [ ] **Bước 4:** Chạy `flutter test` (toàn bộ) và `flutter analyze`: PASS.
- [ ] **Bước 5:** Commit `feat(mobile): receive tunnel address changes via ntfy`.

### Task 9: App — kiểm tra nền và thông báo cục bộ (best effort)

**Files:**
- Modify: `apps/mobile/pubspec.yaml` (thêm `workmanager`, `flutter_local_notifications`), `apps/mobile/ios/Runner/Info.plist` (`BGTaskSchedulerPermittedIdentifiers`, `UIBackgroundModes: fetch`), `apps/mobile/ios/Runner/AppDelegate.swift`, `apps/mobile/lib/main.dart`, cấu hình Android tương ứng

**Interfaces:**
- Consumes: `latestPayload` (Task 8).

- [ ] **Bước 1:** Viết test fail `background_check_notifies_once_per_rev`: hàm thuần `Future<bool> backgroundCheck(NotifyChannel, Prefs, Notifier)` gọi `notify` đúng một lần cho rev mới, và không gọi lần nào nếu không có tin mới.
- [ ] **Bước 2:** FAIL → cài đặt → PASS. Đăng ký tác vụ định kỳ (tần suất do iOS quyết định). Nội dung thông báo cục bộ: "Địa chỉ Tube2Pod đã đổi. Mở app để theo dõi lại feed." Không đưa URL vào nội dung.
- [ ] **Bước 3:** Build iOS (`flutter build ios --no-codesign`) và Android debug: thành công.
- [ ] **Bước 4:** Commit `feat(mobile): background check for address changes`.

### Task 10: Tài liệu

**Files:**
- Modify: `README.md`, `README.en.md`, `README.zh-CN.md`, `docs/guide.md`, `docs/guide.en.md`, `docs/guide.zh-CN.md`, `deploy/portable.md`, `deploy/tube2pod.env.example`, `deploy/portable.env.example`

- [ ] **Bước 1:** Mỗi file thêm mục "Chia sẻ qua tunnel":
  - Cách bật.
  - Các giới hạn ở spec §1 mục 4, ghi đúng như spec: theo dõi lại khi URL đổi, mất lịch sử nghe, Cloudflare không cam kết và có thể giới hạn audio, TLS kết thúc ở Cloudflare.
  - Bước ghép điện thoại qua LAN để nhận thông báo.
  - Ba biến cấu hình mới.
  - Thứ tự ưu tiên origin.
- [ ] **Bước 2:** Chạy `grep -n "NTFY_URL\|CLOUDFLARED_PATH\|TUNNEL_HEALTH_FAIL_MINUTES"` trên các file trên: mỗi file env example có đủ 3 biến.
- [ ] **Bước 3:** Commit `docs: tunnel sharing mode`.

### Task 11: Nghiệm thu thực tế (chủ dự án cho phép và tham gia)

**Files:** ghi kết quả vào cuối file này, mục "Kết quả Task 11". Che hostname, token và topic.

Chạy trên bản build từ nhánh này, `DATA_DIR` riêng, audio tổng hợp từ Task 0. Mỗi dòng ghi: đạt hay không, thời điểm, và bằng chứng (log hoặc ảnh chụp).

- [ ] **T1:** `kill -9` tiến trình `cloudflared` → tự lên lại, URL mới được kiểm tra, app nhận đúng một thông báo.
- [ ] **T2:** Tắt WAN 15 phút → trong lúc mất mạng không công bố URL nào; có mạng lại thì khôi phục.
- [ ] **T3:** 3 lần đổi URL trong 10 phút → app chỉ hiện URL của rev cao nhất.
- [ ] **T4:** Restart app trên cả 4 target. Restart OS trên Linux systemd → chế độ tunnel tự chạy lại.
- [ ] **T5:** Tắt điện thoại 14 giờ trong khi URL đổi → mở app vẫn nhận được URL mới.
- [ ] **T6:** 10 lượt tải song song → không lỗi; ghi RAM đỉnh.
- [ ] **T7:** Qua tunnel, các path `/`, `/settings`, `/v1/shows`, token sai, path traversal → đều 404.
- [ ] **T8:** POST một tin rác lên topic → app bỏ qua.
- [ ] **Apple Podcasts:** iPhone dùng 4G theo dõi URL mới sau một lần đổi URL; phát và tua được tập 12 giờ.
- [ ] **Cache:** `cf-cache-status` trên audio không phải `HIT`.

## Kết quả Task 0

Chưa chạy.

## Kết quả Task 11

Chưa chạy.
