# RustCam VMS v1.0.0

Phần mềm **Xem & Quản Lí Camera Đa Hãng** viết hoàn toàn bằng **Rust + Native Win32/GDI**, đóng gói thành **1 file `.exe` độc lập (~1.2 MB)** không cần cài đặt, không cần FFmpeg/VLC/OpenGL/VC++ Redist, tương thích từ **Windows 7 SP1 (32-bit/64-bit) đến Windows 11**.

---

## 1. Điểm nổi bật

- **1 file `.exe` duy nhất, siêu nhẹ**: RAM ~32–35 MB khi chờ, hỗ trợ không gian bộ nhớ 4 GB (`/LARGEADDRESSAWARE`), tái sử dụng buffer giải mã & GDI Backbuffer, hạ mẫu `NV12 → BGRA` thông minh theo kích thước ô lưới và chỉ vẽ lại những ô có hình mới.
- **Bảo mật mật khẩu cục bộ & di động**: mã hóa mật khẩu bằng **ChaCha20-HMAC-SHA256** (`enc1:...`, copy được giữa các máy Windows 7–11); tự nâng cấp từ file `dpapi:...` cũ; hỗ trợ tùy chọn không lưu mật khẩu (hỏi lại mỗi lần mở).
- **Nhẹ tải cho môi trường dùng chung đầu ghi**: ưu tiên Sub-stream (SD) ở lưới nhiều ô (tự gợi ý link Sub-stream cho cả camera RTSP rời), tái sử dụng kết nối HTTP Keep-Alive, tự `TEARDOWN` luồng khuất, cache xác thực HTTP/RTSP Digest, giãn cách bắt tay theo hãng, giãn chu kỳ poll `35s` kèm backoff, tự tạm ngắt luồng sau 60s thu nhỏ xuống Taskbar.
- **Tự động lưu & khôi phục phiên xem**: lưu kích thước lưới, đúng từng ô camera, chất lượng luồng, chế độ tiết kiệm CPU và trạng thái phóng to cửa sổ. Khi mở lại, giữ nguyên y hệt và **chỉ tự thay** ô có đầu ghi tắt hoặc kênh offline.
- **Tự bật xem khi mở máy**: tùy chọn checkbox **Tự bật xem khi mở máy** đăng ký khởi động cùng Windows 7–11 qua `HKCU\...\Run` (không cần quyền Admin), tự cập nhật lại đường dẫn nếu di chuyển thư mục app, tự đợi mạng LAN và khôi phục/phát lưới camera ngay khi vào màn hình.
- **Xác nhận an toàn**: mọi thao tác sửa, xóa, ghi tên/OSD lên đầu ghi hoặc dừng ô đang ghi hình MP4 đều hỏi xác nhận trước.
- **Chống mở trùng cửa sổ (Single-Instance)**: mở lại app khi đang chạy sẽ tự đưa cửa sổ cũ lên trước.

---

## 2. Hãng & chuẩn giao thức hỗ trợ

| Giao thức / Hãng | Xem trực tiếp (H.264) | Đồng bộ kênh | Trạng thái & HDD | Đổi tên / OSD | Xem lại (Playback) | Trần luồng mặc định / cứng |
|---|:---:|:---:|:---:|:---:|:---:|:---:|
| **Hikvision / HiLook / Epcom (`HikvisionIsapi`)** | Có | Có (Analog + IP) | Có | Có (Analog) | Có (RTSP + Timeline 24h) | `16` / tối đa `24` |
| **Dahua / KBVision / Amcrest (`DahuaCgi`)** | Có | Có | Có | Có | Có (RTSP + Timeline 24h) | `16` / tối đa `24` |
| **TVT / SuperLive (`TvtNvms9000`)** | Có | Có | Có | Có | Tra ngày ghi (xem qua Web) | `6` / tối đa `8` |
| **ONVIF Quốc tế (`Onvif` Profile S/G)** | Có | Có (tự gom Main/Sub) | Cơ bản | Chỉnh qua Web | Profile G (nếu hỗ trợ) | `12` / tối đa `16` |
| **Camera IP RTSP lẻ (`+ Camera RTSP`)** | Có | Thêm thủ công | - | - | - | Theo cấu hình PC |

> **Lưu ý:** Hỗ trợ **H.264** gốc trên mọi bản Windows 7 SP1–11. Với camera **H.265 / HEVC**, app hỗ trợ xem trực tiếp, xem lại, chụp ảnh PNG & **ghi hình MP4 trực tiếp (`hvc1`, hỗ trợ file > 4 GB `co64`)** trên **Windows 10/11** khi máy đã cài **HEVC Video Extensions** từ Microsoft Store (Windows 7 không tích hợp sẵn giải mã H.265).

---

## 3. Hướng dẫn sử dụng (Người dùng cuối)

