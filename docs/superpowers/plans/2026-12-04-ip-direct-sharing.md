# Chia sẻ trực tiếp bằng IP công khai — kế hoạch thi công

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Người dùng bấm một nút là có link feed `https://<IP công khai>/feed/…`. Tube2Pod tự mở cổng router bằng UPnP, tự xin và gia hạn chứng chỉ IP của Let's Encrypt, tự xử lý khi IP đổi (kể cả trên app mobile). Duck DNS bị xoá hẳn.

**Architecture:** Giữ khung `services/sharing` hiện có: listener `BIND_SHARING`, transition lock, `Recheck`, cache nguyên tử, backoff, sự kiện `CertEvent`. Có ba thay đổi chính:
- Worker DNS được thay bằng worker mạng: UPnP và dò IP công khai, ẩn sau trait `Network` để test được.
- `rustls-acme` được thay bằng `instant-acme`, xin chứng chỉ cho `Identifier::Ip` với profile `shortlived` qua TLS-ALPN-01.
- Khi IP đổi, runtime "đổi địa chỉ" giống như đổi tên miền hiện nay: xoá trạng thái xác minh và khởi động lại worker với định danh mới. Runtime cũng ghi lại origin cũ để trang web và app mobile thông báo.

**Tech Stack:** Rust (axum 0.8, rustls 0.23 ring, `instant-acme` 0.8, `igd-next` 0.17 `aio_tokio`, `rcgen` 0.13.2, `x509-parser`), Askama, SQLite settings; Flutter (`apps/mobile`).

**Spec:** `docs/superpowers/specs/2026-12-04-ip-direct-sharing-design.md`

## Global Constraints

- Chỉ hỗ trợ IPv4. Định danh ACME là `Identifier::Ip(IpAddr::V4(..))`, profile `"shortlived"`.
- Chỉ dùng challenge TLS-ALPN-01 trên listener `BIND_SHARING` (mặc định `0.0.0.0:8443`). Không mở cổng 80.
- UPnP: TCP, cổng ngoài `443` → `<IP LAN>:<cổng BIND_SHARING>`, mô tả `"Tube2Pod"`, lease `3600` giây, làm mới mỗi chu kỳ. **Không bao giờ dùng lease 0.** Không bao giờ map 8400–8403.
- Chu kỳ kiểm tra mạng: `300` giây. Gia hạn ở 2/3 thời hạn chứng chỉ (giữ `certificate_times`). Backoff giữ `retry_delay` (tối đa 6 giờ). Cooldown thử tay giữ `manual_cooldown`.
- Danh sách origin cũ: tối đa `10` mục, mới nhất đứng đầu.
- Dịch vụ echo IP chỉ được gọi khi bấm Bật hoặc Kiểm tra lại, hoặc khi UPnP không cho IP WAN. Cấu hình bằng `PUBLIC_IP_URL`, mặc định `https://api.ipify.org`.
- CGNAT và lệch IP chỉ là cảnh báo, không chặn việc xin chứng chỉ.
- Ưu tiên `PUBLIC_BASE_URL` > chia sẻ tích hợp > relay, không đổi.
- Public router giữ nguyên danh sách route. Trang quản trị và API mobile không lộ qua listener chia sẻ.
- App không động vào router khi chưa có lần bấm **Bật chia sẻ** (kể cả người dùng nâng cấp từ Duck DNS).
- Câu chữ giao diện bằng tiếng Việt. Câu đồng ý cố định: "Tube2Pod sẽ mở cổng 443 trên router và công khai feed, file MP3 và ảnh bìa qua IP nhà bạn".
- Giữ `rust-version = "1.85"`. Chỉ thêm hai dependency: `instant-acme` và `igd-next`. Xoá `rustls-acme`.
- Mỗi task kết thúc với `cargo test --locked --all-targets` xanh (Pebble vẫn `#[ignore]`).

## Review Focus

1. **IP "nhảy" giữa hai giá trị** (WAN và echo lệch nhau, hoặc nhà mạng đổi liên tục). Kỳ vọng: không đặt chứng chỉ liên tục. Chỉ đổi địa chỉ khi hai lần đọc liên tiếp cùng ra IP mới. Chứng chỉ được cache theo IP nên khi IP quay về giá trị cũ thì dùng lại. Test được gắn vào Task 4 và Task 5.
2. **Máy đổi IP LAN (DHCP).** Kỳ vọng: chu kỳ kế tiếp map lại về IP LAN mới. Test được gắn vào Task 2 (`lan` được tính lại ở mỗi lần `discover`).
3. **Request mang `Host` là IP cũ, hoặc `IP:8443`, sau khi IP đổi.** Kỳ vọng: trả 404, không phục vụ. Test được gắn vào Task 5.
4. **Trình phát gửi SNI là chuỗi IP** (sai RFC nhưng có gặp). Kỳ vọng: vẫn nhận chứng chỉ đã cấp. Test được gắn vào Task 4.
5. **Nâng cấp chạy migration hai lần** (khởi động lại giữa chừng). Kỳ vọng: không nhân đôi thông báo hay origin cũ, và không bật lại chia sẻ. Test được gắn vào Task 6.

---

### Task 0: Kiểm chứng Apple Podcasts với feed dạng IP (chủ dự án làm tay, chặn mọi task sau)

**Files:** Ghi kết quả vào cuối file này, mục "Kết quả Task 0".

- [ ] **Bước 1: Lấy chứng chỉ IP.** Trên máy ở mạng nhà có IPv4 công khai, chuyển tiếp tạm TCP 80 và 443 về máy đó. Cài Certbot ≥ 5.4 rồi chạy:
  `sudo certbot certonly --staging --preferred-profile shortlived --standalone --ip-address <IP>`
  Khi chạy được, chạy lại không có `--staging`.
- [ ] **Bước 2: Phục vụ một feed thật.**
  - Chạy Tube2Pod bản hiện tại với `PUBLIC_BASE_URL=https://<IP>`.
  - Chạy Caddy với `https://<IP> { tls /etc/letsencrypt/live/<IP>/fullchain.pem /etc/letsencrypt/live/<IP>/privkey.pem; reverse_proxy 127.0.0.1:8401 }`.
  - Bật feed của một show có ít nhất một tập MP3.
- [ ] **Bước 3: Kiểm tra.** Trên iPhone, tắt Wi-Fi, dùng 4G. Trong Apple Podcasts → Thư viện → "Theo dõi chương trình bằng URL", dán link feed. **Đạt** khi show hiện ra, phát được và tua được một tập.
- [ ] **Bước 3b: Thử TLS-ALPN-01 cho IP.** Certbot chỉ dùng HTTP-01, nhưng Tube2Pod sẽ dùng TLS-ALPN-01.
  - Gỡ chuyển tiếp cổng 80, để Caddy (≥ 2.10) tự xin chứng chỉ:
    `https://<IP> { tls { issuer acme { dir https://acme-staging-v02.api.letsencrypt.org/directory profile shortlived disable_http_challenge } } reverse_proxy 127.0.0.1:8401 }`
  - Đạt khi Caddy log báo đã cấp chứng chỉ.
  - Nếu Let's Encrypt từ chối TLS-ALPN-01 cho IP: **dừng kế hoạch** và báo lại.
  - Nếu Caddy không hỗ trợ cấu hình này (lỗi cú pháp, hoặc tự dùng CA nội bộ): ghi lại "chưa kiểm chứng được" và để bước Staging của Task 10 quyết định.
