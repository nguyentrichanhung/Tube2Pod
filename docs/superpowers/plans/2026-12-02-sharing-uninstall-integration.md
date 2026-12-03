# Việc cần làm khi tích hợp Chia sẻ ra Internet và Gỡ cài đặt sạch

Phần nhắc dọn cấu hình mạng trong Task 4 của kế hoạch Chia sẻ ra Internet được
chuyển sang bước tích hợp với kế hoạch Gỡ cài đặt sạch. Nhánh Chia sẻ chưa có
`src/web/uninstall.rs`; không thêm trang gỡ cài đặt riêng trên nhánh này.

- [ ] Khi hai nhánh đã được tích hợp, dùng `state.sharing.status().enabled` trong
  `src/web/uninstall.rs` để hiện lời nhắc trước khi gỡ: “Nếu không còn chia sẻ
  podcast, hãy xoá quy tắc chuyển tiếp cổng TCP 443 trên router và xoá tên miền
  phụ đã dùng trong tài khoản Duck DNS.” Chỉ nhắc, không tự đổi router hay Duck DNS.
- [ ] Kiểm tra trang gỡ cài đặt có lời nhắc khi chia sẻ đang bật và không có khi
  đã tắt. Listener chia sẻ công khai vẫn phải trả 404 cho `/uninstall`.