### Xem trực tiếp
- Chọn lọc theo **Đầu ghi / Nhóm**, tìm kiếm theo tên camera.
- Chế độ **Chất lượng luồng** mặc định `Tự động (Auto)`: dùng **Main-stream (HD)** ở `1×1` và `2×2` (trên máy cấu hình khá, tắt Tiết kiệm CPU); tự chuyển về **Sub-stream (SD)** trên máy yếu hoặc lưới `≥ 3×3`. Hỗ trợ **DPI Aware** sắc nét 1:1 trên màn hình 125%/150% và nội suy làm mịn `HALFTONE` theo cấu hình máy.
- Nút lưới tự đo tối ưu theo màn hình và cấu hình máy (nằm gọn trên 1 hàng cùng `1×1`, `2×2`, `3×3`, `4×4`).
- Hỗ trợ **Chụp ảnh PNG** và **Ghi hình MP4** trực tiếp từng ô.

### Xem lại
- Chọn đầu ghi, kênh, ngày (`YYYY-MM-DD`) → nhấn **Tìm bản ghi**.
- Bấm trực tiếp vào đoạn ghi hoặc nhấp trên **thanh Timeline 24h** để phát/tua.
- Hỗ trợ tạm dừng, `-30s`/`+30s`, tốc độ `0.5×–4×`, chụp ảnh, và cắt lưu đoạn MP4. Tự động dừng xem lại khi chuyển tab hoặc bật toàn màn hình.

### Phím tắt & Thao tác nhanh
| Phím / Thao tác | Chức năng |
|---|---|
| `F1` | Mở hộp thoại **Thông tin & Hướng dẫn sử dụng** (kèm chẩn đoán máy & đường dẫn file) |
| `F5` | Đồng bộ / làm mới lại danh sách đầu ghi |
| `F11` | Bật / tắt **Toàn màn hình** (chỉ hiển thị lưới camera) |
| `ESC` | Thoát chế độ Toàn màn hình |
| `Di chuột / Chuột phải` | Ở Toàn màn hình: hiện nút nổi **✕ Thoát toàn màn hình** ở cạnh trên hoặc mở menu chuột phải (Thoát, Phóng to, HD/SD, Chụp ảnh, Ghi hình, Đóng ô) |
| `Nhấp đúp ô video` | Phóng to 1 kênh Full HD / Thu nhỏ về lưới cũ |

---

## 4. Triển khai & Cấu hình cho IT

### File cấu hình `cameras_config.json`
- Nằm cùng thư mục với `camera-app.exe`.
- Bản `.exe` **không nhúng sẵn IP hay mật khẩu riêng** — có thể chép sang bất kỳ máy nào sử dụng ngay.
- Mục `_huong_dan_it` ngay đầu file chứa hướng dẫn tiếng Việt đầy đủ và **ví dụ mẫu** cho cả 4 giao thức (`192.168.1.100..103`) cùng camera RTSP rời.
- **Mã hóa mật khẩu:** khi `remember_password = true`, IT có thể điền mật khẩu thường vào `"password"`; lần mở app tiếp theo sẽ tự mã hóa thành `"enc1:..."` (di động, copy được giữa các máy Windows). File cũ dùng `"dpapi:..."` sẽ tự nâng cấp sang `"enc1:..."` khi mở lại trên máy gốc.
- App tự bỏ qua UTF-8 BOM nếu IT sửa file bằng Notepad trên Windows.

### Truy cập từ xa ngoài mạng LAN (Khuyến nghị)
- Ứng dụng không dùng Cloud P2P đóng kín của từng hãng để giữ gọn nhẹ và bảo mật.
- Để xem từ xa an toàn nhất: bật **VPN** về router công ty (OpenVPN / L2TP / Tailscale / ZeroTier) để kết nối trực tiếp vào dải IP nội bộ của đầu ghi, hoặc dùng **tên miền DDNS + cổng HTTP/RTSP**.

### Khắc phục sự cố
- File log lỗi bất ngờ (nếu có): `camera_app_crash.log` cùng thư mục với `camera-app.exe`.
- Thư mục mặc định: `snapshots/` (ảnh PNG) và `recordings/` (video MP4).

---

## 5. Build từ mã nguồn

Yêu cầu **Rust `1.77.2`** với target **`i686-pc-windows-msvc`** (đảm bảo chạy được trên Windows 7 SP1 32-bit/64-bit) và Windows SDK (`rc.exe` để nhúng Icon, Manifest, VersionInfo):

```powershell
# Chạy unit tests
cargo +1.77.2 test --lib --release --target i686-pc-windows-msvc

# Build release (32-bit CRT static, tối ưu dung lượng)
cargo +1.77.2 build --release --target i686-pc-windows-msvc
```

File đầu ra: `target\i686-pc-windows-msvc\release\camera-app.exe`.
