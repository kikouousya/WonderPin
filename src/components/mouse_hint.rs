// File: src/components/mouse_hint.rs

use std::sync::{Mutex, OnceLock};
use std::io;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    CreateFontW, SetBkMode, SetTextColor, DrawTextW,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, TRANSPARENT,
    FW_BOLD, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY,
    VARIABLE_PITCH, FF_SWISS, DT_CENTER, DT_VCENTER, DT_SINGLELINE,
    DEFAULT_CHARSET, // 新增：直接使用枚举敞开类
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP, WS_VISIBLE, WS_EX_NOACTIVATE, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::PCWSTR;

use crate::sticker::sticker_view::{present_layered, to_wide};

static HINT_HWND: OnceLock<Mutex<Option<isize>>> = OnceLock::new();

fn hint_hwnd() -> &'static Mutex<Option<isize>> {
    HINT_HWND.get_or_init(|| Mutex::new(None))
}

const CLASS_NAME: &str = "WonderPinMouseHintWindow";

unsafe extern "system" fn hint_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub fn register_class() -> io::Result<()> {
    unsafe {
        let class_name = to_wide(CLASS_NAME);
        let class = WNDCLASSW {
            lpszClassName: PCWSTR(class_name.as_ptr()),
            lpfnWndProc: Some(hint_wndproc),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            // Ignore error if already registered
        }
    }
    Ok(())
}

fn render_text_to_bgra(bgra: &mut [u8], w: usize, h: usize, text: &str) {
    if text.is_empty() {
        return;
    }

    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: 0 - (h as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).unwrap();

        let old_bmp = SelectObject(dc, dib.into());
        let byte_count = w * h * 4;
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits_ptr as *mut u8, byte_count);

        let font_name = to_wide("Microsoft YaHei");
        let font = CreateFontW(
            19,
            0, 0, 0,
            FW_BOLD.0 as i32,
            0, 0, 0, // italic, underline, strikeout
            // 修改点：去掉了强制投射，充分利用 Rust 绑定的预设类型
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (VARIABLE_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(font_name.as_ptr()),
        );

        let old_font = SelectObject(dc, font.into());

        // 修改点：TRANSPARENT 已经是强类型了
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00FFFFFF)); // White text

        let mut w_text = to_wide(text);
        let mut rect = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };

        // 修改点：直接去掉旧的 -1，参数对齐为 4 个
        let _ = DrawTextW(
            dc,
            &mut w_text, // 内部自动拿到了 slice len
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        // Map drawing back to BGRA buffer, fixing the Alpha channel destroyed by GDI
        let bits_slice = std::slice::from_raw_parts(bits_ptr as *mut u8, byte_count);
        for i in (0..byte_count).step_by(4) {
            let b = bits_slice[i];
            let g = bits_slice[i + 1];
            let r = bits_slice[i + 2];

            // Text color is white, detect drawn pixels
            if r > 150 && g > 150 && b > 150 {
                // Ensure text stands out fully opaque
                bgra[i] = b;
                bgra[i + 1] = g;
                bgra[i + 2] = r;
                bgra[i + 3] = 255;
            }
        }

        SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
        SelectObject(dc, old_bmp);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(dc);
    }
}

/// Show a small tool-tip-like overlay text near the cursor.
pub fn show(cursor: POINT, hint: &str) {
    let text_len = hint.chars().count() as i32;
    let hint_w: i32 = (text_len * 15).max(48) + 16;
    let hint_h: i32 = 28;
    let hw = hint_w as usize;
    let hh = hint_h as usize;

    let mut bgra = vec![0u8; hw * hh * 4];
    let bg_a: u8 = 200;
    let corner = 5usize;
    for y in 0..hh {
        for x in 0..hw {
            // Drop corners for a rounded background effect
            // Fix: 为了避免usize越界减法的隐患（Rust防弹保护），改成了 saturating_sub
            let in_corner = (x < corner && y < corner && (corner.saturating_sub(x)) + (corner.saturating_sub(y)) > corner + 1)
                || (x >= hw - corner && y < corner && (x.saturating_sub(hw.saturating_sub(corner).saturating_sub(1))) + (corner.saturating_sub(y)) > corner + 1)
                || (x < corner && y >= hh - corner && (corner.saturating_sub(x)) + (y.saturating_sub(hh.saturating_sub(corner).saturating_sub(1))) > corner + 1)
                || (x >= hw - corner && y >= hh - corner && (x.saturating_sub(hw.saturating_sub(corner).saturating_sub(1))) + (y.saturating_sub(hh.saturating_sub(corner).saturating_sub(1))) > corner + 1);
            if in_corner {
                continue;
            }
            let i = (y * hw + x) * 4;
            bgra[i]     = (30u16 * bg_a as u16 / 255) as u8;   // Blue
            bgra[i + 1] = (30u16 * bg_a as u16 / 255) as u8;   // Green
            bgra[i + 2] = (30u16 * bg_a as u16 / 255) as u8;   // Red
            bgra[i + 3] = bg_a;                                // Alpha
        }
    }

    render_text_to_bgra(&mut bgra, hw, hh, hint);

    let offset_x = cursor.x - hint_w / 2;
    let offset_y = cursor.y - hint_h - 18;

    unsafe {
        let mut existing = hint_hwnd().lock().ok();
        if let Some(ref guard) = existing {
            if let Some(key) = **guard {
                let h = HWND(key as *mut _);
                let _ = present_layered(h, offset_x, offset_y, hint_w, hint_h, &bgra, 255);
                return;
            }
        }

        let class_name = to_wide(CLASS_NAME);
        let title = to_wide("WonderPinHint");
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(
                WS_EX_LAYERED.0
                    | WS_EX_TOOLWINDOW.0
                    | WS_EX_TOPMOST.0
                    | WS_EX_TRANSPARENT.0
                    | WS_EX_NOACTIVATE.0, // <-- CRUCIAL: Must not steal focus
            ),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
            offset_x, offset_y, hint_w, hint_h,
            None, None, None, None,
        );
        if let Ok(h) = h {
            let _ = present_layered(h, offset_x, offset_y, hint_w, hint_h, &bgra, 255);
            if let Some(ref mut guard) = existing {
                **guard = Some(h.0 as isize);
            }
        }
    }
}

pub fn dismiss() {
    let hwnd_to_destroy = {
        if let Ok(mut guard) = hint_hwnd().lock() {
            guard.take()
        } else {
            None
        }
    };

    if let Some(key) = hwnd_to_destroy {
        unsafe {
            let _ = DestroyWindow(HWND(key as *mut _));
        }
    }
}