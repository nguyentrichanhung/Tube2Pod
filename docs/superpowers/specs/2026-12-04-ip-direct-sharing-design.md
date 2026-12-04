# Tube2Pod — chia sẻ trực tiếp bằng IP công khai, bỏ Duck DNS

Ngày: 04/12/2026. Trạng thái: chờ người dùng duyệt. Builder check độc lập đã xong; các câu hỏi được trả lời trong tài liệu, hoặc được ghi là "quyết định của người viết".

## 1. Ý định

Người dùng chỉ cần cài Tube2Pod và bấm bật chia sẻ. Họ không phải tạo tài khoản DNS, nhập token hay hiểu tên miền là gì. Sau khi bật, họ nhận một link feed `https://<IP-công-khai>/feed/…` để dán vào Apple Podcasts hoặc ứng dụng podcast khác.

Cơ sở là chia sẻ tích hợp hiện có (`src/services/sharing/`, PR #23), gồm:
- Duck DNS cập nhật IP cho `<tên>.duckdns.org`.
- `rustls-acme` xin chứng chỉ Let's Encrypt qua TLS-ALPN-01 trên listener `BIND_SHARING` (mặc định `0.0.0.0:8443`).
- Người dùng tự chuyển tiếp cổng 443 → 8443 trên router.

Thiết kế này **thay thế** cách đó.

## 2. Người dùng đã chọn

- Dùng IP trần thay tên miền, kèm chứng chỉ IP của Let's Encrypt (profile `shortlived`, 160 giờ, GA từ 15/01/2026).
- Tự mở cổng router bằng UPnP.
- Chuyển phần xin chứng chỉ sang `instant-acme` thay cho `rustls-acme`. Không fork thư viện.
- **Chấp nhận link đổi khi IP đổi:** app tự phát hiện, xin chứng chỉ mới và báo link mới để người dùng gửi lại cho người nghe.
- **Xoá hẳn Duck DNS** khỏi sản phẩm. Không giữ làm tuỳ chọn.
- App mobile nằm trong phạm vi: tự cập nhật link khi IP đổi.

## 3. Mục tiêu, không làm, không được xảy ra

### Mục tiêu
1. Bật chia sẻ chỉ bằng một nút, không có ô nhập nào.
2. Khi router hỗ trợ UPnP và mạng có IPv4 công khai, link feed hoạt động từ Internet mà người dùng không phải cấu hình gì thêm.
3. Tự gia hạn chứng chỉ 6 ngày mà không cần người dùng làm gì.
4. Khi IP công khai đổi: app phát hiện trong khoảng 5 phút, kiểm tra lại sau 60 giây rồi bắt đầu xin chứng chỉ nếu hai lần đọc khớp nhau (tối đa khoảng 6 phút cộng thời gian kiểm tra mạng). Mốc này tính tới lúc bắt đầu xin, không tính thời gian CA cấp chứng chỉ. Link mới được báo ở trang Chia sẻ lẫn trang Feed RSS của từng show.
5. App mobile tự cập nhật link feed của máy nhà sang IP mới khi kết nối lại server, và báo cho người dùng biết (§6.3).
6. Khi không tự làm được, nói rõ lý do bằng ngôn ngữ thường và cách xử lý tay. Các trường hợp: router tắt UPnP, mạng bị CGNAT hoặc hai lớp NAT, cổng 443 bên ngoài đã bị chiếm.

### Không làm
- IPv6. Chỉ hỗ trợ IPv4.
- Relay hoặc tunnel để vượt CGNAT.
- Giữ link cũ khi IP đổi, hoặc chuyển hướng từ link cũ (không thể làm được nếu không có tên miền).
- NAT-PMP/PCP. Chỉ dùng UPnP IGD.
- Chế độ chuyển tiếp từ link Duck DNS cũ sang link IP.
- Đăng feed lên thư mục Apple Podcasts Connect, vì thư mục này cần URL ổn định lâu dài. Chỉ hỗ trợ "theo dõi bằng URL" trong ứng dụng.
- Router chỉ nhận mapping UPnP vĩnh viễn: không tự mở cổng trên các router này. Chuyển sang hướng dẫn làm tay, để không bao giờ còn mapping vĩnh viễn sót lại.

### Không được xảy ra
- Trang quản trị, API mobile hoặc cổng 8400–8403 lộ ra Internet. Đường Internet chỉ phục vụ public router như hiện nay.
- App mở cổng router khi người dùng chưa bấm bật.
- Mapping UPnP còn sót lại sau khi Tắt, Xoá thông tin chia sẻ hoặc gỡ cài đặt.
- Báo "đã truy cập được từ Internet" khi chưa có xác minh từ bên ngoài.
- Vượt giới hạn tần suất của Let's Encrypt vì gia hạn hoặc thử lại quá dày.

## 4. Ràng buộc kỹ thuật đã biết

- Chứng chỉ IP **bắt buộc** dùng profile `shortlived`, có hạn 160 giờ.
- `instant-acme` (0.8.x) có `Identifier::Ip(IpAddr)` và chọn được profile trong `NewOrder`; đã đối chiếu docs.rs.
- `rustls-acme` 0.15.4 chỉ có `Identifier::Dns`.
- Theo RFC 8738, khi xác minh IP bằng TLS-ALPN-01, CA gửi SNI dạng tên ngược. Ví dụ với 1.2.3.4, SNI là `4.3.2.1.in-addr.arpa`.
- Trình phát mở `https://1.2.3.4` **không gửi SNI**. Resolver phải trả chứng chỉ IP khi ClientHello không có SNI.
- `Host` của request public là `1.2.3.4` hoặc `1.2.3.4:443`. Bộ lọc Host trong `sharing_router` phải so với IP hiện tại, và chấp nhận đổi IP mà không cần dựng lại listener.
- Hiện chưa có tài liệu nào xác nhận Apple Podcasts chấp nhận feed dùng IP. Đây là rủi ro sản phẩm lớn nhất (xem §8).
- Mạng nhà đôi khi không quay vòng được qua IP công khai (NAT loopback). Hướng dẫn hiện có vẫn đúng.

## 5. Các cách đã cân nhắc

1. **`instant-acme` + `rcgen`, xác minh TLS-ALPN-01 trên 443 (đã chọn).**
   - Thư viện được bảo trì, hỗ trợ IP và profile chính thức. Tube2Pod tự quản lý vòng đặt hàng và gia hạn, đây là phần cốt lõi khi chứng chỉ chỉ có hạn 6 ngày.
   - Đổi lại: viết lại phần đặt chứng chỉ trong `tls.rs` và các test liên quan.
2. **Vá `rustls-acme` ngay trong repo.** Diff nhỏ nhất nhưng phải duy trì fork của một thư viện bảo mật. Bị loại.
3. **HTTP-01 trên cổng 80.** Phải mở thêm cổng 80, mà nhà mạng hay chặn cổng này. Thêm điểm hỏng. Bị loại.

## 6. Thiết kế

### 6.1 Luồng người dùng
1. Vào **Cài đặt → Chia sẻ ra Internet** và bấm **Bật chia sẻ**. Nút đi kèm một câu: "Tube2Pod sẽ mở cổng 443 trên router và công khai feed, file MP3 và ảnh bìa qua IP nhà bạn".
2. Trang hiện từng bước, mỗi bước có trạng thái riêng:
   - Mở cổng router: tự động, hoặc cần làm tay.
   - IP công khai.
   - Kiểm tra mạng có bị CGNAT không.
   - Chứng chỉ HTTPS.
   - Đã xác minh từ Internet lúc …
3. Khi xong, trang hiện địa chỉ `https://<IP>`. Trang Feed RSS của show hiện link feed đầy đủ như hiện nay.
4. Khi IP đổi, cả trang Chia sẻ và trang Feed RSS của mỗi show hiện thông báo: "Địa chỉ đã đổi từ … sang … lúc …; link cũ không còn dùng được, hãy gửi link mới cho người nghe". Thông báo giữ đến khi người dùng bấm **Đã hiểu**.
5. **Tắt chia sẻ:** đóng listener, xoá mapping UPnP, ngừng kiểm tra IP, giữ chứng chỉ.
   **Xoá thông tin chia sẻ:** làm như Tắt, và xoá thêm chứng chỉ, khoá tài khoản ACME và các settings.

### 6.2 Thành phần
- **`services/sharing/upnp.rs` (mới, dùng `igd-next` bản tokio):**
  - Tìm gateway và lấy IP WAN.
  - Map TCP 443 bên ngoài → `<IP LAN>:<cổng BIND_SHARING>`, mô tả "Tube2Pod". Lease luôn có thời hạn và được làm mới định kỳ khi app đang chạy. Nếu router từ chối lease có thời hạn: không dùng lease 0, mà báo "router không hỗ trợ mở cổng tự động" và hiện hướng dẫn làm tay. *(Quyết định của người viết: app bị crash, `tube2pod --uninstall` khi server đã dừng, script gỡ hay gỡ từ hệ điều hành đều không chạy được code dọn router. Lease có hạn tự hết hạn nên không cần dọn ở các đường đó.)*
  - Chủ động xoá mapping khi Tắt, Xoá thông tin chia sẻ, gỡ cài đặt từ trong app, và khi tắt app bình thường.
  - Nếu IP của chính máy là IP công khai (máy chủ đặt thẳng trên Internet, không có NAT): bỏ qua UPnP, hướng dẫn mở 443 → cổng `BIND_SHARING` trên tường lửa của máy.
  - Nếu cổng 443 đã bị map cho máy khác thì báo xung đột. Không ghi đè.
- **`services/sharing/public_ip.rs` (mới):**
  - Xác định IP công khai: ưu tiên IP WAN từ UPnP. Dịch vụ echo cấu hình bằng `PUBLIC_IP_URL` (mặc định là một dịch vụ công khai, test dùng mock).
  - *(Quyết định của người viết)* Chỉ gọi dịch vụ echo khi bấm Bật hoặc Kiểm tra lại, hoặc trong các lần kiểm tra tự động mà UPnP không trả về IPv4 WAN công khai dùng được (kể cả WAN riêng hay CGNAT). Với IPv4 WAN công khai dùng được, các lần kiểm tra tự động không gọi ra bên thứ ba.
  - Phát hiện CGNAT/hai lớp NAT: IP WAN thuộc dải riêng hoặc `100.64.0.0/10`, hoặc lệch với IP echo.
  - Kết quả CGNAT/lệch IP **chỉ là cảnh báo**, không chặn chia sẻ hay xin chứng chỉ. Lý do: VPN hoặc Tailscale exit node có thể làm IP echo lệch dù mạng vẫn ổn. Kết quả xin chứng chỉ (Unreachable) mới là kết luận cuối.
  - Nếu IP WAN là IP công khai thì xin chứng chỉ cho IP đó. Nếu không, dùng IP echo.
  - Chu kỳ kiểm tra định kỳ là 5 phút. Khi thấy IP mới, kiểm tra lại sau 60 giây để xác nhận bằng một lần đọc độc lập. Nút "Kiểm tra lại" kích hoạt kiểm tra ngay.
- **`services/sharing/tls.rs` (viết lại phần ACME):**
  - Dùng `instant-acme`: tài khoản, `NewOrder` với `Identifier::Ip` và profile `shortlived`, challenge TLS-ALPN-01. Chứng chỉ challenge tạo bằng `rcgen`, SNI dạng `in-addr.arpa`.
  - Finalize bằng CSR từ `rcgen`.
  - **Giữ nguyên các hành vi đã có:** cache nguyên tử trong thư mục 0700, cooldown khi thử tay, backoff tối đa 6 giờ, khôi phục chứng chỉ từ cache khi khởi động, phân loại lỗi (Unreachable / RateLimited / Other), và chỉ báo `fresh_validation` khi thực sự có challenge từ CA.
  - Gia hạn ở 2/3 thời hạn (≈107 giờ). Với 160 giờ, tức khoảng 1,6 chứng chỉ mỗi tuần cho mỗi IP, dưới giới hạn 5 chứng chỉ cho cùng bộ định danh trong 7 ngày.
  - Khi IP đổi: đặt hàng mới ngay cho IP mới, bỏ qua cooldown tay vì đây là bộ định danh khác. Vẫn tiếp tục phục vụ chứng chỉ cũ cho đến khi có chứng chỉ mới.
  - Resolver: SNI rỗng hoặc SNI bằng IP hiện tại thì trả chứng chỉ đã cấp. SNI `in-addr.arpa` kèm ALPN `acme-tls/1` thì trả chứng chỉ challenge. Các trường hợp khác bị từ chối.
- **`services/sharing/runtime.rs`:**
  - Thay `SUBDOMAIN`/token/`update_dns` bằng vòng "IP + UPnP".
  - `Status` thay `domain`/`DnsState` bằng: IP hiện tại, trạng thái UPnP, trạng thái NAT, và lịch sử thay đổi IP gần nhất (IP cũ, IP mới, thời điểm, đã xác nhận chưa).
  - `public_origin()` trả `https://<IP>`. Feed và enclosure vẫn được tính lúc nhận request, nên tự đổi theo IP.
  - Giữ thứ tự ưu tiên `PUBLIC_BASE_URL` > chia sẻ tích hợp > relay, và giữ các bảo đảm khi chuyển trạng thái (transition lock, retire workers) như hiện tại.
- **`web/sharing.rs` + `templates/sharing.html`:**
  - Form bật không còn ô nhập.
  - Thêm các mục trạng thái mới, khối "làm tay" chỉ hiện khi UPnP không dùng được (giữ hướng dẫn chuyển tiếp 443 → `<IP LAN>:<cổng>`), và thông báo đổi IP.
- **Trang Feed RSS của show:** hiện thông báo đổi IP như §6.1.
- **Gỡ cài đặt (`web/uninstall.rs`, `services/uninstall`):**
  - Xoá mapping UPnP.
  - Thay phép kiểm tra tạm `duckdns.org` bằng trạng thái thật của chia sẻ tích hợp. Phép kiểm tra này đang ghi chú `shortcut:`.
- **Xoá:**
  - `duckdns.rs`, phần token của `store.rs`.
  - `DUCKDNS_UPDATE_URL` trong `config.rs`.
  - Dependency `rustls-acme`.
  - Mọi nhắc đến Duck DNS trong giao diện, README (3 thứ tiếng), `docs/guide*.md`, `deploy/direct-https.md`, `deploy/portable.md`.

### 6.3 App mobile (`apps/mobile`)
Người dùng đã chọn đưa app mobile vào phạm vi.

- **Server:**
  - Lưu danh sách các origin cũ của chính máy này, giới hạn số lượng gần nhất. Danh sách gồm các `https://<IP cũ>` và `https://<tên>.duckdns.org` khi nâng cấp.
  - Trả danh sách đó cùng `public_origin` trong phản hồi kết nối của mobile API (`mobile_api.rs`). Phần này chỉ thêm trường mới, không đổi trường cũ.
  - `public_feed_url` của show vẫn tính theo origin hiện tại.
- **App:**
  - Khi kết nối được với máy nhà (LAN hoặc remote), thay phần origin trong mọi link `subscribed_feed_urls` khớp một origin cũ bằng origin mới. Path giữ nguyên, vì path feed không phụ thuộc IP.
  - `public_shows` đã được làm mới từ `/v1/shows` khi kết nối, nên không cần xử lý thêm.
  - Nếu có link được thay, hiện một thông báo: "Địa chỉ máy nhà đã đổi; đã cập nhật N show".
  - Khi ở ngoài nhà và feed của máy nhà không tải được, thông báo lỗi gợi ý kết nối lại với máy nhà để lấy địa chỉ mới.
  - Feed của người khác (origin không nằm trong danh sách) không bị động tới.
- **Test:**
  - Unit test Flutter cho phép thay origin: khớp đúng, không đụng feed ngoài, không tạo trùng link.
  - Test API Rust cho trường mới.

### 6.4 Nâng cấp từ bản dùng Duck DNS
Khi khởi động bản mới, nếu còn `sharing_subdomain`:
- Xoá `sharing_subdomain`, file token và cache chứng chỉ của tên miền cũ.
- *(Quyết định của người viết)* Đặt `sharing_enabled` về tắt. Người dùng nâng cấp chưa thấy và chưa đồng ý câu "Tube2Pod sẽ mở cổng 443 trên router", nên app không tự động động vào router. Trang Chia sẻ hiện lời giải thích và nút **Bật chia sẻ**.
- Tạo sẵn thông báo đổi địa chỉ từ `https://<tên>.duckdns.org` sang link IP.
- Hướng dẫn người dùng tự xoá tên miền phụ trong tài khoản Duck DNS.

Quy tắc chuyển tiếp 443 → 8443 tạo tay vẫn dùng được. UPnP sẽ báo "đã có quy tắc trỏ đúng máy này" và không coi đó là xung đột.

### 6.5 Bảo mật và riêng tư
- UPnP chỉ được gọi sau khi người dùng bấm bật, hoặc khi khởi động mà chia sẻ đang bật.
- Dịch vụ echo IP chỉ nhận một request GET, không kèm dữ liệu nào.
- Khoá tài khoản ACME và khoá chứng chỉ nằm trong thư mục dữ liệu, quyền 0700. Bản sao lưu SQLite không chứa các khoá này.
- Public router giữ nguyên danh sách route hiện có. Bộ lọc Host chỉ nhận đúng IP hiện tại.

## 7. Kiểm chứng

- **Unit/integration:**
  - Phân loại CGNAT và dải riêng.
  - Bộ lọc Host khi IP thay đổi.
  - Resolver với SNI rỗng, SNI IP, SNI `in-addr.arpa` và SNI lạ.
  - Vòng đổi IP: chứng chỉ cũ tiếp tục được phục vụ, chứng chỉ mới được đặt và thông báo được tạo.
  - Migration từ Duck DNS.
  - UPnP: thành công, không có gateway, xung đột, xoá mapping khi tắt/xoá/gỡ.
  - Các test transition, cancel và backoff hiện có của runtime, chuyển sang mô hình IP.
- **Pebble:** test `#[ignore]` hiện có được chuyển sang định danh IP `127.0.0.1` và profile.
- **Thực tế:** trên một đường mạng nhà có IPv4 công khai:
  - Xin chứng chỉ IP thật (staging trước, rồi production).
  - Mở feed từ 4G và tua MP3.
  - Thêm feed vào Apple Podcasts và một ứng dụng khác (Pocket Casts hoặc Overcast).

## 8. Rủi ro còn mở
1. **Apple Podcasts có thể từ chối feed dạng IP.** Chưa có tài liệu nào xác nhận. Kế hoạch đặt việc kiểm chứng này lên **bước đầu tiên**, trước khi viết code:
   - Xin chứng chỉ IP bằng công cụ có sẵn (ví dụ Certbot hoặc lego) trên mạng nhà, rồi phục vụ một feed mẫu có một tập MP3.
   - **Đạt** khi trên iPhone dùng 4G, ứng dụng Apple Podcasts theo dõi được feed bằng URL và phát, tua được tập đó.
   - Bước này chờ chủ dự án làm trên mạng nhà. Nếu Apple từ chối thì dừng lại và quay về chọn hướng khác.
2. Nhiều router tắt UPnP mặc định. Khi đó người dùng vẫn phải chuyển tiếp cổng bằng tay.
3. CGNAT ngày càng phổ biến. Với mạng bị CGNAT, thiết kế này không giải quyết được.
4. Mỗi lần IP đổi, người nghe cũ mất feed mà không được báo, vì không có cách chuyển hướng. Đây là giới hạn người dùng đã chấp nhận.

## 9. Để lại cho người làm
- Thời hạn lease UPnP và chu kỳ làm mới.
- Dịch vụ echo IP mặc định.
- Cách chia module cụ thể bên trong `tls.rs`.
- Câu chữ chi tiết trên giao diện, miễn là đúng các điểm ở §6.1.
