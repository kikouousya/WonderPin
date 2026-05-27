#![allow(unsafe_op_in_unsafe_fn)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
    MOD_WIN, RegisterHotKey, UnregisterHotKey, VIRTUAL_KEY, VK_CONTROL, VK_F1, VK_F10, VK_F11,
    VK_F12, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_LWIN, VK_MENU,
    VK_OEM_3, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_RWIN, VK_SHIFT,
    VK_SPACE, VK_TAB,
};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY,
};
use windows::core::w;

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, Ordering};
use std::time::Instant;

use crate::sticker::sticker_core::{ClipboardPayload, HotkeyBinding, HotkeyScope, StickerManager};

// ─── Sticker focus tracking ─────────────────────────────────────────
//
// Sticker windows use WM_MOUSEACTIVATE → MA_NOACTIVATE so they never
// become the foreground window.  We track "sticker-focused" ourselves:
// – set to `true` on any mouse-down in a sticker / group-header window
// – cleared when the OS foreground switches to another process,
//   UNLESS focus was marked very recently (grace period protects
//   against transient foreground changes from overlay destruction,
//   ReleaseCapture, etc.).

static STICKER_FOCUSED: AtomicBool = AtomicBool::new(false);
static LAST_FG_HWND: AtomicIsize = AtomicIsize::new(0);
/// Milliseconds (since FOCUS_EPOCH) when mark_sticker_focused was last called.
static STICKER_FOCUS_MARK_MS: AtomicI64 = AtomicI64::new(0);
static FOCUS_EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
/// Grace period: ignore foreground changes within this window after a focus mark.
const FOCUS_GRACE_MS: i64 = 300;

fn focus_elapsed_ms() -> i64 {
    FOCUS_EPOCH.get_or_init(Instant::now).elapsed().as_millis() as i64
}

/// Call from sticker/group-header WM_LBUTTONDOWN / WM_RBUTTONDOWN / WM_MBUTTONDOWN.
pub fn mark_sticker_focused() {
    STICKER_FOCUSED.store(true, Ordering::Relaxed);
    STICKER_FOCUS_MARK_MS.store(focus_elapsed_ms(), Ordering::Relaxed);
}

pub fn is_sticker_focused() -> bool {
    STICKER_FOCUSED.load(Ordering::Relaxed)
}

