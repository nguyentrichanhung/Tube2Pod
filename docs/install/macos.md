# Cài Tube2Pod trên macOS

Gói `.pkg` cho macOS **chưa được ký và notarize**, nên macOS sẽ cảnh báo khi mở.
Đây là hành vi bình thường của Gatekeeper với ứng dụng chưa có chứng chỉ Apple, không
phải dấu hiệu file hỏng. Bạn vẫn cài được bằng các bước dưới.

## Mở gói cài đặt

1. Tải `Tube2Pod-<phiên bản>-Mac-Apple-Silicon.zip` (chip M1 trở lên) hoặc
   `Tube2Pod-<phiên bản>-Mac-Intel.zip` (chip Intel), giải nén.
2. Mở file `.pkg`. macOS hiện: *"Apple could not verify … is free of malware"*.
3. Mở **System Settings → Privacy & Security**, cuộn xuống mục vừa bị chặn, bấm
   **Open Anyway**.
4. Xác nhận bằng Touch ID hoặc mật khẩu, rồi bấm **Open** lần nữa.

Trên macOS 14 và cũ hơn, có thể chuột phải vào file `.pkg` → **Open** → **Open**.

## Nếu ứng dụng vẫn bị chặn sau khi cài

Mở Terminal và chạy:

```bash
xattr -dr com.apple.quarantine "/Applications/Tube2Pod.app"
open "/Applications/Tube2Pod.app"
```

## Điều cần biết

- Cảnh báo sẽ **lặp lại với mỗi bản cài mới**, vì mỗi bản là một file mới chưa có
  danh tiếng.
- Chỉ có notarize bằng Apple Developer Program mới bỏ được cảnh báo hoàn toàn; việc
  đó cần trả phí hằng năm nên chưa làm.
- Không dùng `spctl --master-disable`: lệnh đó tắt Gatekeeper cho toàn máy.
