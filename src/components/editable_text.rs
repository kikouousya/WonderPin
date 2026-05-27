// File: src/components/editable_text.rs

#![allow(unsafe_op_in_unsafe_fn)]

//! A reusable in-place text editing component using a native Win32 EDIT control.
//!
//! Fixes over the old inline implementation:
//! - Detects mouse-down outside the EDIT and auto-commits (even for non-activating windows).
//! - Properly enables the IME composition window.
//! - Exposes `is_editing()` so the host can suppress application-level hotkeys.

use std::sync::{Mutex, OnceLock};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET,
    FF_SWISS, FW_NORMAL, OUT_TT_PRECIS, VARIABLE_PITCH,
};
use windows::Win32::UI::Input::Ime::{
    ImmGetContext, ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow,
    CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_POINT, COMPOSITIONFORM,
};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClassNameW, GetCursorPos,
    GetWindowRect, SendMessageW, SetWindowLongPtrW, WindowFromPoint,
    GWLP_WNDPROC, WINDOW_STYLE,
    WM_CHAR, WM_KEYDOWN, WS_BORDER, WS_POPUP, WS_VISIBLE, WS_EX_TOPMOST,
};

use crate::sticker::sticker_view::to_wide;

/// Result of polling the editable text component.
#[derive(Debug, Clone)]
pub enum EditResult {
    /// The user confirmed the edit (Enter or focus-loss). Contains the new text.
    Committed(String),
    /// The user cancelled the edit (Escape).
    Cancelled,
}

// ─── Global state ────────────────────────────────────────────────────

/// Active edit session. At most one edit is active at a time.
struct EditSession {
    edit_hwnd: isize,
    orig_proc: isize,
    /// Callback identifier so the caller can match results.
    tag: u64,
    font_handle: isize,
    /// Sticker being edited (for emitting font-scale events).
    sticker_id: Option<crate::sticker::sticker_core::StickerId>,
    /// Current font pixel size in the editor (for incremental Shift+scroll).
    current_font_px: i32,
}

static ACTIVE_SESSION: OnceLock<Mutex<Option<EditSession>>> = OnceLock::new();
static PENDING_RESULT: OnceLock<Mutex<Option<(u64, EditResult)>>> = OnceLock::new();
/// Monotonically increasing tag counter.
static NEXT_TAG: OnceLock<Mutex<u64>> = OnceLock::new();

fn active_session() -> &'static Mutex<Option<EditSession>> {
    ACTIVE_SESSION.get_or_init(|| Mutex::new(None))
}

fn pending_result() -> &'static Mutex<Option<(u64, EditResult)>> {
    PENDING_RESULT.get_or_init(|| Mutex::new(None))
}

fn next_tag() -> u64 {
    let m = NEXT_TAG.get_or_init(|| Mutex::new(1));
    let mut v = m.lock().unwrap();
    let t = *v;
    *v += 1;
    t
}

// ─── IME helper ──────────────────────────────────────────────────────

/// Returns `true` if `hwnd` belongs to an IME UI window (candidate list,
/// composition strip, etc.).  These windows must **not** be treated as
/// "outside" the EDIT – clicking on them or losing focus to them is normal
/// IME operation and must not dismiss the edit session.
fn is_ime_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let mut buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut buf);
        if len == 0 {
            return false;
        }
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        // Standard IME class names used by Microsoft / third-party IMEs:
        //   "IME"            – default IME window
        //   "MSCTFIME UI"    – TSF (Text Services Framework) IME UI
        name == "IME"
            || name.starts_with("MSCTFIME")
            || name.contains("IME")
            || name.contains("Ime")
    }
}

/// Returns `true` if `hwnd` belongs to our own tooltip overlay.
/// Focus moving to a tooltip must not dismiss the edit session.
fn is_tooltip_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let mut buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut buf);
        if len == 0 {
            return false;
        }
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        name == "WonderPinTooltipWindow"
    }
}

// ─── Public API ──────────────────────────────────────────────────────

/// Returns `true` if a text edit session is currently active.
/// Use this to suppress application-level hotkeys while editing.
pub fn is_editing() -> bool {
    if let Ok(sess) = active_session().lock() {
        sess.is_some()
    } else {
        false
    }
}

