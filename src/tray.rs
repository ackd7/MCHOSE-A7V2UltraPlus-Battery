//! Native Win32 4K 1:1 physical-pixel System Tray Icon (`Shell_NotifyIconW`)
//! and on-demand Native Frosted-Glass Context Menu popup window.

use std::ffi::c_void;
use std::sync::Once;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1PathGeometry, D2D1_CAP_STYLE_ROUND,
    D2D1_DASH_STYLE_SOLID, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory2, IDWriteTextLayout, IDWriteTextLayout1,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_GRID_FIT_MODE_ENABLED, DWRITE_PIXEL_GEOMETRY_FLAT,
    DWRITE_RENDERING_MODE_GDI_CLASSIC, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject,
    EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MonitorFromWindow, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_WARNING, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, FindWindowW,
    GetCursorPos, GetWindowLongPtrW, LoadCursorW, PostMessageW, RegisterClassW,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, HICON, IDC_ARROW, ICONINFO, SM_CXSMICON, SW_SHOW, WM_ACTIVATE, WM_CREATE,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::hid::battery::BatteryInfo;
use crate::logging::APP_NAME;
use crate::settings::is_taskbar_light_mode;
use crate::ui::d2d::{D2dEngine, RectF, TextAlign};
use crate::ui::tokens::{typography, NativePalette};

pub const WM_TRAY_ICON: u32 = 0x8000 + 20;
pub const WM_TRAY_COMMAND: u32 = 0x8000 + 21;

pub const TRAY_CMD_OPEN: usize = 1;
pub const TRAY_CMD_REFRESH: usize = 2;
pub const TRAY_CMD_EXIT: usize = 3;

const TRAY_UID: u32 = 1;

#[derive(Clone, PartialEq, Eq)]
struct IconCacheKey {
    percent: Option<i32>,
    charging: bool,
    light_taskbar: bool,
    pixel_size: i32,
}

pub struct TrayController {
    host_hwnd: HWND,
    current_icon: HICON,
    last_key: Option<IconCacheKey>,
    last_tip: String,
    added: bool,
}

impl TrayController {
    pub fn new(host_hwnd: HWND) -> Result<Self, String> {
        let light = is_taskbar_light_mode();
        let px = native_tray_pixel_size();
        let icon = render_tray_hicon(px, None, false, light)?;

        let mut ctrl = Self {
            host_hwnd,
            current_icon: icon,
            last_key: Some(IconCacheKey {
                percent: None,
                charging: false,
                light_taskbar: light,
                pixel_size: px,
            }),
            last_tip: APP_NAME.to_string(),
            added: false,
        };
        ctrl.add_or_modify(true);
        Ok(ctrl)
    }