- [ ] **Bước 4: Ghi kết quả và quyết định.**
  - Ghi ngày giờ, phiên bản iOS và kết quả (che IP và token feed nếu chụp ảnh).
  - **Không đạt → dừng toàn bộ kế hoạch** và báo lại để chọn hướng khác.
  - Gỡ quy tắc chuyển tiếp cổng 80.

---

### Task 1: Dò IP công khai và phân loại NAT

**Files:**
- Create: `src/services/sharing/public_ip.rs`
- Modify: `src/services/sharing/mod.rs` (thêm `pub mod public_ip;`), `src/config.rs` (thêm `public_ip_url`), `deploy/tube2pod.env.example`, `deploy/portable.env.example` (dòng chú thích `# PUBLIC_IP_URL=https://api.ipify.org`)

**Interfaces:**
- Produces:
  - `pub enum NatState { Unknown, Public, Cgnat, PrivateWan, Mismatch { wan: Ipv4Addr, seen: Ipv4Addr } }` (`Clone, Debug, Default = Unknown, PartialEq`)
  - `pub fn is_public(ip: Ipv4Addr) -> bool`
  - `pub fn choose(wan: Option<Ipv4Addr>, echo: Option<Ipv4Addr>) -> (Option<Ipv4Addr>, NatState)`
  - `pub async fn echo(client: &reqwest::Client, url: &Url) -> Option<Ipv4Addr>`
  - `Config::public_ip_url: Url`

- [ ] **Bước 1: Viết test hỏng** trong `public_ip.rs`:

```rust
#[test]
fn classifies_public_and_special_ranges() {
    for ip in ["1.1.1.1", "9.9.9.9"] { assert!(is_public(ip.parse().unwrap())); }
    for ip in ["10.0.0.1", "172.16.0.1", "192.168.1.1", "100.64.0.1", "100.127.255.254",
               "127.0.0.1", "169.254.1.1", "0.0.0.0", "255.255.255.255", "224.0.0.1",
               "240.0.0.1", "198.18.0.1", "192.0.2.1", "198.51.100.1", "203.0.113.1"] {
        assert!(!is_public(ip.parse().unwrap()), "{ip}");
    }
}

#[test]
fn chooses_wan_first_and_reports_nat() {
    let p = |s: &str| s.parse::<Ipv4Addr>().unwrap();
    assert_eq!(choose(Some(p("1.1.1.1")), None), (Some(p("1.1.1.1")), NatState::Public));
    assert_eq!(choose(Some(p("1.1.1.1")), Some(p("1.1.1.1"))), (Some(p("1.1.1.1")), NatState::Public));
    assert_eq!(choose(Some(p("1.1.1.1")), Some(p("9.9.9.9"))),
               (Some(p("1.1.1.1")), NatState::Mismatch { wan: p("1.1.1.1"), seen: p("9.9.9.9") }));
    assert_eq!(choose(Some(p("100.64.3.4")), Some(p("9.9.9.9"))), (Some(p("9.9.9.9")), NatState::Cgnat));
    assert_eq!(choose(Some(p("192.168.0.2")), Some(p("9.9.9.9"))), (Some(p("9.9.9.9")), NatState::PrivateWan));
    assert_eq!(choose(None, Some(p("9.9.9.9"))), (Some(p("9.9.9.9")), NatState::Unknown));
    assert_eq!(choose(None, Some(p("10.1.1.1"))), (None, NatState::Unknown));
    assert_eq!(choose(None, None), (None, NatState::Unknown));
}

#[tokio::test]
async fn echo_reads_a_trimmed_ipv4_body_only() {
    // axum on 127.0.0.1:0: "/ok" -> " 9.9.9.9\n", "/bad" -> "hello", "/v6" -> "2001:db8::1",
    // "/big" -> 100 bytes of "9". Expect Some(9.9.9.9), None, None, None.
}
```

  Thêm vào test có sẵn trong `config.rs`: thiếu `PUBLIC_IP_URL` thì mặc định là `https://api.ipify.org/`; `PUBLIC_IP_URL=ftp://x` thì `from_lookup` trả lỗi.

- [ ] **Bước 2: Chạy** `cargo test --locked --bin tube2pod -- sharing::public_ip config::`. Kỳ vọng: FAIL (chưa có module, chưa có field).
- [ ] **Bước 3: Cài đặt.**
  - `is_public` loại các dải sau: private, loopback, link-local, unspecified, broadcast, multicast, documentation, `100.64.0.0/10`, `198.18.0.0/15`, `240.0.0.0/4`.
  - `choose` theo đúng bảng test.
  - `echo`: GET với timeout 5 giây, không theo redirect, đọc tối đa 64 byte, `trim()` rồi parse `Ipv4Addr`. Mọi lỗi đều trả `None`, không log URL hay body.
  - `Config` thêm `public_ip_url` theo cách `duckdns_update_url` đang làm, chỉ nhận `http` hoặc `https`.
- [ ] **Bước 4: Chạy lại lệnh bước 2.** Kỳ vọng: PASS.
- [ ] **Bước 5: Commit** `feat(sharing): detect public IPv4 and NAT state`.

---

### Task 2: Mở cổng router bằng UPnP sau trait `Network`

**Files:**
- Create: `src/services/sharing/network.rs`
- Modify: `Cargo.toml` (`igd-next = { version = "0.17", default-features = false, features = ["aio_tokio"] }`; bản 0.18 cần Rust 1.88 nên không dùng), `Cargo.lock`, `src/services/sharing/mod.rs`

