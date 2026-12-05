# Chia sẻ podcast trực tiếp qua HTTPS

Tube2Pod có thể phục vụ podcast từ máy nhà qua HTTPS mà không cần Caddy hay máy chủ trung chuyển. Máy phải chạy Tube2Pod và giữ kết nối mạng để người nghe mở feed và phát tập.

## Chia sẻ tích hợp (khuyên dùng)

Mở **Cài đặt → Chia sẻ ra Internet**, rồi bấm **Bật chia sẻ**. Tube2Pod sẽ mở cổng 443 trên router và công khai feed, file MP3 và ảnh bìa qua IP nhà bạn. Tube2Pod dùng UPnP mở TCP 443 với lease 1 giờ, tự làm mới, đồng thời xin và gia hạn chứng chỉ HTTPS.

Nếu router không hỗ trợ UPnP hoặc không tự mở được cổng, chuyển tiếp TCP `443 → <IP LAN>:8443` trên router (nếu đổi `BIND_SHARING`, dùng cổng tương ứng). Giữ quy tắc hiện có nếu đã trỏ đúng máy và cổng; không ghi đè quy tắc của dịch vụ khác. Khi chuyển tiếp tay, đặt trước IP LAN cho máy Tube2Pod trên router. Cho phép qua tường lửa; không chuyển tiếp 8400–8403 ra Internet. Bấm **Kiểm tra lại** sau khi cấu hình. Nếu máy có IP công khai trực tiếp, mở cổng 443 trên tường lửa và chuyển về cổng chia sẻ.

Bật feed và kiểm tra feed, ảnh bìa, phát và tua MP3 từ 4G/5G hoặc mạng ngoài nhà. Wi-Fi nhà có thể không mở được link công khai nếu router thiếu NAT loopback; localhost không chứng minh truy cập Internet. CGNAT hoặc hai lớp NAT có thể ngăn kết nối vào; hỏi nhà mạng về IPv4 công khai. Cảnh báo IP lệch có thể do VPN và không tự nó chặn xin chứng chỉ.

Tube2Pod chỉ gọi dịch vụ `PUBLIC_IP_URL` khi bật, kiểm tra lại, hoặc khi kiểm tra tự động mà router không trả về IPv4 WAN công khai dùng được (ví dụ mạng có hai lớp NAT). Khi router trả về IPv4 WAN công khai, kiểm tra tự động không gọi dịch vụ này.

Khi IP đổi, link cũ không còn dùng được: gửi link mới cho người nghe. App mobile tự cập nhật các feed của máy nhà khi kết nối lại. Khi nâng cấp từ chia sẻ bằng tên miền cũ, chia sẻ tích hợp sẽ tắt; hãy bấm **Bật chia sẻ** lại và gửi link mới cho người nghe. Link Duck DNS cũ sẽ không còn dùng được và bạn có thể xoá tên miền phụ cũ. Sao lưu toàn bộ thư mục dữ liệu chứa khoá chứng chỉ, nên giữ bản sao riêng tư; sao lưu SQLite không chứa các khoá này.

**Tắt chia sẻ** đóng listener và gỡ mapping tự động, giữ chứng chỉ. **Xoá thông tin chia sẻ** còn xoá chứng chỉ và khoá tài khoản. Quy tắc chuyển tiếp tạo tay phải tự gỡ. Nếu `PUBLIC_BASE_URL` được đặt, nó ưu tiên hơn chia sẻ tích hợp và relay; bỏ cấu hình rồi khởi động lại để dùng chia sẻ tích hợp.

## Mạng bị CGNAT

Nếu router không có IPv4 công khai do CGNAT hoặc hai lớp NAT, chuyển tiếp cổng thường không đủ. Hỏi nhà mạng về IPv4 công khai; Caddy không vượt qua CGNAT và Tube2Pod không tích hợp tunnel.

## Tên miền riêng với Caddy (nâng cao)

Nếu đã có tên miền riêng hoặc đang dùng Caddy, bạn có thể tiếp tục dùng cách này: người nghe → tên miền HTTPS → router → Caddy → `127.0.0.1:8401`. Cài Caddy riêng theo [hướng dẫn chính thức](https://caddyserver.com/docs/install); launcher Tube2Pod không chạy Caddy.

1. Trỏ tên miền vào IP công khai của mạng nhà và tự cập nhật khi IP đổi.
2. Sao chép `Caddyfile.example` ở thư mục gói (hoặc `deploy/Caddyfile.example` trong mã nguồn) thành file cấu hình Caddy của bạn và thay `podcast.example.com` bằng hostname thật. Proxy chỉ trỏ tới `127.0.0.1:8401`.
3. Trong cấu hình Tube2Pod, đặt `PUBLIC_BASE_URL=https://<hostname-thật>` và khởi động lại Tube2Pod. Địa chỉ này được ưu tiên trước chia sẻ tích hợp và relay; khi đã đặt, Tube2Pod không mở listener chia sẻ tích hợp.
4. Trên router, chuyển tiếp TCP 80 và 443 tới máy chạy Caddy và cho phép chúng qua tường lửa. Nếu chuyển từ chia sẻ tích hợp sang Caddy, thay quy tắc cũ cho cổng 443. Không chuyển tiếp 8400, 8401, 8402 hay 8403 ra Internet. Giữ 8400, 8401 và 8402 trên loopback; 8403 chỉ dành cho ghép thiết bị trong mạng nội bộ.
5. Chạy Tube2Pod và Caddy thành hai tiến trình riêng. Ví dụ: `caddy run --config /đường/dẫn/Caddyfile --adapter caddyfile`. Với hostname thật, DNS đúng và cổng mở, Caddy tự cấp và gia hạn chứng chỉ; xem [Automatic HTTPS](https://caddyserver.com/docs/automatic-https). Giữ dữ liệu Caddy bền vững để duy trì chứng chỉ. Bạn vẫn quản trị trên máy chủ tại `http://localhost:8402` và ghép điện thoại qua mạng nội bộ như trước.

Từ 4G/5G hoặc mạng ngoài nhà, thử feed, ảnh bìa và phát hoặc tua MP3 như trên. Kiểm tra cấu hình Caddy hoặc localhost không chứng minh truy cập Internet thành công.

Khi đổi hostname, URL feed đã đăng ký có thể thay đổi. Chỉ thiết lập chuyển hướng từ địa chỉ cũ khi còn kiểm soát địa chỉ đó. Tube2Pod không tự đổi đường dẫn hay token của feed.