/// Call once per frame.  When the OS foreground window changes to a
/// different process, clear the sticker-focus flag — unless it was
/// marked very recently (within FOCUS_GRACE_MS), which indicates the
/// change is a transient side-effect of overlay/capture cleanup.
pub fn check_foreground_change() {
    unsafe {
        let fg = GetForegroundWindow();
        let fg_raw = fg.0 as isize;
        let prev = LAST_FG_HWND.swap(fg_raw, Ordering::Relaxed);
        if fg_raw != prev && !fg.0.is_null() {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(fg, Some(&mut pid));
            if pid != std::process::id() {
                let mark = STICKER_FOCUS_MARK_MS.load(Ordering::Relaxed);
                if focus_elapsed_ms() - mark > FOCUS_GRACE_MS {
                    STICKER_FOCUSED.store(false, Ordering::Relaxed);
                }
            }
        }
    }
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> io::Result<Self> {
        unsafe {
            if OpenClipboard(Some(HWND::default())).is_err() {
                return Err(io::Error::other("OpenClipboard failed"));
            }
        }
        Ok(Self)
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

pub fn read_clipboard_payload() -> io::Result<Option<ClipboardPayload>> {
    let _guard = ClipboardGuard::open()?;

    if unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() } {
        let paths = unsafe { read_hdrop_paths()? };
        if paths.len() == 1 && paths[0].is_dir() {
            return Ok(Some(ClipboardPayload::Folder(paths[0].clone())));
        }
        if !paths.is_empty() {
            return Ok(Some(ClipboardPayload::Paths(paths)));
        }
    }

    // Check image buffer formats (PNG, DIB) before HTML so that when both
    // an image buffer and HTML are present, the image takes priority.
    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    if png_format != 0
        && unsafe { IsClipboardFormatAvailable(png_format).is_ok() }
        && let Some(buffer) = unsafe { read_binary_from_format(png_format, 64 * 1024 * 1024) }
    {
        return Ok(Some(ClipboardPayload::Buffer(buffer)));
    }

    if unsafe { IsClipboardFormatAvailable(CF_DIBV5.0 as u32).is_ok() }
        && let Some(buffer) = unsafe { read_binary_from_format(CF_DIBV5.0 as u32, 32 * 1024 * 1024) }
    {
        if let Some(png) = dib_to_png(&buffer) {
            return Ok(Some(ClipboardPayload::Buffer(png)));
        }
    }

    if unsafe { IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok() }
        && let Some(buffer) = unsafe { read_binary_from_format(CF_DIB.0 as u32, 32 * 1024 * 1024) }
    {
        if let Some(png) = dib_to_png(&buffer) {
            return Ok(Some(ClipboardPayload::Buffer(png)));
        }
    }

    let html_format = unsafe { RegisterClipboardFormatW(w!("HTML Format")) };
    if html_format != 0 {
        if let Some(html) = unsafe { read_ansi_text_from_format(html_format) } {
            if !html.trim().is_empty() {
                return Ok(Some(ClipboardPayload::Html(html)));
            }
        }
    }

    if let Some(text) = unsafe { read_utf16_text_from_format(CF_UNICODETEXT.0 as u32) } {
        if !text.trim().is_empty() {
            if let Some(paths) = parse_text_as_paths(&text) {
                if paths.len() == 1 && paths[0].is_dir() {
                    return Ok(Some(ClipboardPayload::Folder(paths[0].clone())));
                }
                return Ok(Some(ClipboardPayload::Paths(paths)));
            }
            return Ok(Some(ClipboardPayload::Text(text)));
        }
    }

    Ok(None)
}

unsafe fn read_hdrop_paths() -> io::Result<Vec<PathBuf>> {
    let handle = GetClipboardData(CF_HDROP.0 as u32).map_err(|_| io::Error::other("GetClipboardData CF_HDROP failed"))?;
    let hdrop = HDROP(handle.0);

    let count = DragQueryFileW(hdrop, u32::MAX, None) as usize;
    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        let len = DragQueryFileW(hdrop, idx as u32, None);
        if len == 0 {
            continue;
        }

        let mut buf = vec![0u16; len as usize + 1];
        let written = DragQueryFileW(hdrop, idx as u32, Some(&mut buf));
        if written == 0 {
            continue;
        }
        let path = String::from_utf16_lossy(&buf[..written as usize]);
        out.push(PathBuf::from(path));
    }

    Ok(out)
}

unsafe fn read_utf16_text_from_format(format: u32) -> Option<String> {
    let handle = GetClipboardData(format).ok()?;
    let hglobal = HGLOBAL(handle.0 as *mut c_void);
    let ptr = GlobalLock(hglobal) as *const u16;
    if ptr.is_null() {
        return None;
    }

    let size_bytes = GlobalSize(hglobal);
    if size_bytes == 0 {
        let _ = GlobalUnlock(hglobal);
        return None;
    }

    let u16_len = size_bytes / 2;
    let slice = std::slice::from_raw_parts(ptr, u16_len);
    let end = slice.iter().position(|c| *c == 0).unwrap_or(slice.len());
    let text = String::from_utf16_lossy(&slice[..end]);
    let _ = GlobalUnlock(hglobal);
    Some(text)
}

unsafe fn read_ansi_text_from_format(format: u32) -> Option<String> {
    let bytes = read_binary_from_format(format, 8 * 1024 * 1024)?;
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    if end == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes[..end]).to_string())
}

unsafe fn read_binary_from_format(format: u32, max_bytes: usize) -> Option<Vec<u8>> {
    let handle = GetClipboardData(format).ok()?;
    let hglobal = HGLOBAL(handle.0 as *mut c_void);

    let ptr = GlobalLock(hglobal) as *const u8;
    if ptr.is_null() {
        return None;
    }

    let size = GlobalSize(hglobal);
    if size == 0 || size > max_bytes {
        let _ = GlobalUnlock(hglobal);
        return None;
    }

    let data = std::slice::from_raw_parts(ptr, size).to_vec();
    let _ = GlobalUnlock(hglobal);
    Some(data)
}

