# Cài Tube2Pod trên Windows

Tải `tube2pod-x86_64-pc-windows-msvc.exe` trong mục **Assets** của bản phát hành
mới nhất rồi chạy file cài đặt đó.

Bộ cài không cần quyền quản trị: chương trình vào `%LOCALAPPDATA%\Programs\Tube2Pod`,
dữ liệu vào `%LOCALAPPDATA%\Tube2Pod\data`.

## Kiểm tra chữ ký

Từ bản có chữ ký, hộp thoại cài đặt hiện tên nhà phát hành thay vì "Unknown
publisher". Kiểm tra thủ công:

1. Chuột phải file `.exe` → **Properties** → tab **Digital Signatures**.
2. Danh sách phải có một chữ ký hợp lệ của Tube2Pod.
3. Hoặc chạy trong PowerShell:

```powershell
Get-AuthenticodeSignature .\tube2pod-x86_64-pc-windows-msvc.exe | Format-List Status, SignerCertificate
```

`Status` phải là `Valid`. Nếu là `NotSigned`, bản đó chưa được ký — tải lại bản mới
nhất hoặc báo cho người phát hành.

## Nếu Windows Defender cách ly file

Defender đôi khi báo nhầm một bản mới vì file chưa có danh tiếng. Cách xử lý:

1. Mở **Windows Security** → **Virus & threat protection** → **Protection history**.
2. Chọn mục bị chặn → **Actions** → **Allow on device**.
3. Gửi file cho Microsoft tại <https://www.microsoft.com/en-us/wdsi/filesubmission>
   để họ sửa nhận diện sai.

Không tắt Defender và không thêm ổ đĩa vào danh sách loại trừ.

## Nếu SmartScreen cảnh báo

Khi file chưa tích luỹ đủ danh tiếng, SmartScreen có thể hiện "Windows protected
your PC". Bấm **More info** → **Run anyway** chỉ là biện pháp tạm; cảnh báo sẽ hết
khi bản phát hành có chữ ký và được tải đủ nhiều.

## Quy trình nội bộ mỗi bản phát hành

Gửi cả `tube2pod.exe` và bộ cài `.exe` đã ký lên
<https://www.microsoft.com/en-us/wdsi/filesubmission>, rồi ghi lại:

| Ngày | Phiên bản | File gửi | Kết quả |
| --- | --- | --- | --- |
|  |  |  |  |

## Bật ký số trong pipeline (việc của chủ repo)

1. Đăng ký dự án tại <https://signpath.org> (miễn phí cho dự án mã nguồn mở).
2. Cài SignPath GitHub App cho repo, tạo project và signing policy `release-signing`.
3. Thêm secret `SIGNPATH_API_TOKEN` và các biến `SIGNPATH_ORGANIZATION_ID`,
   `SIGNPATH_PROJECT_SLUG`.
4. Chạy workflow **Release** bằng tag `v*`. Nếu chưa cấu hình, workflow vẫn chạy
   nhưng ghi cảnh báo "unsigned".

Phương án dự phòng: đặt `WINDOWS_CERT_PFX` (base64 của file `.pfx`) và
`WINDOWS_CERT_PASSWORD`; workflow sẽ ký bằng `signtool` với timestamp.

## Gỡ cài đặt

- **Gỡ sạch:** trong Tube2Pod, vào **Cài đặt › Gỡ cài đặt**. Chương trình và toàn bộ dữ liệu Tube2Pod bị xoá; tệp riêng của bạn trong thư mục dữ liệu được giữ.
- **Cài đặt Windows › Ứng dụng › Tube2Pod › Gỡ:** trình gỡ hỏi "Xoá cả dữ liệu Tube2Pod?". Chọn **Không** (mặc định) để giữ dữ liệu cho lần cài sau.