/// Start an edit session.  Returns a tag that will appear in `poll_result`.
///
/// * `x, y, w, h` – screen-coordinate rectangle for the EDIT popup.
/// * `initial_text` – pre-filled text.
///
/// If an edit session is already active it is committed first.
/// owner_hwnd to show correct input candidate window
pub fn start(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    initial_text: &str,
    owner_hwnd: Option<HWND>,
    sticker_id: Option<crate::sticker::sticker_core::StickerId>,
    font_scale: f32,
) -> u64 {
    // Commit any existing session first.
    dismiss_with(true);

    let tag = next_tag();

    unsafe {
        let class = to_wide("EDIT");
        let text = to_wide(initial_text);
        // ES_MULTILINE = 0x0004, ES_AUTOVSCROLL = 0x0040, ES_WANTRETURN = 0x1000
        let multiline = initial_text.contains('\n') || h > 40;
        let style_bits = if multiline {
            WS_POPUP.0 | WS_VISIBLE.0 | WS_BORDER.0 | 0x0004 | 0x0040
        } else {
            WS_POPUP.0 | WS_VISIBLE.0 | WS_BORDER.0 | 0x0080
        };
        let edit = CreateWindowExW(
            WS_EX_TOPMOST,
            PCWSTR(class.as_ptr()),
            PCWSTR(text.as_ptr()),
            WINDOW_STYLE(style_bits),
            x,
            y,
            w,
            h,
            owner_hwnd,
            None,
            None,
            None,
        );
        let Ok(edit) = edit else { return tag };

        // Font scaled by the sticker's font_scale.
        let initial_font_px = ((h as f32 * 0.38 * font_scale).round() as i32).clamp(12, 200);
        let font_name = to_wide("Microsoft YaHei");
        let font = CreateFontW(
            initial_font_px, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0,
            DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY, (VARIABLE_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(font_name.as_ptr()),
        );
        const WM_SETFONT: u32 = 0x0030;
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));

        // Select all text.
        const EM_SETSEL: u32 = 0x00B1;
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));

        // Set focus so the caret appears and IME activates on this window.
        let _ = SetFocus(Some(edit));

        // Configure IME composition window to appear at the edit position.
        let imc = ImmGetContext(edit);
        if !imc.is_invalid() {
            let cf_comp = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: POINT { x: 4, y: h - 4 },
                rcArea: RECT { left: 0, top: 0, right: w, bottom: h },
            };
            let _ = ImmSetCompositionWindow(imc, &cf_comp);

            let cf_cand = CANDIDATEFORM {
                dwIndex: 0,
                dwStyle: CFS_CANDIDATEPOS,
                ptCurrentPos: POINT { x: 4, y: h + 2 },
                rcArea: RECT { left: 0, top: 0, right: w, bottom: h * 2 },
            };
            let _ = ImmSetCandidateWindow(imc, &cf_cand);

            let _ = ImmReleaseContext(edit, imc);
        }

        // Subclass the EDIT to intercept Enter / Escape / focus-loss.
        let orig_proc = SetWindowLongPtrW(
            edit,
            GWLP_WNDPROC,
            edit_subclass_proc as *const () as isize,
        );

        if let Ok(mut sess) = active_session().lock() {
            *sess = Some(EditSession {
                edit_hwnd: edit.0 as isize,
                orig_proc,
                tag,
                font_handle: font.0 as isize,
                sticker_id,
                current_font_px: initial_font_px,
            });
        }
    }

    tag
}

/// Poll for a completed edit result.  Returns `Some((tag, result))` once.
pub fn poll_result() -> Option<(u64, EditResult)> {
    if let Ok(mut r) = pending_result().lock() {
        r.take()
    } else {
        None
    }
}

/// Obtain a lock on the pending result so callers can put back an
/// unconsumed result (e.g. when the tag doesn't match).
pub fn pending_result_lock() -> Result<std::sync::MutexGuard<'static, Option<(u64, EditResult)>>, std::sync::PoisonError<std::sync::MutexGuard<'static, Option<(u64, EditResult)>>>> {
    pending_result().lock()
}