/// Convert raw CF_DIB / CF_DIBV5 clipboard data (BITMAPINFOHEADER + pixels) to PNG bytes.
pub(crate) fn dib_to_png(data: &[u8]) -> Option<Vec<u8>> {
    // BITMAPINFOHEADER is 40 bytes; BITMAPV5HEADER is 124 bytes.
    // The first 4 bytes (biSize) tell us which one.
    if data.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    if data.len() < header_size {
        return None;
    }

    let width = i32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    let height = i32::from_le_bytes([data[8], data[9], data[10], data[11]]);
    let bit_count = u16::from_le_bytes([data[14], data[15]]);

    if width <= 0 || width > 32768 || height == 0 || height.unsigned_abs() > 32768 {
        return None;
    }
    if bit_count != 32 && bit_count != 24 {
        return None;
    }

    let w = width as usize;
    let bottom_up = height > 0;
    let h = height.unsigned_abs() as usize;

    let src_stride = match bit_count {
        32 => w * 4,
        24 => (w * 3 + 3) & !3, // 24-bit rows are DWORD-aligned
        _ => return None,
    };

    let pixel_data = &data[header_size..];
    if pixel_data.len() < src_stride * h {
        return None;
    }

    let mut rgba = vec![0u8; w * h * 4];
    for row in 0..h {
        let src_row = if bottom_up { h - 1 - row } else { row };
        let src_off = src_row * src_stride;
        let dst_off = row * w * 4;
        for x in 0..w {
            let (b, g, r, a) = if bit_count == 32 {
                let i = src_off + x * 4;
                (pixel_data[i], pixel_data[i + 1], pixel_data[i + 2], pixel_data[i + 3])
            } else {
                let i = src_off + x * 3;
                (pixel_data[i], pixel_data[i + 1], pixel_data[i + 2], 255u8)
            };
            let j = dst_off + x * 4;
            rgba[j] = r;
            rgba[j + 1] = g;
            rgba[j + 2] = b;
            // CF_DIB 32-bit often has alpha=0 everywhere (premultiplied/unused).
            // Treat fully-zero alpha channel as opaque.
            rgba[j + 3] = if bit_count == 32 && a == 0 { 255 } else { a };
        }
    }

    // Fix alpha: if ALL pixels have alpha=0 in original data (common for CF_DIB 32-bit),
    // the loop above already set them to 255. But if we have mixed alpha (some 0, some not),
    // keep original values — this handles CF_DIBV5 with real transparency.
    if bit_count == 32 {
        let has_any_nonzero_alpha = (0..w * h).any(|i| {
            let src_row = if bottom_up { h - 1 - (i / w) } else { i / w };
            let src_off = src_row * src_stride + (i % w) * 4;
            pixel_data[src_off + 3] != 0
        });
        if has_any_nonzero_alpha {
            // Re-do with actual alpha values
            for row in 0..h {
                let src_row = if bottom_up { h - 1 - row } else { row };
                let src_off = src_row * src_stride;
                let dst_off = row * w * 4;
                for x in 0..w {
                    let i = src_off + x * 4;
                    let j = dst_off + x * 4;
                    rgba[j + 3] = pixel_data[i + 3];
                }
            }
        }
    }

    let img = image::RgbaImage::from_raw(w as u32, h as u32, rgba)?;
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .ok()?;
    Some(buf.into_inner())
}

fn parse_text_as_paths(text: &str) -> Option<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for raw in text.lines() {
        let trimmed = raw.trim().trim_matches('"');
        if trimmed.is_empty() {
            continue;
        }

        let path = PathBuf::from(trimmed);
        if Path::new(trimmed).exists() {
            paths.push(path);
        }
    }

    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

#[derive(Debug)]
pub struct GlobalHotkeyManager {
    action_to_ids: HashMap<String, Vec<i32>>,
    id_to_action: HashMap<i32, String>,
    next_id: i32,
}

impl GlobalHotkeyManager {
    pub fn new() -> Self {
        Self {
            action_to_ids: HashMap::new(),
            id_to_action: HashMap::new(),
            next_id: 1,
        }
    }