**Interfaces:**
- Consumes: `public_ip::{choose, echo, is_public, NatState}`, `crate::device::lan::address()`
- Produces:
  - `pub enum Mapping { Unknown, Mapped, Direct, NoGateway, PermanentOnly, Conflict, Failed(String) }` (`Clone, Debug, Default = Unknown, PartialEq`)
  - `pub struct Discovery { pub ip: Option<Ipv4Addr>, pub lan: Option<Ipv4Addr>, pub mapping: Mapping, pub nat: NatState }` (`Clone, Debug, Default, PartialEq`)
  - `#[async_trait] pub trait Network: Send + Sync { async fn discover(&self, check_echo: bool) -> Discovery; async fn release(&self); }`
  - `pub struct Igd` với `pub fn new(echo_url: Url, local_port: u16) -> Self`, impl `Network`
  - `pub const LEASE_SECS: u32 = 3600;`
  - `fn direct_ip(addrs: impl IntoIterator<Item = Ipv4Addr>) -> Option<Ipv4Addr>` (riêng của module)
  - `fn classify_add_error(error: &igd_next::AddPortError) -> Mapping` (riêng của module)
  - `#[cfg(test)] pub struct FakeNetwork` (dùng chung cho Task 5–7): `pub fn new(script: Vec<Discovery>) -> Arc<Self>`. Mỗi lần `discover` trả phần tử kế tiếp; khi hết thì lặp lại phần tử cuối. Có `pub fn echo_flags(&self) -> Vec<bool>`, `pub fn releases(&self) -> usize`, và `pub fn gate(&self) -> Arc<tokio::sync::Notify>` để chặn `discover` cho đến khi được notify (thay cho máy chủ Duck DNS giả trong các test huỷ/transition).

- [ ] **Bước 1: Viết test hỏng.**
  - `direct_ip_picks_first_public_interface_address`: `[192.168.1.5, 1.1.1.1]` → `Some(1.1.1.1)`; `[10.0.0.2, 100.64.0.1]` → `None`.
  - `add_errors_map_to_user_states`: `PortInUse` → `Conflict`; `OnlyPermanentLeasesSupported` → `PermanentOnly`; `ActionNotAuthorized` → `Failed(_)`, và chuỗi lỗi không chứa URL gateway.
  - `fake_network_replays_script_and_counts`: script 2 phần tử, gọi `discover(true)`, `discover(false)`, `discover(false)` → phần tử 1, 2, 2; `echo_flags() == [true, false, false]`; sau `release()` thì `releases() == 1`.
- [ ] **Bước 2: Chạy** `cargo test --locked --bin tube2pod sharing::network`. Kỳ vọng: FAIL.
- [ ] **Bước 3: Cài đặt `Igd::discover(check_echo)`.** Mỗi lần gọi tính lại mọi thứ, không cache IP LAN, theo thứ tự:
  1. Nếu `direct_ip(địa chỉ IPv4 từ if-addrs)` là `Some(ip)` thì `mapping = Direct`, `wan = Some(ip)`, bỏ qua UPnP.
  2. Ngược lại: `igd_next::aio::tokio::search_gateway` với timeout 3 giây. Lỗi → `NoGateway`, `wan = None`.
  3. Có gateway thì lấy `get_external_ip()` làm `wan`.
  4. `lan`: mở socket UDP tạm, `connect` tới địa chỉ gateway, đọc `local_addr()`.
  5. `add_port(TCP, 443, SocketAddr(lan, local_port), LEASE_SECS, "Tube2Pod")`. Thành công → `Mapped` và ghi nhớ gateway trong `Mutex<Option<Gateway>>` để `release` dùng. Lỗi → `classify_add_error`.
  6. Gọi `echo` khi `check_echo || wan.is_none()` rồi `choose(wan, echo)`.

  `release()`: chỉ gỡ mapping mà chính tiến trình đã tạo (`remove_port(TCP, 443)`), bỏ qua lỗi, xoá gateway đã nhớ.

  Trước khi viết, đối chiếu tên API thực trên docs.rs `igd-next` 0.17 (`aio::tokio::search_gateway`, `Gateway::{get_external_ip, add_port, remove_port}`, các biến thể của `AddPortError`).
- [ ] **Bước 4: Chạy lại lệnh bước 2.** Lần đầu chạy **không** có `--locked` để cập nhật `Cargo.lock`, rồi chạy lại có `--locked`. Kỳ vọng: PASS.
- [ ] **Bước 5: Commit** kèm `Cargo.lock`: `feat(sharing): map router port with UPnP behind a Network trait`.

---

### Task 3: Đặt chứng chỉ IP bằng `instant-acme`

**Files:**
- Create: `src/services/sharing/acme.rs`
- Modify: `Cargo.toml` (`instant-acme = { version = "0.8", default-features = false, features = ["ring", "hyper-rustls"] }`), `Cargo.lock`, `src/services/sharing/mod.rs`

**Interfaces:**
- Consumes: `tls::CertFailure` (giữ enum `Unreachable | RateLimited | Other(String)`)
- Produces:
  - `pub(super) fn reverse_name(ip: Ipv4Addr) -> String`
  - `pub(super) fn challenge_key(ip: Ipv4Addr, digest: &[u8]) -> anyhow::Result<Arc<CertifiedKey>>`
  - `pub(super) fn classify(error: &instant_acme::Error) -> CertFailure`
  - `pub(super) struct ChallengeSlot` (`Default`), với `fn set(&self, sni: String, key: Arc<CertifiedKey>)`, `fn clear(&self)`, `fn get(&self, sni: &str) -> Option<Arc<CertifiedKey>>`
  - `pub(super) async fn order(account: &instant_acme::Account, ip: Ipv4Addr, slot: &ChallengeSlot) -> Result<String, CertFailure>`. Trả PEM gồm khoá riêng, theo sau là chuỗi chứng chỉ (cùng định dạng cache hiện tại).
  - `pub(super) async fn account(directory: &Url, saved: Option<&[u8]>, #[cfg(test)] root: Option<&Path>) -> anyhow::Result<(instant_acme::Account, Option<Vec<u8>>)>`. Phần tử thứ hai là `Some(credentials JSON)` khi vừa tạo tài khoản mới, để tầng trên ghi vào cache. Nếu `saved` không parse được thì tạo tài khoản mới.

- [ ] **Bước 1: Viết test hỏng.**
  - `reverse_name_follows_rfc8738`: `1.2.3.4` → `"4.3.2.1.in-addr.arpa"`.
  - `challenge_key_carries_ip_san_and_critical_acme_identifier`: parse chứng chỉ trong `CertifiedKey` bằng `x509-parser`. Kiểm tra SAN là iPAddress `1.2.3.4`, có extension OID `1.3.6.1.5.5.7.1.31` critical với giá trị là OCTET STRING của digest 32 byte, và không có dNSName.
  - `classify_maps_problem_types`: dựng `instant_acme::Error::Api(Problem { r#type: Some("urn:ietf:params:acme:error:rateLimited".into()), .. })` → `RateLimited`. Tương tự `connection`, `tls`, `unauthorized` → `Unreachable`; `serverInternal` → `Other(_)` với câu "Không cấp được chứng chỉ HTTPS.". `Other` không bao giờ chứa `detail` của CA.
  - `challenge_slot_matches_exact_sni_only`.
