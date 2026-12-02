# Chia sẻ podcast ra Internet — cập nhật giao diện Task 1 → Task 3

Phần này thay thế khai báo `CertEvent` và kỳ vọng khởi động lại ở Task 1,
cũng như quy tắc cập nhật `sharing_verified_at` ở Task 3, trong kế hoạch
`2026-12-02-builtin-internet-sharing.md`. Các yêu cầu khác giữ nguyên.

## Task 1: sự kiện chứng chỉ

```rust
pub enum CertEvent {
    Issued { not_after: i64, fresh_validation: bool },
    Restored { not_after: i64 },
    Failed { kind: CertFailure },
}
```

- `Issued { fresh_validation: true, .. }`: đã cấp chứng chỉ mới và listener
  đã phục vụ thử thách TLS-ALPN-01 cho lần cấp này.
- `Issued { fresh_validation: false, .. }`: đã cấp chứng chỉ mới nhưng listener
  không thấy thử thách mới. ACME có thể dùng lại kết quả xác minh trước đó.
- `Restored`: đã nạp chứng chỉ đã lưu, không phải một lần cấp mới.

Test Pebble chờ `Issued` với `fresh_validation: true` ở lần cấp đầu;
lần chạy lại chờ `Restored` trong 2 giây, kiểm tra cùng chứng chỉ và không có đơn
mới. Lần thứ ba giữ tài khoản nhưng xoá chứng chỉ đã lưu; khi ACME dùng lại kết
quả xác minh, test chờ `Issued` với `fresh_validation: false`. Cả ba lần đều phục
vụ `/healthz` qua HTTPS.

## Bàn giao Task 3: trạng thái xác minh

- Chỉ ghi thời điểm mới vào `sharing_verified_at` khi nhận
  `Issued { fresh_validation: true, .. }`.
- Với `Restored` hoặc `Issued { fresh_validation: false, .. }`, dùng `not_after`
  của sự kiện và giữ nguyên `sharing_verified_at` đã lưu cho cùng tên miền.
  Nếu chưa có thời điểm xác minh, không chuyển sang `Verified`.
- Đặt lại bộ đếm lỗi và thời điểm thử lại khi `Issued` (kể cả khi dùng lại kết
  quả xác minh). `Restored` không phải lần cấp thành công mới nên không xoá thời
  hạn thử lại đã lưu.
- Khi kiểm tra khởi động lại, xác nhận `Verified.at` vẫn bằng giá trị đã lưu
  và chỉ hạn chứng chỉ được cập nhật từ `Restored`. Kiểm tra cả hai trường hợp
  `fresh_validation: false` (không ghi thời điểm mới) và `true` (ghi thời điểm mới).