    pub fn register(&mut self, binding: &HotkeyBinding) -> io::Result<()> {
        let keys = split_hotkey_bindings(&binding.key);
        for key in keys {
            let (mods, vk) = parse_hotkey(&key)?;
            let id = self.next_id;
            self.next_id += 1;
            unsafe {
                RegisterHotKey(Some(HWND::default()), id, mods, vk.0 as u32).map_err(|_| {
                    io::Error::other(format!("RegisterHotKey failed for {}", key))
                })?;
            }

            self.action_to_ids
                .entry(binding.action.clone())
                .or_default()
                .push(id);
            self.id_to_action.insert(id, binding.action.clone());
        }
        Ok(())
    }

    pub fn poll_triggered_actions(&self) -> Vec<String> {
        let mut out = Vec::new();
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, Some(HWND::default()), WM_HOTKEY, WM_HOTKEY, PM_REMOVE).as_bool() {
                let id = msg.wParam.0 as i32;
                if let Some(action) = self.id_to_action.get(&id) {
                    out.push(action.clone());
                }
            }
        }
        out
    }
}

impl Drop for GlobalHotkeyManager {
    fn drop(&mut self) {
        for ids in self.action_to_ids.values() {
            for id in ids {
                unsafe {
                    let _ = UnregisterHotKey(Some(HWND::default()), *id);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct ParsedHotkey {
    ctrl: bool,
    shift: bool,
    alt: bool,
    win: bool,
    key: VIRTUAL_KEY,
}

#[derive(Debug, Default)]
pub struct InternalHotkeyManager {
    parsed: Vec<(String, ParsedHotkey, bool)>,
}

impl InternalHotkeyManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sync_from_manager(&mut self, manager: &StickerManager) {
        self.parsed.clear();

        for binding in manager
            .hotkeys
            .bindings
            .iter()
            .filter(|b| matches!(b.scope, HotkeyScope::Internal))
        {
            if binding.key.trim().is_empty() || binding.key.eq_ignore_ascii_case("none") {
                continue;
            }

            for key in split_hotkey_bindings(&binding.key) {
                if let Ok(parsed) = parse_hotkey_parts(&key) {
                    self.parsed.push((binding.action.clone(), parsed, false));
                }
            }
        }
    }

    pub fn poll_triggered_actions(&mut self) -> Vec<String> {
        let mut out = Vec::new();

        for (action, parsed, was_down) in &mut self.parsed {
            let now_down = hotkey_is_down(parsed);
            if now_down && !*was_down && !out.iter().any(|it| it == action) {
                out.push(action.clone());
            }
            *was_down = now_down;
        }

        out
    }
}

fn split_hotkey_bindings(raw: &str) -> Vec<String> {
    raw
        .split(|c| c == '|' || c == ';' || c == '\n')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
        .map(|s| s.to_string())
        .collect()
}

fn parse_hotkey(input: &str) -> io::Result<(HOT_KEY_MODIFIERS, VIRTUAL_KEY)> {
    let parsed = parse_hotkey_parts(input)?;

    let mut mods = MOD_NOREPEAT;
    if parsed.ctrl {
        mods |= MOD_CONTROL;
    }
    if parsed.shift {
        mods |= MOD_SHIFT;
    }
    if parsed.alt {
        mods |= MOD_ALT;
    }
    if parsed.win {
        mods |= MOD_WIN;
    }

    Ok((mods, parsed.key))
}

fn parse_hotkey_parts(input: &str) -> io::Result<ParsedHotkey> {
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let mut win = false;
    let mut key: Option<VIRTUAL_KEY> = None;

    for token in input.split('+').map(|part| part.trim().to_ascii_uppercase()) {
        match token.as_str() {
            "CTRL" | "CONTROL" => ctrl = true,
            "SHIFT" => shift = true,
            "ALT" => alt = true,
            "WIN" | "WINDOWS" => win = true,
            "SPACE" => key = Some(VK_SPACE),
            "TAB" => key = Some(VK_TAB),
            "DELETE" | "DEL" => key = Some(VIRTUAL_KEY(0x2E)),
            "BACKSPACE" => key = Some(VIRTUAL_KEY(0x08)),
            "ESC" | "ESCAPE" => key = Some(VIRTUAL_KEY(0x1B)),
            "F1" => key = Some(VK_F1),
            "F2" => key = Some(VK_F2),
            "F3" => key = Some(VK_F3),
            "F4" => key = Some(VK_F4),
            "F5" => key = Some(VK_F5),
            "F6" => key = Some(VK_F6),
            "F7" => key = Some(VK_F7),
            "F8" => key = Some(VK_F8),
            "F9" => key = Some(VK_F9),
            "F10" => key = Some(VK_F10),
            "F11" => key = Some(VK_F11),
            "F12" => key = Some(VK_F12),
            "=" => key = Some(VK_OEM_PLUS),
            "-" => key = Some(VK_OEM_MINUS),
            "." => key = Some(VK_OEM_PERIOD),
            "," => key = Some(VK_OEM_COMMA),
            "`" => key = Some(VK_OEM_3),
            _ => {
                let chars: Vec<char> = token.chars().collect();
                if chars.len() == 1 {
                    let ch = chars[0];
                    if ch.is_ascii_alphanumeric() {
                        key = Some(VIRTUAL_KEY(ch as u16));
                        continue;
                    }
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unsupported key token: {token}"),
                ));
            }
        }
    }

    let key = key.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing key"))?;
    Ok(ParsedHotkey {
        ctrl,
        shift,
        alt,
        win,
        key,
    })
}

/// Returns `true` when the current foreground window belongs to this process.
pub fn is_foreground_window_own_process() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        pid == std::process::id()
    }
}

fn hotkey_is_down(hotkey: &ParsedHotkey) -> bool {
    let ctrl_down = key_down(VK_CONTROL.0);
    let shift_down = key_down(VK_SHIFT.0);
    let alt_down = key_down(VK_MENU.0);
    let win_down = key_down(VK_LWIN.0) || key_down(VK_RWIN.0);

    if hotkey.ctrl != ctrl_down
        || hotkey.shift != shift_down
        || hotkey.alt != alt_down
        || hotkey.win != win_down
    {
        return false;
    }

    key_down(hotkey.key.0)
}

fn key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hotkey_works() {
        let parsed = parse_hotkey("Ctrl+Shift+F3").unwrap();
        assert_eq!(parsed.1, VK_F3);
    }
}