- [ ] **Bước 2: Chạy** `cargo test --locked --bin tube2pod sharing::acme`. Kỳ vọng: FAIL.
- [ ] **Bước 3: Cài đặt.**
  - Đã đối chiếu trên docs.rs `instant-acme` 0.8.6:
    - `Identifier::Ip(IpAddr)` và `NewOrder::profile`
    - `Account::builder()`, `Account::builder_with_root(..)` (cho Pebble), `AccountBuilder::create(..)` / `from_credentials(..)`
    - `Order::authorizations()`, `poll_ready(&RetryPolicy)`, `finalize_csr(..)`, `poll_certificate(&RetryPolicy)`

    Không bật feature `rcgen` của instant-acme (nó cần rcgen 0.14, dự án đang ghim 0.13.2); tự tạo CSR. Tên chính xác của challenge và key authorization (`ChallengeType::TlsAlpn01`, `key_authorization().digest()`, `set_ready`) kiểm tra lại trên trang `ChallengeHandle`.
  - `challenge_key` dùng `rcgen` 0.13: `SanType::IpAddress`, `CustomExtension::new_acme_identifier`, khoá ECDSA P-256, `rustls::crypto::ring::sign::any_supported_type`.
  - `order` làm lần lượt:
    1. Với mỗi authorization đang pending, đặt challenge vào `slot` với SNI `reverse_name(ip)`, rồi gọi `set_ready`.
    2. Chờ order ready, `clear` slot.
    3. Tạo CSR bằng `rcgen`, chỉ có SAN IP. Finalize và lấy chuỗi chứng chỉ.

    Mọi lỗi đều đi qua `classify`. Order chuyển sang invalid thì trả `Unreachable`.
- [ ] **Bước 4: Chạy lại lệnh bước 2.** Lần đầu chạy không có `--locked` để cập nhật `Cargo.lock`, rồi chạy lại có `--locked`. Kỳ vọng: PASS.
- [ ] **Bước 5: Commit** kèm `Cargo.lock`: `feat(sharing): order IP certificates with instant-acme`.

---

### Task 4: Viết lại listener HTTPS theo IP, bỏ `rustls-acme`

**Files:**
- Modify: `src/services/sharing/tls.rs` (toàn bộ phần dùng `rustls_acme`), `Cargo.toml`/`Cargo.lock` (xoá `rustls-acme`), `tests/support/pebble.md` (định danh `127.0.0.1`, Pebble có profile `shortlived`)

**Interfaces:**
- Consumes: Task 3 (`acme::*`).
- Produces (giữ tên cũ, đổi kiểu tham số):
  - `pub(super) async fn serve_https_listener(ip: Ipv4Addr, cache_dir: PathBuf, directory: Url, listener: Listener, app: axum::Router, events: mpsc::Sender<CertEvent>) -> anyhow::Result<()>`
  - `pub async fn serve_https(ip: Ipv4Addr, …)`: các tham số còn lại giữ nguyên.
  - `Listener`, `Recheck`, `CertEvent`, `CertFailure`, `manual_cooldown`, `retry_delay`, `certificate_times`: giữ nguyên ngữ nghĩa.
  - `fn pick(sni: Option<&str>, acme_alpn: bool, ip: Ipv4Addr) -> Pick` với `enum Pick { Deployed, Challenge, Reject }` (riêng của module).

- [ ] **Bước 1: Viết test hỏng.**
  - `pick_serves_ip_certificate_without_sni`, với ip = `1.2.3.4`:
    - `(None, false)` → `Deployed`
    - `(Some("1.2.3.4"), false)` → `Deployed`
    - `(Some("4.3.2.1.in-addr.arpa"), true)` → `Challenge`
    - `(Some("4.3.2.1.in-addr.arpa"), false)` → `Reject`
    - `(Some("example.com"), false)` → `Reject`
    - `(None, true)` → `Reject`
  - Chuyển các test hiện có sang định danh IP `127.0.0.1`, giữ nguyên khẳng định: `rejects_public_acme_cache_before_listening`, `cache_replaces_entries_without_overwriting_the_old_files`, `failed_orders_keep_retrying_at_the_six_hour_cap`, `recheck_before_cache_restore_wakes_renewal`, `recheck_remaining_reports_wait_without_waking`, `seed_cached_cert` (sinh chứng chỉ tự ký có SAN IP).
  - `acme_issues_certificate_with_pebble` (`#[ignore]`): đổi `PEBBLE_DOMAIN` thành `PEBBLE_IP`, khẳng định chứng chỉ có SAN IP.
  - `expired_cached_certificate_orders_at_once`: cache có chứng chỉ đã hết hạn, `failures = 0`. Khởi động thì gửi `Restored`, rồi đặt hàng ngay (với CA `file://` thì nhận `Failed`), không chờ `renew_at`.
  - `cached_certificate_for_ip_is_reused_after_returning_to_it`: cache có chứng chỉ còn hạn cho `127.0.0.1`. Khởi động với IP đó thì gửi `Restored` và không đặt hàng. Đây là trường hợp IP đổi A → B → A: không xin lại chứng chỉ, nên không chạm giới hạn 5 chứng chỉ mỗi tuần.
- [ ] **Bước 2: Chạy** `cargo test --locked --bin tube2pod sharing::tls`. Kỳ vọng: FAIL (biên dịch lỗi do chữ ký mới).
- [ ] **Bước 3: Cài đặt.**
  - Resolver `IpResolver { ip, challenge: ChallengeSlot, deployed: RwLock<Option<Arc<CertifiedKey>>>, challenge_seen: AtomicBool }`. Resolver gọi `pick`, và đặt `challenge_seen` khi trả chứng chỉ challenge.
  - Vòng poller tự viết, thay cho stream `AcmeState`, với cùng thứ tự sự kiện như bản cũ:
    1. Nếu cache có chứng chỉ thì nạp vào `deployed` và gửi `Restored`. Tính `due` như code cũ: dùng `start_after` khi `check_now`, khi có `failures`, hoặc khi `start_after` còn ở tương lai.
    2. Chờ `due`, hoặc chờ `recheck` đánh thức. Không có chứng chỉ trong cache thì chờ `order_after`.
    3. Nạp hoặc tạo tài khoản qua `AtomicCache` (`entry("account", &[], directory)`; credentials mới được ghi lại), rồi gọi `acme::order`.
    4. Ghi PEM vào `entry("cert", &[ip.to_string()], directory)`, nạp vào `deployed`, gửi `Issued { fresh_validation = challenge_seen.swap(false) }`.
    5. Lỗi → `Failed`, rồi chạy backoff với `recheck.backoff` như bản cũ.
  - `AtomicCache` bỏ các impl `AccountCache`/`CertCache`, nhưng giữ `entry`, `read`, `write`, quyền thư mục 0700 và cơ chế `write_pause` dùng trong test.
  - Bỏ `order_failure` (đã được thay bằng `acme::classify`).
- [ ] **Bước 4: Chạy lại lệnh bước 2** (lần đầu không có `--locked` để `Cargo.lock` bỏ `rustls-acme`). Kỳ vọng: PASS. Sau đó chạy `cargo tree -i rustls-acme`. Kỳ vọng: "did not match any packages".
- [ ] **Bước 5: Commit** `refactor(sharing): serve IP certificates without rustls-acme`.

