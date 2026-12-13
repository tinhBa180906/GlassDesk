# Hướng dẫn sử dụng GlassDesk v1.0.0

**GlassDesk** là trình quản lý màn hình nền (Desktop) phong cách **Liquid Glass** thuần Windows 11 (Rust + DirectX 12 + DirectComposition), giúp gom nhóm ứng dụng kiểu iOS và hiển thị 4 tiện ích gốc trực tiếp trên nền desktop với mức tiêu thụ CPU gần `0%` khi nhàn rỗi.

---

## 1. Yêu cầu hệ thống & Cài đặt

- **Hệ điều hành:** Windows 11 24H2 (x64) trở lên (tương thích Windows 10 / 11 23H2).
- **Đồ họa:** GPU hỗ trợ DirectX 12.

### Cách 1: Bản Portable ZIP (`GlassDesk-v1.0.0-win64-portable.zip`)
1. Giải nén tệp ZIP vào thư mục bất kỳ (ví dụ `D:\Apps\GlassDesk\`).
2. Chạy `glassdesk.exe`.
3. *(Tùy chọn)* Tạo một tệp trống tên `portable.flag` cùng thư mục với `glassdesk.exe` nếu bạn muốn toàn bộ cơ sở dữ liệu, cache icon và nhật ký nằm gọn trong thư mục `data\` bên cạnh.

### Cách 2: Bộ cài đặt Inno Setup (`GlassDesk-v1.0.0-win64-setup.exe`)
- Cài đặt cho từng người dùng vào `%LOCALAPPDATA%\Programs\GlassDesk` (**không yêu cầu quyền Admin / UAC**).
- Có tùy chọn tự khởi động cùng Windows (`HKCU\...\Run`) và tạo sẵn lối tắt khôi phục biểu tượng desktop trong Start Menu.

---

## 2. Khởi chạy lần đầu & Thao tác Desktop

- Khi mở lần đầu, GlassDesk tự tạo sẵn một không gian làm việc mẫu gồm các nhóm ứng dụng và 4 tiện ích để bạn trải nghiệm ngay.
- **Ẩn / hiện lớp phủ nhanh:** Nhấn phím tắt toàn cục **`Ctrl + Alt + G`** hoặc nhấn đúp / nhấp chuột trái vào biểu tượng GlassDesk ở khay hệ thống (System Tray).
- **Kéo thả ứng dụng (OLE Drag-and-Drop):** Kéo tệp `.exe`, `.lnk`, `.url`, thư mục hoặc ứng dụng Store từ Explorer/Desktop thả vào lưới GlassDesk.
- **Gom nhóm kiểu iOS (300ms Drag-to-Merge):** Kéo một biểu tượng ứng dụng đè vào tâm của biểu tượng khác và giữ khoảng `300ms` cho đến khi vòng sáng hợp nhất kích hoạt để tạo nhóm `2x2` (`ClassicFolder` hoặc `AppLibraryTile`).
- **Mở rộng nhóm & Tiếng Việt IME/UniKey:**
  - Nhấp vào nhóm để mở cửa sổ phân trang (`3x3` hoặc `4x4`), hỗ trợ lọc nhanh (**Quick Filter**) và tự đóng sau khi mở ứng dụng (`auto_collapse_on_launch`).
  - Nhấp chuột phải vào nhóm để đổi kiểu hiển thị (`ClassicFolder` / `AppLibraryTile`) hoặc chọn **Đổi tên nhóm** — hỗ trợ đầy đủ bộ gõ **Telex/VNI** tích hợp của Windows lẫn **UniKey / EVKey**.

---

## 3. Sử dụng 4 Tiện ích Gốc

1. **Đồng hồ & Giờ thế giới (`Clock`):** Hỗ trợ chế độ Số (`24h`/`12h`) hoặc Kim (`Analog`), ngày tháng tiếng Việt và nhiều múi giờ quốc tế tự tính DST.
2. **Lịch (`Calendar`):** Hiển thị lưới Tháng hoặc Tuần, sự kiện cục bộ và nhập lịch chỉ đọc từ tệp `.ics` (chuẩn RFC 5545).
3. **Ghi chú (`Notes`):** Hỗ trợ Markdown tiếng Việt, ghim nhiều thẻ ghi chú, và **nhấp trực tiếp vào ô kiểm (`- [ ]` / `- [x]`)** để đánh dấu hoàn thành — lưu tức thì xuống SQLite WAL.
4. **Thời tiết (`Weather`):** Lấy dữ liệu Open-Meteo qua kết nối HTTPS bảo mật của Windows (WinHTTP), hiển thị mô tả thời tiết tiếng Việt và dùng bộ đệm ngoại tuyến khi mất mạng. Nhấp chuột phải lên tiện ích để làm mới ngay hoặc đổi kích thước (`2x2`, `4x2`, `4x4`).

---

## 4. Tùy biến Liquid Glass & Cài đặt 3 thẻ

Mở **Cài đặt GlassDesk...** từ menu chuột phải trên biểu tượng khay hệ thống:
1. **Giao diện & Kính:** Chọn mẫu giao diện, điều chỉnh độ mờ (`BlurRadius`), độ trong suốt (`Opacity`), bo góc (`CornerRadius`), viền sáng (`SpecularIntensity`) và bật/tắt **Tương phản thích ứng WCAG AA** (`adaptive_contrast`).
2. **Hồ sơ & Bố cục:** Chuyển hồ sơ, bật/tắt **Khóa bố cục** (chặn di chuyển nhầm nhưng vẫn cho phép tích checklist và mở nhóm), chế độ thả vào ô trống, tự khởi động cùng Windows và tùy chọn **Ẩn biểu tượng desktop gốc**.
3. **Sao lưu & Hệ thống:** Xem thông tin phiên bản, tải lại hình nền & độ tương phản, hoặc quản lý sao lưu/khôi phục.

---

## 5. Sao lưu, Khôi phục & Vị trí dữ liệu

- **Vị trí dữ liệu mặc định (Standard mode):** `%LOCALAPPDATA%\GlassDesk\` (gồm `glassdesk.db`, bộ đệm icon, nhật ký và tệp đánh dấu khôi phục) cùng cấu hình tại `%APPDATA%\GlassDesk\`.
- **Sao lưu JSON nguyên tử:**
  ```powershell
  .\glassdesk.exe --export-backup D:\Backups\glassdesk_backup.json | Out-String
  ```
- **Khôi phục từ bản sao lưu:**
  ```powershell
  .\glassdesk.exe --import-backup D:\Backups\glassdesk_backup.json | Out-String
  ```
  Trước khi ghi đè SQLite WAL, GlassDesk kiểm tra tính hợp lệ của tệp JSON và tự động tạo bản chụp an toàn `pre-restore-*.json` trong thư mục sao lưu.

---

## 6. Ẩn biểu tượng desktop gốc & Khôi phục khẩn cấp

- Tính năng **Ẩn biểu tượng desktop gốc** (`SysListView32`) là tùy chọn mặc định **tắt**. Khi bật, GlassDesk bảo vệ trạng thái bằng 3 lớp: tự khôi phục khi thoát bình thường, tự khôi phục trong panic hook, và ghi tệp đánh dấu `native_icons_hidden.marker` để tự đồng bộ lại ở lần khởi động kế tiếp.
- Nếu máy tắt đột ngột hoặc tiến trình bị buộc dừng trong lúc đang ẩn biểu tượng desktop Windows, hãy chạy **`Restore-Desktop-Icons.cmd`** (trong gói Portable) hoặc lệnh:
  ```powershell
  .\glassdesk.exe --restore-desktop-icons | Out-String
  ```

---

## 7. Lưu ý dòng lệnh trên PowerShell & Khắc phục sự cố

- **Đọc kết quả CLI trên PowerShell:** Vì `glassdesk.exe` sử dụng GUI subsystem (`WINDOWS_GUI`) để không bật cửa sổ đen khi nhấp đúp từ Explorer, PowerShell mặc định không chờ in `stdout` trừ khi có pipe. Hãy thêm **`| Out-String`** sau lệnh (ví dụ: `.\glassdesk.exe --help | Out-String`).
- **Đổi hình nền Windows nhưng kính chưa cập nhật:** Nhấp chuột phải vào biểu tượng khay hệ thống và chọn **Tải lại hình nền & tương phản**.
- **Không thấy giao diện sau khi mở:** Nhấn `Ctrl + Alt + G` hoặc kiểm tra khay hệ thống (nếu chạy với `--minimized` hoặc đã ẩn lớp phủ).
