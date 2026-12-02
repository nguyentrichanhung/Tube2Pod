# Kiểm chứng chia sẻ ra Internet trước khi hợp nhất

**Trạng thái: Chưa chạy.** Chủ dự án thực hiện cùng người có quyền quản lý
mạng và tên miền. Không hợp nhất cho đến khi có bằng chứng và chủ dự án duyệt.
Thử staging trước, sau đó mới thử production. Ghi thời điểm xác minh mới
cho từng lượt; thời điểm đã lưu từ lượt trước không được tính. Kết quả với
Pebble, localhost hoặc mạng nội bộ không thay cho lần kiểm chứng này.

| Hạng mục | Bằng chứng cần ghi | Kết quả |
| --- | --- | --- |
| Let's Encrypt staging | Kết quả cấp chứng chỉ thử nghiệm và thời điểm trang hiện “Đã xác minh từ Internet” | Chưa chạy |
| Let's Encrypt production | Kết quả cấp chứng chỉ thật và thời điểm trang hiện “Đã xác minh từ Internet” | Chưa chạy |
| 4G/5G, tắt Wi-Fi | Mở feed và ảnh bìa, phát một tệp MP3 bằng địa chỉ HTTPS dùng chứng chỉ thật | Chưa chạy |
| Apple Podcasts | Thêm feed và phát một tập | Chưa chạy |
| Pocket Casts | Thêm feed và phát một tập | Chưa chạy |

Ghi ngày, giờ, kết quả và ảnh đã che thông tin riêng tư. Không ghi token
Duck DNS, khoá riêng hay URL feed chứa token vào biên bản hoặc ảnh chia sẻ.