// ─── Copy sticker as file to clipboard ──────────────────────────────

pub fn copy_sticker_as_file(sticker: &crate::sticker_core::Sticker) -> io::Result<()> {
    use crate::sticker::sticker_core::StickerSource;
    use windows::Win32::System::DataExchange::SetClipboardData;
    use windows::Win32::System::Memory::{GlobalAlloc, GMEM_MOVEABLE};
    use windows::Win32::UI::Shell::DROPFILES;

    let path = match &sticker.source {
        StickerSource::File(p) => {
            if !p.exists() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "source file not found",
                ));
            }
            p.clone()
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "only file-sourced stickers can be copied as file",
            ));
        }
    };

    let path_wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let _guard = ClipboardGuard::open()?;

    unsafe {
        use windows::Win32::System::DataExchange::EmptyClipboard;
        EmptyClipboard().map_err(|_| io::Error::other("EmptyClipboard failed"))?;

        let dropfiles_size = std::mem::size_of::<DROPFILES>();
        let total_size = dropfiles_size + (path_wide.len() + 1) * 2; // +1 for double null terminator

        let hglobal = GlobalAlloc(GMEM_MOVEABLE, total_size)
            .map_err(|_| io::Error::other("GlobalAlloc failed"))?;
        let ptr = GlobalLock(hglobal) as *mut u8;
        if ptr.is_null() {
            return Err(io::Error::other("GlobalLock failed"));
        }

        // Write DROPFILES header
        let df = ptr as *mut DROPFILES;
        (*df).pFiles = dropfiles_size as u32;
        (*df).fWide = true.into();

        // Write file path after header
        let file_ptr = ptr.add(dropfiles_size) as *mut u16;
        std::ptr::copy_nonoverlapping(path_wide.as_ptr(), file_ptr, path_wide.len());
        // Double null terminator
        *file_ptr.add(path_wide.len()) = 0;

        let _ = GlobalUnlock(hglobal);

        SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hglobal.0)))
            .map_err(|_| io::Error::other("SetClipboardData failed"))?;
    }

    Ok(())
}

// ─── Copy multiple file paths to clipboard (CF_HDROP) ───────────────