    fn add_or_modify(&mut self, is_add: bool) {
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.host_hwnd,
                uID: TRAY_UID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY_ICON,
                hIcon: self.current_icon,
                ..Default::default()
            };
            copy_wide_trunc(&mut nid.szTip, &self.last_tip);
            let action = if is_add { NIM_ADD } else { NIM_MODIFY };
            if Shell_NotifyIconW(action, &nid).as_bool() && is_add {
                self.added = true;
            }
        }
    }

    /// Re-registers the icon when `explorer.exe` restarts (`TaskbarCreated` broadcast).
    pub fn re_add(&mut self) {
        self.last_key = None;
        self.add_or_modify(true);
    }

    pub fn refresh_theme_or_dpi(&mut self, info: &BatteryInfo, show_percent: bool) {
        self.update(info, show_percent);
    }

    pub fn update(&mut self, info: &BatteryInfo, show_percent: bool) {
        let has_reading = info.success && info.percent >= 0;
        let tip = if has_reading {
            let state_txt = if info.stale {
                "（休眠，上次读数）"
            } else if info.is_full() {
                "  已充满"
            } else if info.charging() {
                "  充电中"
            } else {
                "  放电中"
            };
            format!("{}  {}%{}", APP_NAME, info.percent, state_txt)
        } else {
            format!("{}（休眠 / 未连接）", APP_NAME)
        };

        let display_pct = if show_percent && has_reading && !info.stale {
            Some(info.percent.clamp(0, 100))
        } else {
            None
        };
        let charging = display_pct.is_some() && info.charging();
        let light_taskbar = is_taskbar_light_mode();
        let pixel_size = native_tray_pixel_size();

        let next_key = IconCacheKey {
            percent: display_pct,
            charging,
            light_taskbar,
            pixel_size,
        };

        let icon_changed = self.last_key.as_ref() != Some(&next_key);
        let tip_changed = self.last_tip != tip;

        if !icon_changed && !tip_changed {
            return;
        }

        if icon_changed {
            if let Ok(new_icon) =
                render_tray_hicon(pixel_size, display_pct, charging, light_taskbar)
            {
                let old = self.current_icon;
                self.current_icon = new_icon;
                self.last_key = Some(next_key);
                if !old.is_invalid() {
                    unsafe {
                        let _ = DestroyIcon(old);
                    }
                }
            }
        }
        self.last_tip = tip;
        self.add_or_modify(!self.added);
    }

    pub fn notify_low_battery(&self, percent: i32) {
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.host_hwnd,
                uID: TRAY_UID,
                uFlags: NIF_INFO,
                dwInfoFlags: NIIF_WARNING,
                ..Default::default()
            };
            copy_wide_trunc(&mut nid.szInfoTitle, "鼠标电量不足");
            copy_wide_trunc(
                &mut nid.szInfo,
                &format!("剩余 {percent}%，建议及时充电。"),
            );
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        unsafe {
            if self.added {
                let nid = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.host_hwnd,
                    uID: TRAY_UID,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                self.added = false;
            }
            if !self.current_icon.is_invalid() {
                let _ = DestroyIcon(self.current_icon);
            }
        }
    }
}

fn copy_wide_trunc(dst: &mut [u16], text: &str) {
    if dst.is_empty() {
        return;
    }
    let max_chars = dst.len() - 1;
    let mut n = 0;
    for ch in text.encode_utf16().take(max_chars) {
        dst[n] = ch;
        n += 1;
    }
    dst[n] = 0;
}

fn live_taskbar_dpi() -> u32 {
    unsafe {
        if let Ok(tray_hwnd) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !tray_hwnd.0.is_null() {
                let hmon = MonitorFromWindow(tray_hwnd, MONITOR_DEFAULTTOPRIMARY);
                let mut dpi_x = 0u32;
                let mut dpi_y = 0u32;
                if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
                    && dpi_x >= 96
                {
                    return dpi_x;
                }
            }
        }
        GetDpiForSystem().max(96)
    }
}

fn native_tray_pixel_size() -> i32 {
    unsafe {
        let dpi = live_taskbar_dpi();
        if dpi > 0 {
            let cx = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
            if cx >= 16 {
                return cx.clamp(16, 64);
            }
            return (((16.0 * (dpi as f32) / 96.0).round()) as i32).clamp(16, 64);
        }
        20
    }
}

fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (r as f32) / 255.0,
        g: (g as f32) / 255.0,
        b: (b as f32) / 255.0,
        a: 1.0,
    }
}

