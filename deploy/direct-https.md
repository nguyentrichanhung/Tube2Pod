# Chia sẻ podcast trực tiếp qua HTTPS

Tube2Pod có thể phục vụ podcast từ máy nhà qua HTTPS mà không cần Caddy hay máy chủ trung chuyển. Máy phải chạy Tube2Pod và giữ kết nối mạng để người nghe mở feed và phát tập.

## Chia sẻ tích hợp (khuyên dùng)

Bạn cần địa chỉ IP công khai, quyền cấu hình router và một tài khoản [Duck DNS](https://www.duckdns.org/). Nếu đang dùng `PUBLIC_BASE_URL` với tên miền riêng, hãy dùng [cách nâng cao](#tên-miền-riêng-với-caddy-nâng-cao). Muốn chuyển sang chia sẻ tích hợp, bỏ cấu hình đó rồi khởi động lại Tube2Pod; việc đổi tên miền có thể làm link đã đăng ký ngừng hoạt động.

1. Trong tài khoản Duck DNS, tạo một tên miền phụ. Trên máy chạy Tube2Pod, mở [http://localhost:8402/settings/sharing](http://localhost:8402/settings/sharing) (hoặc theo địa chỉ quản trị trên máy của bạn: **Cài đặt → Chia sẻ ra Internet**).
2. Nhập phần tên đứng trước `.duckdns.org` và token Duck DNS, rồi bấm **Bật**. Chỉ nhập token trên trang cài đặt cục bộ, không gửi token cho người nghe. Tube2Pod tự cập nhật địa chỉ IP trong Duck DNS và tự xin, gia hạn chứng chỉ HTTPS.
3. Trong trang quản trị router, chuyển tiếp **TCP cổng 443 bên ngoài → địa chỉ mạng nội bộ của máy chạy Tube2Pod, cổng 8443**. Dùng địa chỉ hiện trên trang Chia sẻ và đặt IP cố định cho máy trên router để quy tắc không bị trỏ nhầm sau khi khởi động lại. Nếu đổi `BIND_SHARING`, dùng cổng nội bộ tương ứng; cổng bên ngoài vẫn là 443. Cho phép Tube2Pod qua tường lửa nếu hệ điều hành hỏi. **Không chuyển tiếp 8400–8403 ra Internet**: cổng quản trị, ghép điện thoại trong mạng nội bộ và listener public dùng cho Caddy không dành cho quy tắc này.
4. Bấm **Kiểm tra lại** sau khi cấu hình router. Nếu được báo chưa tới lượt thử, chờ đến thời điểm hiện trên trang. **Đã xác minh từ Internet lúc …** cho biết đã có xác minh từ bên ngoài tại thời điểm ghi nhận; không bảo đảm mạng vẫn truy cập được nếu cấu hình vừa thay đổi.
5. Mở show → **Feed RSS**, hoàn tất danh sách kiểm tra, bật feed và phát hành tập. Sao chép toàn bộ URL feed `https://<tên>.duckdns.org/feed/…`. Từ 4G/5G hoặc một mạng ngoài nhà, mở feed, kiểm tra ảnh bìa và phát hoặc tua MP3; có thể dán link vào Apple Podcasts hoặc Pocket Casts để kiểm tra. Truy cập từ localhost hoặc Wi-Fi nhà không chứng minh truy cập được từ Internet. Nếu chỉ Wi-Fi nhà không mở được, router có thể không hỗ trợ quay vòng qua địa chỉ công khai (NAT loopback).

**Tắt chia sẻ** đóng listener và dừng cập nhật Duck DNS, nhưng vẫn giữ token và chứng chỉ trên máy. **Xoá thông tin chia sẻ** xoá cả hai khỏi máy. Nếu ngừng dùng, tự gỡ quy tắc chuyển tiếp và xoá tên miền phụ không còn dùng trong tài khoản Duck DNS. Bản sao lưu SQLite không có token Duck DNS; bản sao toàn bộ thư mục dữ liệu có thể chứa token và khoá chứng chỉ, nên cất bản sao ở nơi riêng tư.

## Mạng bị CGNAT

So sánh địa chỉ IPv4 WAN (Internet) trên router với địa chỉ IPv4 công khai mà một trang kiểm tra IP thấy khi bạn truy cập từ mạng nhà. Nếu hai địa chỉ khác nhau, hoặc địa chỉ WAN thuộc `100.64.0.0/10` hay một dải địa chỉ riêng, có thể còn một lớp NAT phía trước router. Đó có thể là router khác trong nhà hoặc CGNAT của nhà mạng. Nếu không chắc, hỏi nhà mạng xem đường truyền có IPv4 công khai và cho phép kết nối vào cổng 443 hay không.

Nếu nhà mạng dùng CGNAT, chuyển tiếp cổng trên router nhà thường không đủ. Hỏi nhà mạng cách xin IPv4 công khai; cấu hình Caddy cũng không vượt qua được CGNAT. Tube2Pod chưa tích hợp đường hầm Internet (tunnel); phương án đó sẽ có sau.

## Tên miền riêng với Caddy (nâng cao)

Nếu đã có tên miền riêng hoặc đang dùng Caddy, bạn có thể tiếp tục dùng cách này: người nghe → tên miền HTTPS → router → Caddy → `127.0.0.1:8401`. Cài Caddy riêng theo [hướng dẫn chính thức](https://caddyserver.com/docs/install); launcher Tube2Pod không chạy Caddy.

1. Trỏ tên miền vào IP công khai của mạng nhà và tự cập nhật khi IP đổi. Nếu dùng Duck DNS ngoài tính năng tích hợp, xem [đặc tả cập nhật Duck DNS](https://www.duckdns.org/spec.jsp).
2. Sao chép `Caddyfile.example` ở thư mục gói (hoặc `deploy/Caddyfile.example` trong mã nguồn) thành file cấu hình Caddy của bạn và thay `podcast.example.com` bằng hostname thật. Proxy chỉ trỏ tới `127.0.0.1:8401`.
3. Trong cấu hình Tube2Pod, đặt `PUBLIC_BASE_URL=https://<hostname-thật>` và khởi động lại Tube2Pod. Địa chỉ này được ưu tiên trước chia sẻ tích hợp và relay; khi đã đặt, Tube2Pod không mở listener chia sẻ tích hợp.
4. Trên router, chuyển tiếp TCP 80 và 443 tới máy chạy Caddy và cho phép chúng qua tường lửa. Nếu chuyển từ chia sẻ tích hợp sang Caddy, thay quy tắc cũ cho cổng 443. Không chuyển tiếp 8400, 8401, 8402 hay 8403 ra Internet. Giữ 8400, 8401 và 8402 trên loopback; 8403 chỉ dành cho ghép thiết bị trong mạng nội bộ.
5. Chạy Tube2Pod và Caddy thành hai tiến trình riêng. Ví dụ: `caddy run --config /đường/dẫn/Caddyfile --adapter caddyfile`. Với hostname thật, DNS đúng và cổng mở, Caddy tự cấp và gia hạn chứng chỉ; xem [Automatic HTTPS](https://caddyserver.com/docs/automatic-https). Giữ dữ liệu Caddy bền vững để duy trì chứng chỉ. Bạn vẫn quản trị trên máy chủ tại `http://localhost:8402` và ghép điện thoại qua mạng nội bộ như trước.

Từ 4G/5G hoặc mạng ngoài nhà, thử feed, ảnh bìa và phát hoặc tua MP3 như trên. Kiểm tra cấu hình Caddy hoặc localhost không chứng minh truy cập Internet thành công.

Khi đổi hostname, URL feed đã đăng ký có thể thay đổi. Chỉ thiết lập chuyển hướng từ địa chỉ cũ khi còn kiểm soát địa chỉ đó. Tube2Pod không tự đổi đường dẫn hay token của feed.