/// Call once per frame (or timer tick).
/// Detects mouse-down outside the EDIT window and auto-commits.
pub fn poll_dismiss() {
    // Check left mouse button state (high bit = currently pressed).
    let lbutton_down = unsafe {
        (windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x01) as u16 & 0x8000)
            != 0
    };

    if !lbutton_down {
        return;
    }

    let edit_key = if let Ok(sess) = active_session().lock() {
        match &*sess {
            Some(s) => s.edit_hwnd,
            None => return,
        }
    } else {
        return;
    };

    // If the cursor is outside the edit rect, commit.
    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
    }

    // ── FIX: Don't dismiss when the user is clicking on an IME window ──
    unsafe {
        let hit_wnd = WindowFromPoint(cursor);
        if is_ime_window(hit_wnd) {
            return;
        }
    }

    let mut rect = RECT::default();
    unsafe {
        if GetWindowRect(HWND(edit_key as *mut _), &mut rect).is_err() {
            return;
        }
    }
    if cursor.x < rect.left
        || cursor.x > rect.right
        || cursor.y < rect.top
        || cursor.y > rect.bottom
    {
        dismiss_with(true);
    }
}

/// Programmatically dismiss the current edit.
/// `commit` – if true, the current text is committed; otherwise cancelled.
pub fn dismiss_with(commit: bool) {
    // Step 1: peek at the session (without taking) to get the HWND.
    let edit_hwnd = if let Ok(sess) = active_session().lock() {
        match &*sess {
            Some(s) => s.edit_hwnd,
            None => return, // no active session
        }
    } else {
        return;
    };

    // Step 2: read the EDIT text while the session is still alive,
    //         so the subclass can find orig_proc and forward correctly.
    let text = if commit {
        get_edit_text(HWND(edit_hwnd as *mut _))
    } else {
        String::new()
    };

    // Step 3: now consume the session.
    let session = if let Ok(mut sess) = active_session().lock() {
        sess.take()
    } else {
        return;
    };
    let Some(session) = session else { return };

    let result = if commit {
        EditResult::Committed(text)
    } else {
        EditResult::Cancelled
    };

    if let Ok(mut r) = pending_result().lock() {
        *r = Some((session.tag, result));
    }

    unsafe {
        let _ = DestroyWindow(HWND(session.edit_hwnd as *mut _));
        // 🌟 修复: 释放 GDI 字体避免内存泄漏
        if session.font_handle != 0 {
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(
                windows::Win32::Graphics::Gdi::HGDIOBJ(session.font_handle as *mut _)
            );
        }
    }
}

// ─── Internal helpers ────────────────────────────────────────────────

fn get_edit_text(edit: HWND) -> String {
    unsafe {
        const WM_GETTEXTLENGTH: u32 = 0x000E;
        const WM_GETTEXT: u32 = 0x000D;
        let len =
            SendMessageW(edit, WM_GETTEXTLENGTH, Some(WPARAM(0)), Some(LPARAM(0))).0 as usize;
        if len == 0 {
            return String::new();
        }
        let mut buf: Vec<u16> = vec![0u16; len + 1];
        SendMessageW(
            edit,
            WM_GETTEXT,
            Some(WPARAM(buf.len())),
            Some(LPARAM(buf.as_mut_ptr() as isize)),
        );
        String::from_utf16_lossy(&buf[..len])
    }
}