/// Renders the exact 4K 1:1 physical-pixel rounded-square transparent-border + large crisp
/// `Segoe UI` Bold battery digits + charging emerald lightning badge + `Zzz` sleep `HICON`.
fn render_tray_hicon(
    size: i32,
    percent: Option<i32>,
    charging: bool,
    light_taskbar: bool,
) -> Result<HICON, String> {
    let size = size.clamp(16, 64);
    let s = size as f32;

    unsafe {
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
            .map_err(|e| format!("Tray D2D: {e}"))?;
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
            .map_err(|e| format!("Tray DWrite: {e}"))?;

        let mem_dc = CreateCompatibleDC(None);
        if mem_dc.is_invalid() {
            return Err("CreateCompatibleDC 失败".into());
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size, // Top-down BGRA DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let Ok(dib): Result<HBITMAP, _> =
            CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        else {
            let _ = DeleteDC(mem_dc);
            return Err("CreateDIBSection 失败".into());
        };
        if dib.is_invalid() || bits_ptr.is_null() {
            if !dib.is_invalid() {
                let _ = DeleteObject(dib);
            }
            let _ = DeleteDC(mem_dc);
            return Err("DIBSection 无效".into());
        }

        let old_obj = SelectObject(mem_dc, dib);

        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };

        let draw_res: Result<(), String> = (|| {
            let dc_rt = d2d
                .CreateDCRenderTarget(&rt_props)
                .map_err(|e| format!("CreateDCRenderTarget: {e}"))?;
            let sub_rect = RECT {
                left: 0,
                top: 0,
                right: size,
                bottom: size,
            };
            dc_rt
                .BindDC(mem_dc, &sub_rect)
                .map_err(|e| format!("BindDC: {e}"))?;

            let stroke_style = d2d
                .CreateStrokeStyle(
                    &D2D1_STROKE_STYLE_PROPERTIES {
                        startCap: D2D1_CAP_STYLE_ROUND,
                        endCap: D2D1_CAP_STYLE_ROUND,
                        dashCap: D2D1_CAP_STYLE_ROUND,
                        lineJoin: D2D1_LINE_JOIN_ROUND,
                        miterLimit: 2.0,
                        dashStyle: D2D1_DASH_STYLE_SOLID,
                        dashOffset: 0.0,
                    },
                    None,
                )
                .ok();

            dc_rt.BeginDraw();
            dc_rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let border_col = match percent {
                None if light_taskbar => rgb(0x64, 0x74, 0x8B),
                None => rgb(0x94, 0xA3, 0xB8),
                Some(_) if charging => rgb(0x22, 0xC5, 0x5E),
                Some(p) if p >= 50 => {
                    // Warm Native amber on light/dark taskbars with high taskbar readability
                    if light_taskbar {
                        rgb(0xB4, 0x79, 0x1F)
                    } else {
                        rgb(0xE9, 0xB4, 0x5C)
                    }
                }
                Some(p) if p >= 20 => rgb(0xF5, 0x9E, 0x0B),
                Some(_) => rgb(0xEF, 0x44, 0x44),
            };

            let text_col = match percent {
                None => border_col,
                Some(_) if light_taskbar => rgb(0x11, 0x18, 0x27),
                Some(_) => rgb(0xFF, 0xFF, 0xFF),
            };

            // 1) 1:1 rounded-square transparent border
            // On 16–22px (2K 100%/125%), use a clean ~1.5–1.6px stroke flush to outer edge so
            // the frame reads solid without smearing, with comfortable inner breathing room.
            let compact = size <= 22;
            let (stroke_px, inset, corner_r) = if compact {
                let st = (s * 0.08).clamp(1.35, 1.6);
                (st, st * 0.5, (s * 0.16).round().clamp(2.0, 3.0))
            } else {
                let stroke = (s * 0.082).round().max(2.0);
                (stroke, stroke * 0.5 + 0.25, s * 0.15)
            };
            let frame = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: inset,
                    top: inset,
                    right: s - inset,
                    bottom: s - inset,
                },
                radiusX: corner_r,
                radiusY: corner_r,
            };
            if let Ok(border_brush) = dc_rt.CreateSolidColorBrush(&border_col, None) {
                dc_rt.DrawRoundedRectangle(
                    &frame,
                    &border_brush,
                    stroke_px,
                    stroke_style.as_ref(),
                );
            }

            // 2) Generous inner padding + visually centered bold digits / Zzz
            let inner_margin = if compact {
                stroke_px + 2.2
            } else {
                stroke_px + s * 0.145
            };
            let max_w = (s - inner_margin * 2.0).max(6.0);
            let max_h = (s - inner_margin * 2.0).max(6.0);

            let (label, target_h_ratio, tracking, shift_x, shift_y) = if let Some(pct) = percent {
                let p = pct.clamp(0, 100);
                let ratio = if compact {
                    if p >= 100 { 0.56 } else { 0.68 }
                } else if p >= 100 {
                    0.56
                } else {
                    0.72
                };
                let trk = if p >= 100 {
                    if compact { -0.45 } else { -0.55 }
                } else if compact {
                    -0.10
                } else {
                    -0.15
                };
                let sx = if charging { -s * 0.03 } else { 0.0 };
                let sy = if charging { s * 0.03 } else { 0.0 };
                (p.to_string(), ratio, trk, sx, sy)
            } else {
                ("Zzz".to_string(), if compact { 0.52 } else { 0.54 }, -0.40, 0.0, 0.0)
            };

            if compact {
                dc_rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                if let Ok(factory2) = windows::core::Interface::cast::<IDWriteFactory2>(&dwrite) {
                    if let Ok(params) = factory2.CreateCustomRenderingParams(
                        1.8,
                        0.5,
                        0.0,
                        0.0,
                        DWRITE_PIXEL_GEOMETRY_FLAT,
                        DWRITE_RENDERING_MODE_GDI_CLASSIC,
                        DWRITE_GRID_FIT_MODE_ENABLED,
                    ) {
                        let _ = dc_rt.SetTextRenderingParams(&params);
                    }
                }
            }

            if let Ok(text_brush) = dc_rt.CreateSolidColorBrush(&text_col, None) {
                draw_fitted_centered_glyphs(
                    &dc_rt,
                    &dwrite,
                    &label,
                    max_w,
                    max_h * target_h_ratio,
                    tracking,
                    s * 0.5 + shift_x,
                    s * 0.5 + shift_y,
                    compact,
                    &text_brush,
                );
            }

            let _ = dc_rt.EndDraw(None, None);

            // 3) Charging emerald badge with true transparent circular cutout at top-right
            if percent.is_some() && charging {
                let badge_r = if compact {
                    (s * 0.16).max(2.6)
                } else {
                    (s * 0.175).max(3.0)
                };
                let cut_r = badge_r + if compact { 0.75 } else { (s * 0.038).max(0.85) };
                let cx = s - badge_r - 0.3;
                let cy = badge_r + 0.3;

                // Clear circular isolation moat directly in the 32-bit BGRA pixel buffer
                let pixels =
                    std::slice::from_raw_parts_mut(bits_ptr.cast::<u32>(), (size * size) as usize);
                let cut_r2 = cut_r * cut_r;
                for py in 0..size {
                    for px_i in 0..size {
                        let dx = (px_i as f32 + 0.5) - cx;
                        let dy = (py as f32 + 0.5) - cy;
                        let d2 = dx * dx + dy * dy;
                        if d2 <= cut_r2 {
                            pixels[(py * size + px_i) as usize] = 0;
                        }
                    }
                }

                // Now draw the emerald badge + crisp lightning bolt onto the cleared corner
                dc_rt.BeginDraw();
                if let Ok(green_brush) =
                    dc_rt.CreateSolidColorBrush(&rgb(0x22, 0xC5, 0x5E), None)
                {
                    dc_rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: cx, y: cy },
                            radiusX: badge_r,
                            radiusY: badge_r,
                        },
                        &green_brush,
                    );
                }

                let bolt_col = if light_taskbar {
                    rgb(0xFF, 0xFF, 0xFF)
                } else {
                    rgb(0x0F, 0x17, 0x2A)
                };
                if let (Ok(bolt_brush), Ok(geom)) = (
                    dc_rt.CreateSolidColorBrush(&bolt_col, None),
                    d2d.CreatePathGeometry() as Result<ID2D1PathGeometry, _>,
                ) {
                    if let Ok(sink) = geom.Open() {
                        let r = badge_r * 0.68;
                        let pts = [
                            (cx + r * 0.15, cy - r * 0.95),
                            (cx - r * 0.55, cy + r * 0.08),
                            (cx - r * 0.02, cy + r * 0.08),
                            (cx - r * 0.18, cy + r * 0.95),
                            (cx + r * 0.58, cy - r * 0.08),
                            (cx + r * 0.04, cy - r * 0.08),
                        ];
                        sink.BeginFigure(
                            D2D_POINT_2F {
                                x: pts[0].0,
                                y: pts[0].1,
                            },
                            D2D1_FIGURE_BEGIN_FILLED,
                        );
                        for &(bx, by) in &pts[1..] {
                            sink.AddLine(D2D_POINT_2F { x: bx, y: by });
                        }
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        if sink.Close().is_ok() {
                            dc_rt.FillGeometry(&geom, &bolt_brush, None);
                        }
                    }
                }
                let _ = dc_rt.EndDraw(None, None);
            }

            Ok(())
        })();

        // Unpremultiply BGRA pixels for Win32 HICON alpha channel fidelity
        let pixels = std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), (size * size * 4) as usize);
        for chunk in pixels.chunks_exact_mut(4) {
            let a = chunk[3] as u32;
            if a > 0 && a < 255 {
                chunk[0] = (((chunk[0] as u32) * 255 + a / 2) / a).min(255) as u8;
                chunk[1] = (((chunk[1] as u32) * 255 + a / 2) / a).min(255) as u8;
                chunk[2] = (((chunk[2] as u32) * 255 + a / 2) / a).min(255) as u8;
            }
        }

        let mask_stride = (((size + 15) / 16) * 2) as usize;
        let mask_bits = vec![0u8; mask_stride * (size as usize)];
        let mask_bmp = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));

        SelectObject(mem_dc, old_obj);
        let _ = DeleteDC(mem_dc);

        if let Err(e) = draw_res {
            if !mask_bmp.is_invalid() {
                let _ = DeleteObject(mask_bmp);
            }
            let _ = DeleteObject(dib);
            return Err(e);
        }

        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: dib,
        };
        let hicon_res = CreateIconIndirect(&icon_info);

        if !mask_bmp.is_invalid() {
            let _ = DeleteObject(mask_bmp);
        }
        let _ = DeleteObject(dib);

        hicon_res.map_err(|e| format!("CreateIconIndirect 失败: {e}"))
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_fitted_centered_glyphs(
    rt: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    dwrite: &IDWriteFactory,
    text: &str,
    max_w: f32,
    max_h: f32,
    tracking: f32,
    center_x: f32,
    center_y: f32,
    pixel_snap: bool,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
) {
    unsafe {
        let wide: Vec<u16> = text.encode_utf16().collect();
        if wide.is_empty() {
            return;
        }
        let mut size_px = (max_h * 1.50).max(8.0);
        if pixel_snap {
            size_px = size_px.round();
        }
        let box_w = 128.0f32;
        let box_h = 128.0f32;

        let mut chosen: Option<(IDWriteTextLayout, f32, f32, f32, f32)> = None;
        while size_px >= 6.5 {
            if let Ok(fmt) = dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size_px,
                w!("en-US"),
            ) {
                let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let layout_res = if pixel_snap {
                    dwrite.CreateGdiCompatibleTextLayout(&wide, &fmt, box_w, box_h, 1.0, None, false)
                } else {
                    dwrite.CreateTextLayout(&wide, &fmt, box_w, box_h)
                };
                if let Ok(layout) = layout_res {
                    if let Ok(l1) =
                        windows::core::Interface::cast::<IDWriteTextLayout1>(&layout)
                    {
                        let _ = l1.SetCharacterSpacing(
                            0.0,
                            tracking,
                            0.0,
                            DWRITE_TEXT_RANGE {
                                startPosition: 0,
                                length: wide.len() as u32,
                            },
                        );
                    }

                    // Measure tight visual ink bounds via overhang metrics
                    let mut tm = DWRITE_TEXT_METRICS::default();
                    if let (Ok(oh), Ok(())) = (layout.GetOverhangMetrics(), layout.GetMetrics(&mut tm))
                    {
                        let ink_left = -oh.left;
                        let ink_right = box_w + oh.right;
                        let ink_top = -oh.top;
                        let ink_bottom = box_h + oh.bottom;
                        let ink_w = (ink_right - ink_left).max(0.5);
                        // Digits cap-height sits tightly inside ~0.72 of layout height
                        let approx_cap_h = (size_px * 0.72).min(ink_bottom - ink_top);
                        let cap_top = tm.top + (tm.height - approx_cap_h) * 0.52;

                        if ink_w <= max_w && approx_cap_h <= max_h {
                            chosen = Some((layout, ink_left, cap_top, ink_w, approx_cap_h));
                            break;
                        }
                    }
                }
            }
            size_px -= 0.5;
        }

        if let Some((layout, ink_left, cap_top, ink_w, cap_h)) = chosen {
            let mut draw_x = center_x - (ink_left + ink_w * 0.5);
            let mut draw_y = center_y - (cap_top + cap_h * 0.5);
            if pixel_snap {
                draw_x = draw_x.round();
                draw_y = draw_y.round();
            }
            rt.DrawTextLayout(
                D2D_POINT_2F {
                    x: draw_x,
                    y: draw_y,
                },
                &layout,
                brush,
                Default::default(),
            );
        }
    }
}