---

### Task 5: Runtime theo IP, đổi địa chỉ và gỡ mapping

**Files:**
- Modify: `src/services/sharing/runtime.rs`, `src/state.rs` (test `public_base_url_wins_over_sharing_and_relay` dùng IP), `src/main.rs` (không đổi lời gọi; chỉ kiểm tra lại)
- Delete: `src/services/sharing/duckdns.rs`. Ở `store.rs`, chỉ giữ `forget` cùng test của nó.

**Interfaces:**
- Consumes: Task 1, Task 2 (`Network`, `Discovery`, `Mapping`, `FakeNetwork`), Task 4.
- Produces:
  - Khoá settings: `sharing_public_ip`, `sharing_previous_origins` (JSON array string), `sharing_address_change` (JSON `{"from": String, "to": Option<String>, "at": i64}`). Xoá hằng `SUBDOMAIN` khỏi runtime (Task 6 vẫn đọc khoá `sharing_subdomain` để migrate).
  - `Status { enabled, address: Option<Ipv4Addr>, network: NetworkState, change: Option<AddressChange>, cert, port_in_use, expires_at, renew_at }`
  - `#[derive(Clone, Default)] pub struct NetworkState { pub checked_at: i64, pub lan: Option<Ipv4Addr>, pub mapping: Mapping, pub nat: NatState }`
  - `#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)] pub struct AddressChange { pub from: String, pub to: Option<String>, pub at: i64 }`
  - `pub async fn enable(self: &Arc<Self>, state: AppState) -> AppResult<()>` (bỏ subdomain và token)
  - `pub async fn dismiss_change(&self, pool: &SqlitePool) -> AppResult<()>`
  - `pub fn previous_origins(&self) -> Vec<String>`
  - `pub fn public_origin(&self) -> Option<Url>` → `https://<ip>` khi đang bật và đã biết IP
  - `const CHECK_INTERVAL: Duration = Duration::from_secs(300); const MAX_PREVIOUS: usize = 10;`
  - `#[cfg(test)] pub(crate) fn set_network(&self, network: Arc<dyn Network>)`. Bản thật tạo `Igd::new(cfg.public_ip_url, cfg.bind_sharing.port())` một lần, lưu trong `OnceLock`.

- [ ] **Bước 1: Viết test hỏng** trong `runtime.rs` (dùng `FakeNetwork`, IP thử `1.1.1.1`, `9.9.9.9`):
  - `enable_without_public_ip_keeps_listener_closed_and_reports_network`: script `Discovery { ip: None, mapping: NoGateway, .. }` → `status().network.mapping == NoGateway`, `public_origin().is_none()`, cổng `bind_sharing` chưa bị bind.
  - `enable_uses_discovered_ip_and_asks_echo_once`: ip `1.1.1.1` → `public_origin() == "https://1.1.1.1/"`, `echo_flags()[0] == true`. Sau một chu kỳ (`tokio::time::advance(CHECK_INTERVAL)`), flag kế tiếp là `false`.
  - `ip_change_records_notice_and_previous_origin_and_resets_certificate_state`: seed `sharing_verified_at`, `sharing_cert_failures=3`, `sharing_retry_at` ở tương lai. Đổi `1.1.1.1` → `9.9.9.9` qua một chu kỳ. Kỳ vọng:
    - `change == Some(AddressChange { from: "https://1.1.1.1", to: Some("https://9.9.9.9"), .. })`
    - `previous_origins() == ["https://1.1.1.1"]`
    - Các khoá verified/expiry/issued/failures/retry_at đã bị xoá
    - `public_origin` là IP mới
  - `previous_origins_keep_ten_newest_first`: 12 lần đổi → 10 mục, mục đầu là IP vừa bị thay.
  - `flapping_ip_never_readdresses` (Review Focus 1): script luân phiên `1.1.1.1`/`9.9.9.9`/`1.1.1.1`/… Qua 4 chu kỳ, địa chỉ vẫn là `1.1.1.1` và `change` vẫn `None`. Chỉ đổi khi **hai lần đọc liên tiếp** cùng ra IP mới. Riêng lần đầu chưa có địa chỉ thì nhận ngay.
  - `ip_change_needs_two_consecutive_readings`: script `1.1.1.1`, `9.9.9.9`, `9.9.9.9` → đổi địa chỉ sau chu kỳ thứ ba, không đổi sau chu kỳ thứ hai.
  - `sharing_router_accepts_only_current_ip_host` (Review Focus 3): router của `1.1.1.1` → `Host: 1.1.1.1` 200, `1.1.1.1:443` 200, `1.1.1.1:8443` 404, `9.9.9.9` 404, `/settings` 404.
  - `disable_forget_and_shutdown_release_the_mapping`: mỗi thao tác làm `releases()` tăng 1.
  - `dismiss_change_clears_the_notice`: settings và `status().change` đều rỗng; khởi động lại vẫn rỗng.
  - Chuyển mọi test hiện có sang mô hình IP và giữ ý định của từng test: các test `cancelled_*`, `recheck_*`, `reenable_*`, `restart_*`, `port_in_use_*`, `explicit_origin_keeps_listener_closed`. "Đổi tên miền" được thay bằng "đổi IP", máy chủ Duck DNS giả bị chặn được thay bằng `FakeNetwork::gate`. Đổi tên `recheck_orders_certificate_only_after_dns_refresh_finishes` → `…_after_network_refresh_finishes`. Xoá `duckdns_token_is_absent_from_tracing_logs` và các test token trong `store.rs`.