unsafe fn rescale_edit_font(hwnd: HWND, factor: f32) -> bool {
    if factor <= 0.0 {
        return false;
    }

    let (new_font_px, sticker_id) = {
        let Ok(mut sess) = active_session().lock() else { return false };
        let Some(session) = sess.as_mut() else { return false };
        let new_px = (session.current_font_px as f32 * factor).round().clamp(8.0, 200.0) as i32;
        if new_px == session.current_font_px {
            return false;
        }
        (new_px, session.sticker_id)
    };

    // Create and apply new font.
    let font_name = to_wide("Microsoft YaHei");
    let new_font = CreateFontW(
        new_font_px, 0, 0, 0,
        FW_NORMAL.0 as i32, 0, 0, 0,
        DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        (VARIABLE_PITCH.0 | FF_SWISS.0) as u32,
        PCWSTR(font_name.as_ptr()),
    );
    const WM_SETFONT: u32 = 0x0030;
    SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(new_font.0 as usize)), Some(LPARAM(1)));

    if let Ok(mut sess) = active_session().lock()
        && let Some(session) = sess.as_mut()
    {
        if session.font_handle != 0 {
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(
                windows::Win32::Graphics::Gdi::HGDIOBJ(session.font_handle as *mut _),
            );
        }
        session.font_handle = new_font.0 as isize;
        session.current_font_px = new_font_px;
    }

    // Emit font-scale change for the underlying sticker.
    if let Some(sid) = sticker_id {
        crate::sticker::sticker_view::push_event(
            crate::sticker::sticker_view::ViewEvent::TextFontScaled {
                id: sid,
                factor,
            },
        );
    }

    true
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        0x020A /* WM_MOUSEWHEEL */ => {
            let shift_down = (windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x10) as u16 & 0x8000) != 0;
            if shift_down {
                let delta = ((wparam.0 >> 16) as i16) as i32;
                let factor = if delta > 0 { 1.08f32 } else { 1.0 / 1.08 };
                if rescale_edit_font(hwnd, factor) {
                    return LRESULT(0);
                }
            }
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as i32;
            if vk == 0x0D {
                // Enter key: check if multiline (ES_MULTILINE = 0x0004).
                let style = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                        hwnd,
                        windows::Win32::UI::WindowsAndMessaging::GWL_STYLE,
                    )
                };
                let is_multiline = (style as u32 & 0x0004) != 0;
                let ctrl_down = (windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x11) as u16 & 0x8000) != 0;
                if !is_multiline || ctrl_down {
                    // Single-line: Enter commits. Multiline: Ctrl+Enter commits.
                    dismiss_with(true);
                    return LRESULT(0);
                }
                // Multiline + no Ctrl: fall through to insert newline.
            }
            if vk == 0x1B {
                // Escape → cancel
                dismiss_with(false);
                return LRESULT(0);
            }
        }
        WM_CHAR => {
            let ch = wparam.0 as u16;
            // Suppress beep on Escape.
            if ch == 0x1B {
                return LRESULT(0);
            }
            // Suppress Enter char when we handled it as commit.
            if ch == 0x0D {
                let style = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                        hwnd,
                        windows::Win32::UI::WindowsAndMessaging::GWL_STYLE,
                    )
                };
                let is_multiline = (style as u32 & 0x0004) != 0;
                if !is_multiline {
                    return LRESULT(0);
                }
            }
        }
        0x0008 /* WM_KILLFOCUS */ => {
            // wparam contains the HWND that is *gaining* focus.
            let gaining_focus = HWND(wparam.0 as *mut _);
            if is_ime_window(gaining_focus) || is_tooltip_window(gaining_focus) {
                // Focus moved to an IME or tooltip window – keep editing.
                // Fall through to original proc for normal WM_KILLFOCUS handling.
            } else {
                // Genuine focus loss – commit and destroy the EDIT.
                // Return immediately; the EDIT HWND is no longer valid after
                // dismiss_with(true) calls DestroyWindow, so we must NOT
                // forward to the original proc on the destroyed handle.
                dismiss_with(true);
                return LRESULT(0);
            }
        }
        _ => {}
    }

    // Forward to original EDIT procedure.
    let orig = if let Ok(sess) = active_session().lock() {
        sess.as_ref().map_or(0, |s| s.orig_proc)
    } else {
        0
    };
    if orig != 0 {
        let proc_fn: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
            std::mem::transmute(orig);
        return proc_fn(hwnd, msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Pump pending Win32 messages for the active EDIT window **and** any
/// associated IME windows.
pub fn pump_messages() {
    if !is_editing() {
        return;
    }

    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
        };
        let mut msg = MSG::default();

        // ── FIX: Pump ALL thread messages, not just those for the EDIT HWND ──
        //
        // The IME subsystem creates its own top-level windows (candidate list,
        // composition bar, etc.).  Their HWNDs are different from the EDIT
        // window.  If we filter PeekMessageW by the EDIT handle, those IME
        // windows never receive their messages and the candidate UI cannot
        // render or respond to input.
        //
        // Using `None` (no HWND filter) ensures every window on this thread —
        // including IME helper windows — gets its messages dispatched.
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }
}