// ---------------- On-Demand Native Glass Tray Context Menu Popup ----------------

const MENU_CLASS: windows::core::PCWSTR = w!("MchoseA7V2NativeTrayMenu");
const MENU_W_PT: f32 = 204.0;
const MENU_H_PT: f32 = 176.0;

struct TrayMenuPopupState {
    host_hwnd: HWND,
    is_dark: bool,
    summary: String,
    hovered_idx: Option<usize>,
    engine: D2dEngine,
}

static REGISTER_MENU_CLASS: Once = Once::new();

pub fn show_popup_menu(host_hwnd: HWND, info: &BatteryInfo, is_dark: bool) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        REGISTER_MENU_CLASS.call_once(|| {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(tray_menu_wndproc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: MENU_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        });

        let Ok(engine) = D2dEngine::new() else {
            return;
        };

        let ok = info.success && info.percent >= 0;
        let sleeping = info.stale || !info.success;
        let summary = if sleeping && ok {
            format!("电量 {}% · 休眠中", info.percent)
        } else if sleeping {
            "设备休眠 / 未连接".to_string()
        } else if info.is_full() {
            format!("电量 {}% · 已充满", info.percent)
        } else if info.charging() {
            format!("电量 {}% · 充电中", info.percent)
        } else {
            format!("电量 {}% · 放电中", info.percent)
        };

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(hmon, &mut mi);
        let dpi = GetDpiForSystem().max(96) as f32;
        let scale = dpi / 96.0;
        let pw = (MENU_W_PT * scale).round() as i32;
        let ph = (MENU_H_PT * scale).round() as i32;

        let work = mi.rcWork;
        let x = pt.x.clamp(work.left + 6, (work.right - pw - 6).max(work.left));
        let y = (pt.y - ph - (8.0 * scale) as i32)
            .clamp(work.top + 6, (work.bottom - ph - 6).max(work.top));

        let state = Box::new(TrayMenuPopupState {
            host_hwnd,
            is_dark,
            summary,
            hovered_idx: None,
            engine,
        });
        let state_ptr = Box::into_raw(state);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            MENU_CLASS,
            w!(""),
            WS_POPUP,
            x,
            y,
            pw,
            ph,
            host_hwnd,
            None,
            hinst,
            Some(state_ptr.cast()),
        ) else {
            let _ = Box::from_raw(state_ptr);
            return;
        };

        let corner_pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const _ as *const c_void,
            std::mem::size_of_val(&corner_pref) as u32,
        );

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