pub fn copy_paths_to_clipboard(paths: &[std::path::PathBuf]) -> io::Result<()> {
    use windows::Win32::System::DataExchange::SetClipboardData;
    use windows::Win32::System::Memory::{GlobalAlloc, GMEM_MOVEABLE};
    use windows::Win32::UI::Shell::DROPFILES;

    if paths.is_empty() {
        return Ok(());
    }

    // Encode each path as null-terminated UTF-16, then a final extra null.
    let mut wide_paths: Vec<Vec<u16>> = Vec::new();
    for p in paths {
        let s: Vec<u16> = p.to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        wide_paths.push(s);
    }

    let _guard = ClipboardGuard::open()?;
    unsafe {
        use windows::Win32::System::DataExchange::EmptyClipboard;
        EmptyClipboard().map_err(|_| io::Error::other("EmptyClipboard failed"))?;

        let dropfiles_size = std::mem::size_of::<DROPFILES>();
        let paths_byte_size: usize = wide_paths.iter().map(|w| w.len() * 2).sum();
        let total_size = dropfiles_size + paths_byte_size + 2; // +2 for final double-null

        let hglobal = GlobalAlloc(GMEM_MOVEABLE, total_size)
            .map_err(|_| io::Error::other("GlobalAlloc failed"))?;
        let ptr = GlobalLock(hglobal) as *mut u8;
        if ptr.is_null() {
            return Err(io::Error::other("GlobalLock failed"));
        }

        // Write DROPFILES header
        let df = ptr as *mut DROPFILES;
        (*df).pFiles = dropfiles_size as u32;
        (*df).fWide = true.into();

        // Write file paths (each null-terminated) after header
        let mut offset = dropfiles_size;
        for wide in &wide_paths {
            let dst = ptr.add(offset) as *mut u16;
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            offset += wide.len() * 2;
        }
        // Final double-null terminator
        let end = ptr.add(offset) as *mut u16;
        *end = 0;

        let _ = GlobalUnlock(hglobal);

        SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hglobal.0)))
            .map_err(|_| io::Error::other("SetClipboardData failed"))?;
    }

    Ok(())
}

// ─── Copy text to clipboard ─────────────────────────────────────────

pub fn copy_text_to_clipboard(text: &str) -> io::Result<()> {
    use windows::Win32::System::DataExchange::SetClipboardData;
    use windows::Win32::System::Memory::{GlobalAlloc, GMEM_MOVEABLE};

    let text_wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();

    let _guard = ClipboardGuard::open()?;

    unsafe {
        use windows::Win32::System::DataExchange::EmptyClipboard;
        EmptyClipboard().map_err(|_| io::Error::other("EmptyClipboard failed"))?;

        let byte_size = text_wide.len() * 2;

        let hglobal = GlobalAlloc(GMEM_MOVEABLE, byte_size)
            .map_err(|_| io::Error::other("GlobalAlloc failed"))?;
        let ptr = GlobalLock(hglobal) as *mut u16;
        if ptr.is_null() {
            return Err(io::Error::other("GlobalLock failed"));
        }

        std::ptr::copy_nonoverlapping(text_wide.as_ptr(), ptr, text_wide.len());
        let _ = GlobalUnlock(hglobal);

        SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hglobal.0)))
            .map_err(|_| io::Error::other("SetClipboardData failed"))?;
    }

    Ok(())
}

// ─── System folder picker dialog ────────────────────────────────────

pub fn pick_folder_dialog() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{
        IFileDialog, IFileOpenDialog, FileOpenDialog,
        FOS_PICKFOLDERS, FOS_FORCEFILESYSTEM,
    };
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, CoCreateInstance,
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let dialog: IFileOpenDialog = CoCreateInstance(
            &FileOpenDialog,
            None,
            CLSCTX_INPROC_SERVER,
        ).ok()?;

        let fd: &IFileDialog = &dialog;
        let options = fd.GetOptions().ok()?;
        fd.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;

        if fd.Show(None).is_err() {
            CoUninitialize();
            return None;
        }

        let result = fd.GetResult().ok()?;
        let display_name = result
            .GetDisplayName(windows::Win32::UI::Shell::SIGDN_FILESYSPATH)
            .ok()?;
        let path = display_name.to_string().ok()?;
        windows::Win32::System::Com::CoTaskMemFree(Some(display_name.0 as *const c_void));

        CoUninitialize();
        Some(PathBuf::from(path))
    }
}