- [ ] **Bước 2: Chạy** `cargo test --locked --bin tube2pod -- sharing::runtime state::`. Kỳ vọng: FAIL.
- [ ] **Bước 3: Cài đặt.**
  - Worker mạng thay worker DNS và giữ cơ chế `DnsRefresh` (đổi tên thành `NetworkRefresh`). Lần chạy đầu sau `Enable` hoặc sau `Resume { check_now: true }` gọi `discover(true)`; các chu kỳ sau gọi `discover(false)`.
  - Làm một commit riêng trước: chỉ đổi tên và đổi kiểu cơ học trong test cũ (subdomain → IP, Duck DNS giả → `FakeNetwork`), sau đó mới đổi hành vi. Nhờ vậy, khẳng định nào bị nới lỏng sẽ lộ ra trong diff.
  - Mỗi chu kỳ: cập nhật `status.network` (với `checked_at = now_ts()`). Nếu `ip` khác `status.address` và bằng IP đọc được ở chu kỳ trước (worker giữ `pending: Option<Ipv4Addr>`), hoặc `status.address` còn `None`, thì `tokio::spawn(runtime.readdress(state, ip))` và không chờ kết quả. `choose` chỉ trả IP công khai, nên IP riêng hay CGNAT không bao giờ gây đổi địa chỉ.
  - Không xoá cache chứng chỉ khi đổi địa chỉ. Cache được khoá theo IP, nên khi quay về IP cũ mà chứng chỉ còn hạn thì dùng lại.
  - `readdress` chạy trong `transition`:
    1. Bỏ qua nếu chia sẻ đã tắt, hoặc địa chỉ đã bằng `ip`.
    2. Trong một transaction: ghi `sharing_public_ip`; nếu có địa chỉ cũ thì đẩy origin cũ vào đầu danh sách (cắt còn 10) và ghi `AddressChange` mới. Nếu `change` đang có `to == None` (do migration) thì chỉ điền `to`.
    3. Xoá các khoá verified/expiry/issued/failures/retry_at.
    4. `accept_certificates = false`, rồi `stop_workers`.
    5. `start` lại với IP mới, giữ `status.network`. Chu kỳ đầu của worker mới chờ `CHECK_INTERVAL` để không đổi địa chỉ hai lần trong một chu kỳ.

    *Lệch so với spec §6.2 ("tiếp tục phục vụ chứng chỉ cũ"):* chứng chỉ của IP cũ không hợp lệ với người nghe gọi vào IP mới, nên khởi động lại không làm mất gì của người dùng. Vì vậy không giữ chứng chỉ cũ.
  - `start_https` chỉ chạy khi đã biết `address`. `recheck_locked` làm mới mạng trước, rồi mở listener nếu nó chưa chạy, giống luồng DNS cũ.
  - `disable_locked`, `forget` và `shutdown` gọi `network.release().await` sau `stop_workers`. `forget` xoá thêm `sharing_public_ip`, `sharing_previous_origins` và `sharing_address_change`.
  - `read_metadata` đọc `sharing_public_ip`, `sharing_address_change` và `sharing_previous_origins` (JSON hỏng thì coi như rỗng).
- [ ] **Bước 4: Chạy lại lệnh bước 2.** Kỳ vọng: PASS. Sau đó chạy `cargo test --locked --all-targets`. Kỳ vọng: PASS, trừ các chỗ dùng `enable(state, subdomain, token)` ở `web/sharing.rs`. Nếu phải sửa tạm các chỗ đó để biên dịch được, chỉ đổi lời gọi; UI làm ở Task 7.
- [ ] **Bước 5: Commit** `feat(sharing): run sharing on the public IP and follow address changes`.

---

### Task 6: Nâng cấp từ bản dùng Duck DNS

**Files:**
- Modify: `src/services/sharing/runtime.rs` (`pub async fn migrate_legacy(pool: &SqlitePool, data_dir: &Path) -> AppResult<()>`), `src/main.rs` (gọi trước `start_if_enabled`)

**Interfaces:**
- Consumes: Task 5 (`AddressChange`, các khoá settings).
- Produces: `Runtime::migrate_legacy(pool, data_dir)` (hàm liên kết, không cần `self`).

- [ ] **Bước 1: Viết test hỏng.**
  - `legacy_duckdns_settings_migrate_once` (Review Focus 5). Seed:
    - settings `sharing_enabled=1`, `sharing_subdomain=mypod`, `sharing_verified_at`, `sharing_cert_failures`
    - file `sharing/duckdns-token`, thư mục `sharing/acme/x`

    Gọi `migrate_legacy` **hai lần**. Kỳ vọng:
    - `sharing_enabled == "0"`
    - Các khoá `sharing_subdomain`, verified và failures đã bị xoá
    - `sharing_previous_origins == ["https://mypod.duckdns.org"]` (một mục)
    - `sharing_address_change` có `from == "https://mypod.duckdns.org"`, `to == None`
    - File token và thư mục `sharing/acme` đã bị xoá
    - Lần gọi thứ hai không đổi gì
  - `migration_without_legacy_settings_is_a_no_op`.
  - `first_ip_after_migration_fills_the_pending_change`: sau migrate, `enable` với `FakeNetwork` cho IP `1.1.1.1` → `change.to == Some("https://1.1.1.1")`, `previous_origins` vẫn chỉ có một mục.
- [ ] **Bước 2: Chạy** `cargo test --locked --bin tube2pod -- sharing::runtime::tests::legacy sharing::runtime::tests::migration sharing::runtime::tests::first_ip`. Kỳ vọng: FAIL.
- [ ] **Bước 3: Cài đặt `migrate_legacy`.**
  - Ghi settings trong một transaction và chỉ làm khi còn `sharing_subdomain`.
  - Sau khi commit thì xoá file và thư mục. Lỗi `NotFound` coi như đã xoá.
  - `main.rs` gọi hàm này trước `start_if_enabled`. Lỗi thì log `warn` và tiếp tục chạy.
- [ ] **Bước 4: Chạy lại lệnh bước 2.** Kỳ vọng: PASS.
- [ ] **Bước 5: Commit** `feat(sharing): migrate Duck DNS installs to IP sharing`.

---

### Task 7: Giao diện quản trị và gỡ cài đặt

**Files:**
- Modify: `src/web/sharing.rs`, `templates/sharing.html`, `src/web/shows.rs` (tab feed), `templates/show_detail.html`, `src/web/uninstall.rs`, `templates/uninstall.html`

**Interfaces:**
- Consumes: Task 5 (`Status`, `NetworkState`, `Mapping`, `NatState`, `AddressChange`, `enable(state)`, `dismiss_change`).
- Produces: route `POST /settings/sharing/dismiss-change` (form `_csrf`, `back`; `back` chỉ nhận `/settings/sharing` hoặc đường dẫn bắt đầu bằng `/shows/`, giá trị khác thì về `/settings/sharing`).

Câu chữ cố định (dùng đúng nguyên văn):

| Trạng thái | Câu hiển thị |
| --- | --- |
| `Mapping::Mapped` | "Đã tự mở cổng 443 trên router." |
| `Mapping::Direct` | "Máy có IP công khai trực tiếp. Mở cổng 443 trên tường lửa của máy và chuyển về cổng {port}." |
| `Mapping::NoGateway` | "Router không hỗ trợ hoặc đang tắt UPnP. Hãy mở cổng bằng tay theo hướng dẫn bên dưới." |
| `Mapping::PermanentOnly` | "Router chỉ cho mở cổng vĩnh viễn nên Tube2Pod không tự mở. Hãy mở cổng bằng tay theo hướng dẫn bên dưới." |
| `Mapping::Conflict` | "Cổng 443 trên router đã được một quy tắc khác dùng. Nếu bạn đã tự chuyển tiếp 443 về máy này, có thể bỏ qua thông báo này." |
| `Mapping::Failed(_)` | "Không tự mở được cổng trên router. Hãy mở cổng bằng tay theo hướng dẫn bên dưới." |
| `NatState::Cgnat` / `PrivateWan` | "Router không có IP công khai (có thể nhà mạng dùng CGNAT hoặc có hai lớp NAT). Người ngoài có thể không vào được; hãy hỏi nhà mạng về IPv4 công khai." |
| `NatState::Mismatch` | "IP router báo khác với IP Internet nhìn thấy. Nếu máy đang dùng VPN, có thể bỏ qua." |
| `address == None` | "Chưa xác định được IP công khai của mạng nhà." |
| Thông báo đổi IP | "Địa chỉ đã đổi từ {from} sang {to} lúc {giờ}. Link cũ không còn dùng được, hãy gửi link mới cho người nghe." |
| Đổi IP, `to == None` | "Địa chỉ cũ {from} không còn dùng. Bấm Bật chia sẻ để nhận link mới, rồi gửi link mới cho người nghe. Có thể xoá tên miền phụ trong tài khoản Duck DNS." |
| Gỡ cài đặt | "Quy tắc mở cổng do Tube2Pod tự tạo sẽ được gỡ khi dừng Tube2Pod hoặc tự hết hạn sau 1 giờ. Nếu bạn đã tự chuyển tiếp cổng 443 trên router, hãy tự gỡ quy tắc đó." |

