use std::io;

use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, ULW_ALPHA, UpdateLayeredWindow};

/// Upload sticker content via DComp surface, or fall back to GDI layered window.
pub(super) fn dcomp_present(hwnd: HWND, w: i32, h: i32, bgra: &[u8], opacity: u8) {
    if crate::sticker::compositor::is_available() {
        if let Some(mut comp) = crate::sticker::compositor::get() {
            if let Err(e) = comp.present(hwnd, w, h, bgra, opacity) {
                eprintln!("[WonderPin] DComp present failed: {e}");
            }
        }
    } else {
        unsafe {
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                let _ = present_layered(hwnd, r.left, r.top, w, h, bgra, opacity);
            }
        }
    }
}

/// Upload + immediate commit for interactive feedback (zoom, rotate).
pub(super) fn dcomp_present_commit(hwnd: HWND, w: i32, h: i32, bgra: &[u8], opacity: u8) {
    if crate::sticker::compositor::is_available() {
        if let Some(mut comp) = crate::sticker::compositor::get() {
            if let Err(e) = comp.present(hwnd, w, h, bgra, opacity) {
                eprintln!("[WonderPin] DComp present failed: {e}");
            }
            if let Err(e) = comp.commit() {
                eprintln!("[WonderPin] DComp commit failed: {e}");
            }
        }
    } else {
        unsafe {
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                let _ = present_layered(hwnd, r.left, r.top, w, h, bgra, opacity);
            }
        }
    }
}

pub(crate) unsafe fn present_layered(
    hwnd: HWND,
    dst_x: i32,
    dst_y: i32,
    w: i32,
    h: i32,
    bgra: &[u8],
    opacity: u8,
) -> io::Result<()> {
    let expected_len = (w as usize) * (h as usize) * 4;
    if bgra.len() < expected_len {
        return Err(io::Error::other("bgra buffer too small for requested size"));
    }

    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };

    let screen_dc = CreateCompatibleDC(None);
    let mem_dc = CreateCompatibleDC(Some(screen_dc));
    if mem_dc.0.is_null() {
        let _ = DeleteDC(screen_dc);
        return Err(io::Error::other("CreateCompatibleDC failed"));
    }

    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        .map_err(|err| io::Error::other(err.to_string()))?;
    if bits_ptr.is_null() {
        let _ = DeleteDC(mem_dc);
        let _ = DeleteDC(screen_dc);
        return Err(io::Error::other("CreateDIBSection returned null bits"));
    }

    std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits_ptr as *mut u8, expected_len);
    let old = SelectObject(mem_dc, dib.into());

    let dst_pt = POINT { x: dst_x, y: dst_y };
    let src_pt = POINT { x: 0, y: 0 };
    let size = SIZE { cx: w, cy: h };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: opacity,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };

    let res = UpdateLayeredWindow(
        hwnd,
        Some(screen_dc),
        Some(&dst_pt),
        Some(&size),
        Some(mem_dc),
        Some(&src_pt),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    )
    .map_err(|err| io::Error::other(err.to_string()));

    let _ = SelectObject(mem_dc, old);
    let _ = DeleteObject(dib.into());
    let _ = DeleteDC(mem_dc);
    let _ = DeleteDC(screen_dc);
    res
}
