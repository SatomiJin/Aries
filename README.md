# Aries

Trình duyệt cá nhân nhẹ cho Windows: giao diện Win32 viết bằng Rust, hiển thị trang bằng WebView2, chặn quảng cáo bằng `adblock` (engine của Brave).

## Cài đặt

1. Tải `Aries.exe` ở [trang phát hành](https://github.com/SatomiJin/Aries/releases/latest).
2. Chép vào một thư mục riêng mà bạn có quyền ghi, ví dụ `%LOCALAPPDATA%\Aries`. Đừng chạy thẳng trong Downloads: đăng nhập, dấu trang và mật khẩu được lưu ở thư mục `data` ngay cạnh file exe.
3. Mở `Aries.exe`. Windows có thể báo "Windows protected your PC" vì file chưa có chữ ký số. Chỉ bấm **More info → Run anyway** với file tải từ trang phát hành ở trên.
4. Vào **Cài đặt → Khởi động → Cài** để có Aries trong Start và chọn làm trình duyệt mặc định được.

Cần Windows 10/11 64-bit và WebView2 (Windows 11 có sẵn; Windows 10 thiếu thì tải từ [Microsoft](https://developer.microsoft.com/microsoft-edge/webview2/)).

**Cập nhật:** Aries tự lấy bản mới sau vài giờ và dùng từ lần mở kế tiếp. Muốn có ngay thì vào **Cài đặt → Giới thiệu → Kiểm tra**. Bản trước được giữ lại thành `Aries.previous.exe`.

**Extension:** vào **Cài đặt → Extension → Chọn thư mục** rồi trỏ tới thư mục có `manifest.json`. Aries chạy extension ngay tại thư mục đó, nên sửa code xong chỉ cần bấm **Nạp lại**.

## Phát hành bản mới

```powershell
.\tools\release.ps1 patch -Message "sửa lỗi kéo tab"   # hoặc minor, major
```

Lệnh này tăng số phiên bản, commit mọi thay đổi, gắn tag và push. GitHub Actions chạy test, build rồi đăng `Aries.exe` lên trang phát hành; máy của mọi người tự cập nhật.

## Mã nguồn

- `src/main.rs`: cửa sổ, tab, phím tắt, ngủ/đóng tab nền, canh tiến trình GPU
- `src/glass.rs`: nền cực quang, lớp kính, hai giọt "Cậu & Tớ"
- `src/pop.rs`: menu kiểu kính, nút bật tắt quyền và cookie ở thanh địa chỉ, danh sách dấu trang, gợi ý tài khoản dưới ô đăng nhập
- `src/shield.rs`: chặn quảng cáo
- `src/page.js`: script chạy trong trang: ẩn quảng cáo, nhận ra ô đăng nhập
- `src/ext.rs`, `src/popup.js`: extension nạp từ thư mục (thêm, bật tắt, nạp lại, gỡ); popup mở thành tab và được chỉ đúng trang bạn vừa xem
- `src/perm.rs`: quyền của trang web (camera, micro, thông báo, vị trí, bộ nhớ tạm) và cookie
- `src/vault.rs`: kho mật khẩu, mã hoá bằng DPAPI (chỉ mở được bằng tài khoản Windows này); nhập từ CSV
- `src/brave.rs`: kéo dấu trang và lịch sử từ Brave (chỉ đọc, không đụng kho mật khẩu của Brave)
- `src/install.rs`: đăng ký với Windows; chạy `Aries.exe --install` hoặc `--uninstall`, hay bấm trong Cài đặt
- `src/update.rs`: tự cập nhật từ GitHub Releases (kiểm SHA-256)
- `src/tor.rs`: tải (kiểm hash) và chạy Tor cho cửa sổ ẩn danh; đổi phiên bản thì kiểm chữ ký rồi sửa `URL`, `HASH`, `VERSION`
- `src/cfg.rs`, `src/settings.html`: cài đặt và trang `aries://settings`
- `tools/build-resources.mjs`: tạo lại `assets/ubo-resources.json` từ mã nguồn uBlock Origin

Build: `cargo build --release`.

## Giấy phép

[GPL-3.0](LICENSE). `assets/ubo-resources.json` lấy từ [uBlock Origin](https://github.com/gorhill/uBlock) 1.78.2 (GPLv3).