- [ ] **Bước 1: Viết test hỏng** trong `web/sharing.rs`, `web/shows.rs`, `web/uninstall.rs`:
  - `enable_form_has_no_inputs_and_shows_consent`: HTML chứa câu đồng ý (Global Constraints), không có `name="subdomain"` hay `name="token"`. POST chỉ với `_csrf` sẽ gọi `enable` (dùng `FakeNetwork`), rồi redirect về `/settings/sharing`.
  - `status_lines_follow_network_state`: với mỗi dòng trong bảng, HTML chứa đúng câu tương ứng. Khối "Mở cổng trên router" (hướng dẫn tay 443 → `<IP LAN>:<port>`) chỉ hiện khi `Mapping` thuộc `NoGateway | PermanentOnly | Conflict | Failed`.
  - `address_change_notice_until_dismissed`: trang Chia sẻ và tab feed của show đều hiện thông báo. Sau POST `dismiss-change` (`back=/shows/1?tab=feed`), hệ thống redirect về đó và thông báo biến mất ở cả hai trang. `back=https://evil.example` thì redirect về `/settings/sharing`.
  - `uninstall_mentions_sharing_when_enabled`: chia sẻ tích hợp đang bật, hoặc có `PUBLIC_BASE_URL` → trang hiện câu gỡ cài đặt ở bảng. Trang không còn chữ "Duck DNS".
  - Sửa các test cũ nhắc `subdomain`/`token`/`duckdns`: chuyển chúng thành các test trên, hoặc xoá.
- [ ] **Bước 2: Chạy** `cargo test --locked --bin tube2pod web::`. Kỳ vọng: FAIL.
- [ ] **Bước 3: Cài đặt** template và handler theo bảng. Xoá comment `shortcut:` ở `uninstall.rs`. `sharing` = `state.sharing.status().enabled || state.cfg.public_base_url.is_some()`.
- [ ] **Bước 4: Chạy** `cargo test --locked --all-targets`. Kỳ vọng: PASS.
- [ ] **Bước 5: Commit** `feat(web): one-click IP sharing page and address change notice`.

---

### Task 8: App mobile tự cập nhật link khi IP đổi

**Files:**
- Modify: `src/mobile_api.rs` (handler `connection`)
- Create: `apps/mobile/lib/features/listen/feed_origins.dart`, `apps/mobile/test/feed_origins_test.dart`
- Modify: `apps/mobile/lib/features/connection/connection_controller.dart`, `apps/mobile/lib/app/app.dart`

**Interfaces:**
- Consumes: Task 5 (`Runtime::previous_origins()`).
- Produces:
  - `/v1/connection` thêm `"previous_public_origins": [String]` (danh sách rỗng khi không có). Các trường cũ giữ nguyên.
  - Dart: `({List<String> urls, int changed}) rewriteFeedOrigins(List<String> urls, List<String> previous, String? current)`
  - Dart: `ConnectionController.previousOrigins` (`List<String>`, mặc định `const []`), đọc từ `_check()`.
  - SharedPreferences `home_feed_origins` (`List<String>`: origin hiện tại cùng các origin cũ), được ghi mỗi khi `_check()` thành công.

- [ ] **Bước 1: Viết test hỏng.**
  - Rust `connection_lists_previous_public_origins`: seed `sharing_previous_origins=["https://1.1.1.1"]` (qua runtime) → JSON có `previous_public_origins == ["https://1.1.1.1"]`.
  - Dart `feed_origins_test.dart`:

```dart
test('rewrites only home origins and keeps path, query and order', () {
  final r = rewriteFeedOrigins(
    ['https://1.1.1.1/feed/a.xml?x=1', 'https://other.example/f', 'https://mypod.duckdns.org/feed/b.xml'],
    ['https://1.1.1.1', 'https://mypod.duckdns.org'], 'https://9.9.9.9');
  expect(r.urls, ['https://9.9.9.9/feed/a.xml?x=1', 'https://other.example/f', 'https://9.9.9.9/feed/b.xml']);
  expect(r.changed, 2);
});
test('drops duplicates created by the rewrite', () {
  final r = rewriteFeedOrigins(['https://9.9.9.9/feed/a.xml', 'https://1.1.1.1/feed/a.xml'], ['https://1.1.1.1'], 'https://9.9.9.9');
  expect(r.urls, ['https://9.9.9.9/feed/a.xml']);
  expect(r.changed, 1);
});
test('does nothing without a current origin', () {
  final r = rewriteFeedOrigins(['https://1.1.1.1/f'], ['https://1.1.1.1'], null);
  expect(r.urls, ['https://1.1.1.1/f']);
  expect(r.changed, 0);
});
```

- [ ] **Bước 2: Chạy** `cargo test --locked --bin tube2pod mobile_api` và `cd apps/mobile && flutter test test/feed_origins_test.dart`. Kỳ vọng: FAIL. Nếu không có `flutter` trên PATH, cài Flutter stable vào `~/flutter` (`git clone --depth 1 -b stable https://github.com/flutter/flutter ~/flutter`), dùng `~/flutter/bin/flutter`, và không sửa gì ngoài thư mục home.
- [ ] **Bước 3: Cài đặt.**
  - Rust: thêm trường như mô tả ở Interfaces.
  - Dart, trong `refresh()` của `app.dart`, ngay sau khi kết nối LAN hoặc remote thành công:
    1. Đọc `subscribed_feed_urls` rồi áp dụng `rewriteFeedOrigins`.
    2. Nếu `changed > 0`: lưu lại, `subscriptionVersion++`, gọi `loadSubscriptions()`, và hiện SnackBar "Địa chỉ máy nhà đã đổi; đã cập nhật {changed} show".
  - Trong `loadSubscriptions()`: khi feed lỗi mà origin của nó nằm trong `home_feed_origins`, đặt tiêu đề "Không tải được feed — kết nối lại với máy nhà để lấy địa chỉ mới". Feed khác giữ câu cũ.