fn menu_item_rects(w: f32) -> [RectF; 3] {
    [
        RectF::new(8.0, 44.0, w - 16.0, 38.0),
        RectF::new(8.0, 84.0, w - 16.0, 38.0),
        RectF::new(8.0, 130.0, w - 16.0, 38.0),
    ]
}

unsafe extern "system" fn tray_menu_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_CREATE => {
            let _ = COLORREF(0);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) as u16;
            if active == 0 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayMenuPopupState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let scale = dpi / 96.0;
                let lx = ((lparam.0 & 0xFFFF) as i16 as f32) / scale;
                let ly = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / scale;
                let rects = menu_item_rects(MENU_W_PT);
                let hit = rects.iter().position(|r| r.contains(lx, ly));
                if hit != st.hovered_idx {
                    st.hovered_idx = hit;
                    if hit.is_some() {
                        SetCapture(hwnd);
                    } else {
                        let _ = ReleaseCapture();
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayMenuPopupState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let scale = dpi / 96.0;
                let lx = ((lparam.0 & 0xFFFF) as i16 as f32) / scale;
                let ly = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / scale;
                let rects = menu_item_rects(MENU_W_PT);
                if let Some(idx) = rects.iter().position(|r| r.contains(lx, ly)) {
                    let cmd = match idx {
                        0 => TRAY_CMD_OPEN,
                        1 => TRAY_CMD_REFRESH,
                        _ => TRAY_CMD_EXIT,
                    };
                    let _ = PostMessageW(st.host_hwnd, WM_TRAY_COMMAND, WPARAM(cmd), LPARAM(0));
                }
            }
            let _ = ReleaseCapture();
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayMenuPopupState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let dpi = GetDpiForWindow(hwnd).max(96) as f32;
                let pal = NativePalette::for_dark(st.is_dark);
                let summary = st.summary.clone();
                let hovered = st.hovered_idx;
                if let Ok(rt_hwnd) = st.engine.ensure_target(hwnd, dpi) {
                    let rt = rt_hwnd.clone();
                    rt.BeginDraw();
                    st.engine
                        .draw_atmosphere(&rt, &pal, MENU_W_PT, MENU_H_PT, false);
                    st.engine.draw_glass_surface(
                        &rt,
                        &pal,
                        RectF::new(1.0, 1.0, MENU_W_PT - 2.0, MENU_H_PT - 2.0),
                        crate::ui::tokens::radius::TILE,
                        false,
                        0.94,
                    );

                    st.engine.draw_text(
                        &rt,
                        &summary,
                        typography::STAMP_LABEL,
                        pal.ink_2,
                        RectF::new(16.0, 10.0, MENU_W_PT - 32.0, 24.0),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    st.engine
                        .draw_hairline(&rt, &pal, 14.0, 39.0, MENU_W_PT - 14.0);

                    let labels = [
                        ("打开面板", false),
                        ("立即刷新", false),
                        ("退出程序", true),
                    ];
                    let rects = menu_item_rects(MENU_W_PT);
                    for (i, &(label, danger)) in labels.iter().enumerate() {
                        let r = rects[i];
                        if hovered == Some(i) {
                            let hover_col = if danger {
                                pal.error.with_alpha(0.14)
                            } else {
                                pal.well
                            };
                            st.engine.draw_solid_rounded(
                                &rt,
                                r,
                                crate::ui::tokens::radius::RIBBON,
                                hover_col,
                            );
                        }
                        let txt_col = if danger { pal.error } else { pal.ink };
                        let tok = if hovered == Some(i) {
                            typography::ROW_TITLE_STRONG
                        } else {
                            typography::ROW_TITLE
                        };
                        st.engine.draw_text(
                            &rt,
                            label,
                            tok,
                            txt_col,
                            RectF::new(r.x + 12.0, r.y, r.w - 24.0, r.h),
                            TextAlign::Left,
                            true,
                            false,
                        );
                    }
                    st.engine
                        .draw_hairline(&rt, &pal, 14.0, 126.0, MENU_W_PT - 14.0);

                    let _ = rt.EndDraw(None, None);
                }
            }
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayMenuPopupState;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = Box::from_raw(ptr);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
