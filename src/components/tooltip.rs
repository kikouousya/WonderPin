// File: src/components/tooltip.rs

//! A lightweight tooltip overlay that shows near a given screen position.
//! Similar to mouse_hint but positioned relative to a specific rect,
//! and supports auto-dismiss on a timer.

use std::io;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    CreateFontW, SetBkMode, SetTextColor, DrawTextW,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, TRANSPARENT,
    FW_NORMAL, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY,
    VARIABLE_PITCH, FF_SWISS, DT_CENTER, DT_VCENTER, DT_SINGLELINE,
    DEFAULT_CHARSET,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassW, SetWindowPos, ShowWindow,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP, WS_EX_NOACTIVATE, WINDOW_EX_STYLE, WINDOW_STYLE,
    SW_HIDE, SW_SHOWNOACTIVATE, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_NOACTIVATE,
};
use windows::core::PCWSTR;

use crate::sticker::sticker_view::{present_layered, to_wide};

const CLASS_NAME: &str = "WonderPinTooltipWindow";

static TOOLTIP_HWND: OnceLock<Mutex<Option<isize>>> = OnceLock::new();
static TOOLTIP_DISMISS_AT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

fn tooltip_hwnd() -> &'static Mutex<Option<isize>> {
    TOOLTIP_HWND.get_or_init(|| Mutex::new(None))
}

fn tooltip_dismiss_at() -> &'static Mutex<Option<Instant>> {
    TOOLTIP_DISMISS_AT.get_or_init(|| Mutex::new(None))
}

unsafe extern "system" fn tooltip_wndproc(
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
            lpfnWndProc: Some(tooltip_wndproc),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            // Ignore if already registered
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
            biHeight: 0 - (h as i32),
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
            18, 0, 0, 0,
            FW_NORMAL.0 as i32,
            0, 0, 0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (VARIABLE_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(font_name.as_ptr()),
        );

        let old_font = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00FFFFFF));

        let mut w_text = to_wide(text);
        let mut rect = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };

        let _ = DrawTextW(dc, &mut w_text, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        let bits_slice = std::slice::from_raw_parts(bits_ptr as *mut u8, byte_count);
        for i in (0..byte_count).step_by(4) {
            let b = bits_slice[i];
            let g = bits_slice[i + 1];
            let r = bits_slice[i + 2];
            if r > 100 && g > 100 && b > 100 {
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

/// Show a tooltip below the given anchor point with text.
/// Tooltip auto-dismisses after `duration`.
pub fn show(anchor_x: i32, anchor_y: i32, text: &str, duration: Duration) {
    let text_len = text.chars().count() as i32;
    let tip_w: i32 = (text_len * 16).max(72) + 18;
    let tip_h: i32 = 30;
    let uw = tip_w as usize;
    let uh = tip_h as usize;

    let mut bgra = vec![0u8; uw * uh * 4];
    let bg_a: u8 = 210;
    let corner = 4usize;
    for y in 0..uh {
        for x in 0..uw {
            let in_corner = (x < corner && y < corner && (corner.saturating_sub(x)) + (corner.saturating_sub(y)) > corner + 1)
                || (x >= uw - corner && y < corner && (x.saturating_sub(uw.saturating_sub(corner).saturating_sub(1))) + (corner.saturating_sub(y)) > corner + 1)
                || (x < corner && y >= uh - corner && (corner.saturating_sub(x)) + (y.saturating_sub(uh.saturating_sub(corner).saturating_sub(1))) > corner + 1)
                || (x >= uw - corner && y >= uh - corner && (x.saturating_sub(uw.saturating_sub(corner).saturating_sub(1))) + (y.saturating_sub(uh.saturating_sub(corner).saturating_sub(1))) > corner + 1);
            if in_corner {
                continue;
            }
            let i = (y * uw + x) * 4;
            bgra[i]     = ((24u16 * bg_a as u16) / 255) as u8;
            bgra[i + 1] = ((24u16 * bg_a as u16) / 255) as u8;
            bgra[i + 2] = ((24u16 * bg_a as u16) / 255) as u8;
            bgra[i + 3] = bg_a;
        }
    }

    render_text_to_bgra(&mut bgra, uw, uh, text);

    let offset_x = anchor_x - tip_w / 2;
    let offset_y = anchor_y + 4;

    unsafe {
        let mut existing = tooltip_hwnd().lock().ok();
        if let Some(ref guard) = existing {
            if let Some(key) = **guard {
                let h = HWND(key as *mut _);
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    h,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let _ = present_layered(h, offset_x, offset_y, tip_w, tip_h, &bgra, 255);
                if let Ok(mut d) = tooltip_dismiss_at().lock() {
                    *d = Some(Instant::now() + duration);
                }
                return;
            }
        }

        let class_name = to_wide(CLASS_NAME);
        let title = to_wide("WonderPinTooltip");
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(
                WS_EX_LAYERED.0
                    | WS_EX_TOOLWINDOW.0
                    | WS_EX_TOPMOST.0
                    | WS_EX_TRANSPARENT.0
                    | WS_EX_NOACTIVATE.0,
            ),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(WS_POPUP.0),
            offset_x, offset_y, tip_w, tip_h,
            None, None, None, None,
        );
        if let Ok(h) = h {
            let _ = present_layered(h, offset_x, offset_y, tip_w, tip_h, &bgra, 255);
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                h,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            if let Some(ref mut guard) = existing {
                **guard = Some(h.0 as isize);
            }
        }
    }

    if let Ok(mut d) = tooltip_dismiss_at().lock() {
        *d = Some(Instant::now() + duration);
    }
}

/// Call periodically to auto-dismiss expired tooltips.
pub fn pump() {
    let should_dismiss = if let Ok(guard) = tooltip_dismiss_at().lock() {
        guard.map_or(false, |t| Instant::now() >= t)
    } else {
        false
    };
    if should_dismiss {
        dismiss();
    }
}

pub fn dismiss() {
    // Hide instead of destroying so the window can be reused.
    // This avoids CreateWindowExW focus-stealing on the next show().
    if let Ok(guard) = tooltip_hwnd().lock() {
        if let Some(key) = *guard {
            unsafe {
                let _ = ShowWindow(HWND(key as *mut _), SW_HIDE);
            }
        }
    }

    if let Ok(mut d) = tooltip_dismiss_at().lock() {
        *d = None;
    }
}