- [ ] **Bước 4: Chạy lại hai lệnh ở bước 2, rồi chạy `flutter test` toàn bộ.** Kỳ vọng: PASS.
- [ ] **Bước 5: Commit** `feat(mobile): follow home address changes for saved feeds`.

---

### Task 9: Xoá Duck DNS khỏi cấu hình và tài liệu

**Files:**
- Modify:
  - `src/config.rs`: xoá `duckdns_update_url`, `DUCKDNS_UPDATE_URL` và test liên quan
  - `deploy/direct-https.md` (viết lại mục "Chia sẻ tích hợp" và "Mạng bị CGNAT" theo luồng mới; giữ mục Caddy, chỉ bỏ dòng Duck DNS ngoài tính năng tích hợp nếu thừa)
  - `deploy/portable.md`
  - `README.md`, `README.en.md`, `README.zh-CN.md`
  - `docs/guide.md`, `docs/guide.en.md`, `docs/guide.zh-CN.md`

Tài liệu cần nêu đủ các ý sau:
- bấm một nút để bật
- UPnP và lease 1 giờ
- khi nào phải mở cổng bằng tay (443 → `<IP LAN>:8443`)
- link đổi khi IP đổi, và app mobile tự cập nhật
- CGNAT
- NAT loopback
- không chuyển tiếp 8400–8403
- bản sao toàn bộ thư mục dữ liệu chứa khoá chứng chỉ

- [ ] **Bước 1: Kiểm tra trước.** Chạy `grep -rniI "duck ?dns" src templates deploy docs/guide* README*`. Kỳ vọng: còn nhiều kết quả.
- [ ] **Bước 2: Sửa code cấu hình và tài liệu** theo danh sách trên.
- [ ] **Bước 3: Kiểm tra sau.**
  - Chạy lại lệnh grep ở bước 1. Kỳ vọng: chỉ còn kết quả trong `src/services/sharing/runtime.rs` (migration và test), `templates/sharing.html` hoặc `src/web/sharing.rs` (câu thông báo `to == None`), và một câu hướng dẫn xoá tên miền phụ cũ trong tài liệu.
  - Chạy `cargo test --locked --all-targets` và `python3 tests/package_smoke.py --help >/dev/null`. Kỳ vọng: PASS.
- [ ] **Bước 4: Commit** `docs: describe one-click IP sharing and drop Duck DNS`.

---

### Task 10: Kiểm chứng thực tế (chủ dự án, trước khi hợp nhất)

**Files:** Ghi kết quả vào cuối file này, mục "Kết quả Task 10". Ghi ngày giờ, che IP, token feed và khoá riêng.

- [ ] **Staging.** Chạy Tube2Pod nhánh này trên mạng nhà với `ACME_DIRECTORY=https://acme-staging-v02.api.letsencrypt.org/directory`. Router bật UPnP và **không** có quy tắc chuyển tiếp tay.
  - Đạt khi: trang hiện "Đã tự mở cổng 443 trên router.", hiện đúng IP công khai, và cấp được chứng chỉ thử nghiệm. Đây cũng là bước xác nhận Let's Encrypt nhận TLS-ALPN-01 cho định danh IP.
  - Nếu staging từ chối TLS-ALPN-01 cho IP: **dừng lại và báo**. Phương án thay thế là HTTP-01, cần cổng 80; phương án này đã bị loại ở bản thiết kế.
- [ ] **Production.** Bỏ `ACME_DIRECTORY` và bấm **Kiểm tra lại**. Đạt khi trang hiện "Đã xác minh từ Internet lúc …".
- [ ] **Từ 4G/5G (tắt Wi-Fi):** mở feed và ảnh bìa, phát và tua MP3. Thêm feed vào Apple Podcasts và Pocket Casts (hoặc Overcast), rồi phát một tập trên mỗi app.
- [ ] **Đổi IP:** khởi động lại kết nối WAN của router, hoặc nhờ nhà mạng cấp IP mới. Trong khoảng 6 phút (5 phút một lần kiểm tra, cộng 60 giây để xác nhận IP mới), hai trang hiện thông báo đổi IP và việc xin chứng chỉ mới bắt đầu. Thời gian Let's Encrypt cấp chứng chỉ không tính vào giới hạn này. Ghi lại cả hai thời điểm. App mobile, khi kết nối lại máy nhà, báo đã cập nhật show, và feed phát được ở link mới.
- [ ] **UPnP tắt:** tắt UPnP trên router rồi bấm Kiểm tra lại. Trang hiện câu `NoGateway` và hướng dẫn mở cổng bằng tay.
- [ ] **Tắt chia sẻ:** bấm Tắt. Mapping "Tube2Pod" biến mất khỏi bảng UPnP của router.
- [ ] **Nâng cấp:** cài bản cũ, bật Duck DNS, rồi nâng cấp lên bản này. Chia sẻ ở trạng thái tắt, có thông báo địa chỉ cũ. Bấm Bật thì nhận link IP.

## Kết quả Task 0

Chưa chạy (05/12/2026). Cần iPhone dùng 4G và một mạng có IPv4 công khai mở được cổng 443; chưa có trong lần thử này.

## Kết quả Task 10

Chạy một phần ngày 05/12/2026 11:05–11:20 KST, bản 0.3.0 trên MacBook Pro (macOS 15.7.7, arm64), điều khiển qua Tailscale.

- Mạng của Mac: LAN 10.1.2.0/24, gateway 10.1.2.1, IPv4 công khai (che bớt) 211.104.x.x. Gateway không trả lời SSDP/UPnP.
- **Staging:** không đạt vì môi trường, chưa kiểm chứng được. Bấm Bật: trang hiện đúng IP công khai, báo "Router không hỗ trợ hoặc đang tắt UPnP" và hướng dẫn mở cổng tay `443 → 10.1.2.194:8443`. Không có cổng 443 nên Let's Encrypt staging không cấp được chứng chỉ; trang báo lỗi và hẹn thử lại sau 15 phút. Từ Internet (mạng khác) không kết nối được tới `https://<IP>`. Chưa có bằng chứng Let's Encrypt nhận TLS-ALPN-01 cho IP.
- **UPnP tắt:** đạt (router không có UPnP; trang hiện hướng dẫn mở cổng bằng tay).
- **Tắt chia sẻ:** cổng 8443 đóng; Xoá thông tin xoá thư mục `sharing` và cấu hình. Không có mapping UPnP nào để gỡ.
- Production, 4G/5G, Apple Podcasts / Pocket Casts, đổi IP, nâng cấp từ Duck DNS: chưa chạy.
- Mạng nhà (ipTIME A3004NS-M, có UPnP, WAN không bị CGNAT) không dùng: cổng 443 ở đó đang chuyển tiếp tay tới Synology NAS, chủ dự án chọn không để Tube2Pod giành cổng này.
