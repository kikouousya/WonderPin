// File: src/capture/overlay.rs
//
// Multi-monitor capture overlay — creates one transparent, topmost HWND per monitor.
// Renders capture UI via tiny-skia → UpdateLayeredWindow.

use std::cell::RefCell;
use std::ptr;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM, LRESULT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, ReleaseDC, GetDC,
    SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC,
    AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION,
};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::Input::Ime::{
    ImmGetContext, ImmReleaseContext, ImmSetCompositionWindow, ImmSetCandidateWindow,
    COMPOSITIONFORM, CANDIDATEFORM, CFS_POINT, CFS_CANDIDATEPOS,
};
use windows::core::{w, BOOL, PCWSTR};

use super::monitor;

const IME_RAISE_TIMER_ID: usize = 42001;

/// Enumerate all top-level windows and raise any IME/candidate windows
/// above the capture overlay.
///
/// IMPORTANT: this function may be invoked while the IME thread is blocked
/// inside a `SendMessage` to *our* window (e.g. while we're handling
/// `WM_IME_NOTIFY` or `WM_IME_COMPOSITION`).  Calling `SetWindowPos` on a
/// candidate window owned by that same IME thread normally turns into a
/// cross-thread `SendMessage` and would *deadlock* the process.
///
/// We use `SWP_ASYNCWINDOWPOS` so that, for windows owned by another
/// thread, the call posts the change asynchronously instead of blocking.
fn raise_ime_windows() {
    unsafe extern "system" fn enum_ime(candidate_hwnd: HWND, _lparam: LPARAM) -> BOOL {
        let mut class_name = [0u16; 64];
        let len = unsafe { GetClassNameW(candidate_hwnd, &mut class_name) };
        if len > 0 {
            let name = String::from_utf16_lossy(&class_name[..len as usize]);
            if name.contains("IME")
                || name.contains("Candidate")
                || name.contains("MSCTFIME")
                || name.contains("UI Candidate")
            {
                unsafe {
                    let _ = SetWindowPos(
                        candidate_hwnd,
                        Some(HWND_TOPMOST),
                        0, 0, 0, 0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                    );
                }
            }
        }
        BOOL(1)
    }
    unsafe { let _ = EnumWindows(Some(enum_ime), LPARAM(0)); }
}

// ─── Overlay events ──────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum OverlayEvent {
    MouseMove { x: i32, y: i32 },
    MouseDown { x: i32, y: i32, button: MouseButton },
    MouseUp { x: i32, y: i32, button: MouseButton },
    Scroll { delta: i32, x: i32, y: i32 },
    KeyDown { vk: u32 },
    KeyUp { vk: u32 },
    CharInput { ch: char },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

thread_local! {
    static OVERLAY_EVENTS: RefCell<Vec<OverlayEvent>> = RefCell::new(Vec::new());
    /// Position for IME composition window (screen-local x, y relative to overlay HWND).
    static IME_CARET_POS: RefCell<(i32, i32)> = RefCell::new((100, 100));
    /// Desired cursor for the capture overlay (IDC_* constant).
    pub(crate) static DESIRED_CURSOR: RefCell<PCWSTR> = RefCell::new(IDC_CROSS);
}

fn push_overlay_event(event: OverlayEvent) {
    OVERLAY_EVENTS.with(|q| q.borrow_mut().push(event));
}

/// Set the IME caret position so the composition window appears near the text cursor.
pub fn set_ime_caret_position(x: i32, y: i32) {
    IME_CARET_POS.with(|p| *p.borrow_mut() = (x, y));
}

/// Set the desired cursor style for the capture overlay.
/// Accepts IDC_CROSS, IDC_ARROW, IDC_SIZEALL, etc.
pub fn set_overlay_cursor(cursor: PCWSTR) {
    DESIRED_CURSOR.with(|c| *c.borrow_mut() = cursor);
}

// ─── Per-monitor overlay window ──────────────────────────────────────

pub struct OverlayWindow {
    pub hwnd: HWND,
    pub monitor_info: monitor::MonitorInfo,
    dc: HDC,
    mem_dc: HDC,
    dib_bits: *mut u8,
}

unsafe impl Send for OverlayWindow {}

impl OverlayWindow {
    /// Paint `pixmap` (tiny-skia premultiplied RGBA) via UpdateLayeredWindow.
    pub fn present(&self, pixmap: &tiny_skia::Pixmap) {
        let w = pixmap.width() as i32;
        let h = pixmap.height() as i32;

        // Copy pixmap data into DIB section, converting RGBA → BGRA.
        let data = pixmap.data();
        let dst = unsafe { std::slice::from_raw_parts_mut(self.dib_bits, (w * h * 4) as usize) };
        for i in (0..dst.len()).step_by(4) {
            dst[i]     = data[i + 2]; // B
            dst[i + 1] = data[i + 1]; // G
            dst[i + 2] = data[i];     // R
            dst[i + 3] = data[i + 3]; // A
        }

        let pt_src = POINT { x: 0, y: 0 };
        let pt_dst = POINT {
            x: self.monitor_info.x,
            y: self.monitor_info.y,
        };
        let sz = windows::Win32::Foundation::SIZE { cx: w, cy: h };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                Some(self.dc),
                Some(&pt_dst),
                Some(&sz),
                Some(self.mem_dc),
                Some(&pt_src),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                UPDATE_LAYERED_WINDOW_FLAGS(2), // ULW_ALPHA
            );
        }
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = DeleteDC(self.mem_dc);
            let _ = ReleaseDC(None, self.dc);
        }
    }
}

// ─── Overlay manager ─────────────────────────────────────────────────

pub struct CaptureOverlay {
    pub windows: Vec<OverlayWindow>,
    class_registered: bool,
}

impl CaptureOverlay {
    pub fn new() -> Self {
        Self {
            windows: Vec::new(),
            class_registered: false,
        }
    }

    /// Create one overlay window per monitor.
    pub fn show(&mut self) {
        if !self.class_registered {
            register_overlay_class();
            self.class_registered = true;
        }

        // Clear any stale events from a previous session.
        OVERLAY_EVENTS.with(|q| q.borrow_mut().clear());

        self.windows.clear();

        // Use Per-Monitor V2 DPI awareness so that monitor dimensions and
        // window coordinates are in physical pixels — prevents size mismatch
        // on high-DPI displays.
        let old_dpi_ctx = unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        };

        let monitors = monitor::enumerate_monitors();
        for mon in &monitors {
            if let Some(ow) = create_overlay_window(mon) {
                self.windows.push(ow);
            }
        }

        unsafe { SetThreadDpiAwarenessContext(old_dpi_ctx); }

        // Give the first overlay window keyboard focus.
        if let Some(first) = self.windows.first() {
            unsafe {
                let _ = SetForegroundWindow(first.hwnd);
                SetFocus(Some(first.hwnd));
            }
        }
    }

    /// Destroy all overlay windows.
    pub fn hide(&mut self) {
        self.windows.clear();
    }

    pub fn is_active(&self) -> bool {
        !self.windows.is_empty()
    }

    /// Raise all overlay windows to the top of the topmost z-order band.
    /// Call this after any sticker z-order reapply to keep the capture
    /// overlay above sticker windows.
    pub fn raise_to_top(&self) {
        for ow in &self.windows {
            unsafe {
                let _ = SetWindowPos(
                    ow.hwnd,
                    Some(HWND_TOPMOST),
                    0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    /// Find the overlay window index that contains the given screen coordinate.
    pub fn window_at(&self, x: i32, y: i32) -> Option<usize> {
        self.windows.iter().position(|ow| {
            let m = &ow.monitor_info;
            x >= m.x && x < m.x + m.w && y >= m.y && y < m.y + m.h
        })
    }

    /// Get combined virtual desktop bounds.
    pub fn virtual_bounds(&self) -> (i32, i32, i32, i32) {
        if self.windows.is_empty() {
            return (0, 0, 1920, 1080);
        }
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for ow in &self.windows {
            let m = &ow.monitor_info;
            min_x = min_x.min(m.x);
            min_y = min_y.min(m.y);
            max_x = max_x.max(m.x + m.w);
            max_y = max_y.max(m.y + m.h);
        }
        (min_x, min_y, max_x - min_x, max_y - min_y)
    }

    /// Collect all overlay window handles (for filtering in element detection).
    pub fn overlay_hwnds(&self) -> Vec<isize> {
        self.windows.iter().map(|ow| ow.hwnd.0 as isize).collect()
    }

    /// Get the overlay HWND that contains the given screen-space point.
    pub fn hwnd_at(&self, x: i32, y: i32) -> Option<HWND> {
        for ow in &self.windows {
            let m = &ow.monitor_info;
            if x >= m.x && x < m.x + m.w && y >= m.y && y < m.y + m.h {
                return Some(ow.hwnd);
            }
        }
        self.windows.first().map(|ow| ow.hwnd)
    }

    /// Temporarily toggle `WS_EX_TRANSPARENT` on all overlay windows so that
    /// `WindowFromPoint` / `ElementFromPoint` can see through to the desktop.
    pub fn set_passthrough(&self, passthrough: bool) {
        for ow in &self.windows {
            unsafe {
                let style = GetWindowLongW(ow.hwnd, GWL_EXSTYLE);
                let new_style = if passthrough {
                    style | WS_EX_TRANSPARENT.0 as i32
                } else {
                    style & !(WS_EX_TRANSPARENT.0 as i32)
                };
                SetWindowLongW(ow.hwnd, GWL_EXSTYLE, new_style);
            }
        }
    }

    /// Toggle topmost z-order on all overlay windows.
    ///
    /// While editing text we want the IME candidate window (which is itself
    /// topmost, owned by `TextInputHost.exe`) to render on top of the
    /// overlay.  Lowering the overlay out of the topmost band during text
    /// editing is the most reliable way to make that work across both the
    /// classic IMM IME pipeline and modern TSF IMEs.
    pub fn set_topmost(&self, topmost: bool) {
        let z = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        for ow in &self.windows {
            unsafe {
                let _ = SetWindowPos(
                    ow.hwnd,
                    Some(z),
                    0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    /// Pump Win32 messages for all overlay windows so that the window proc fires.
    pub fn pump_messages(&self) {
        unsafe {
            let mut msg = MSG::default();
            for ow in &self.windows {
                while PeekMessageW(&mut msg, Some(ow.hwnd), 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    let _ = DispatchMessageW(&msg);
                }
            }
        }
    }

    /// Drain all pending overlay events collected by the window proc.
    pub fn poll_events(&self) -> Vec<OverlayEvent> {
        OVERLAY_EVENTS.with(|q| std::mem::take(&mut *q.borrow_mut()))
    }
}

// ─── Window class registration ────��──────────────────────────────────

const OVERLAY_CLASS: PCWSTR = w!("WonderPinCaptureOverlay");

fn register_overlay_class() {
    unsafe {
        let hinstance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
            .unwrap_or_default();

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: OVERLAY_CLASS,
            // Leave hCursor null so WM_SETCURSOR has full control and the
            // system never resets to a class cursor, avoiding flicker.
            hCursor: HCURSOR::default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

fn create_overlay_window(mon: &monitor::MonitorInfo) -> Option<OverlayWindow> {
    unsafe {
        let hinstance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
            .unwrap_or_default();

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            OVERLAY_CLASS,
            w!(""),
            WS_POPUP | WS_VISIBLE,
            mon.x,
            mon.y,
            mon.w,
            mon.h,
            None,
            None,
            Some(hinstance.into()),
            None,
        ).ok()?;

        let dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(dc));

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: mon.w,
                biHeight: -mon.h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let dib = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .ok()?;
        SelectObject(mem_dc, dib.into());

        Some(OverlayWindow {
            hwnd,
            monitor_info: mon.clone(),
            dc,
            mem_dc,
            dib_bits: bits as *mut u8,
        })
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
        | WM_MBUTTONDOWN | WM_MBUTTONUP => {
            let mut pt = POINT::default();
            unsafe { let _ = GetCursorPos(&mut pt); }
            let event = match msg {
                WM_MOUSEMOVE => OverlayEvent::MouseMove { x: pt.x, y: pt.y },
                WM_LBUTTONDOWN => OverlayEvent::MouseDown { x: pt.x, y: pt.y, button: MouseButton::Left },
                WM_LBUTTONUP => OverlayEvent::MouseUp { x: pt.x, y: pt.y, button: MouseButton::Left },
                WM_RBUTTONDOWN => OverlayEvent::MouseDown { x: pt.x, y: pt.y, button: MouseButton::Right },
                WM_RBUTTONUP => OverlayEvent::MouseUp { x: pt.x, y: pt.y, button: MouseButton::Right },
                WM_MBUTTONDOWN => OverlayEvent::MouseDown { x: pt.x, y: pt.y, button: MouseButton::Middle },
                WM_MBUTTONUP => OverlayEvent::MouseUp { x: pt.x, y: pt.y, button: MouseButton::Middle },
                _ => unreachable!(),
            };
            push_overlay_event(event);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = (wparam.0 >> 16) as i16 as i32;
            let mut pt = POINT::default();
            unsafe { let _ = GetCursorPos(&mut pt); }
            push_overlay_event(OverlayEvent::Scroll { delta, x: pt.x, y: pt.y });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            push_overlay_event(OverlayEvent::KeyDown { vk });
            LRESULT(0)
        }
        WM_KEYUP => {
            let vk = wparam.0 as u32;
            push_overlay_event(OverlayEvent::KeyUp { vk });
            LRESULT(0)
        }
        WM_CHAR => {
            let code = wparam.0 as u32;
            if let Some(ch) = char::from_u32(code) {
                push_overlay_event(OverlayEvent::CharInput { ch });
            }
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            // Position the IME composition window near the active text caret.
            let (cx, cy) = IME_CARET_POS.with(|p| *p.borrow());
            unsafe {
                let himc = ImmGetContext(hwnd);
                if !himc.is_invalid() {
                    let cf = COMPOSITIONFORM {
                        dwStyle: CFS_POINT,
                        ptCurrentPos: POINT { x: cx, y: cy },
                        ..Default::default()
                    };
                    let _ = ImmSetCompositionWindow(himc, &cf);
                    // Position all candidate list slots near the caret.
                    for idx in 0..4u32 {
                        let cand = CANDIDATEFORM {
                            dwIndex: idx,
                            dwStyle: CFS_CANDIDATEPOS,
                            ptCurrentPos: POINT { x: cx, y: cy + 24 },
                            ..Default::default()
                        };
                        let _ = ImmSetCandidateWindow(himc, &cand);
                    }
                    let _ = ImmReleaseContext(hwnd, himc);
                }
                // Start a brief timer to raise IME windows above the overlay.
                let _ = SetTimer(Some(hwnd), IME_RAISE_TIMER_ID, 50, None);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_IME_COMPOSITION => {
            // Reposition the composition window on every update to track
            // the caret position if it changes during composition.
            let (cx, cy) = IME_CARET_POS.with(|p| *p.borrow());
            unsafe {
                let himc = ImmGetContext(hwnd);
                if !himc.is_invalid() {
                    let cf = COMPOSITIONFORM {
                        dwStyle: CFS_POINT,
                        ptCurrentPos: POINT { x: cx, y: cy },
                        ..Default::default()
                    };
                    let _ = ImmSetCompositionWindow(himc, &cf);
                    let _ = ImmReleaseContext(hwnd, himc);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_IME_ENDCOMPOSITION => {
            // Stop the raise timer when composition ends.
            unsafe {
                let _ = KillTimer(Some(hwnd), IME_RAISE_TIMER_ID);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_IME_NOTIFY => {
            // When the IME opens or changes a candidate window, ensure it
            // renders above our WS_EX_TOPMOST overlay.
            let cmd = wparam.0 as u32;
            // IMN_OPENCANDIDATE = 0x0005, IMN_CHANGECANDIDATE = 0x0009
            if cmd == 0x0005 || cmd == 0x0009 {
                raise_ime_windows();
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TIMER => {
            let timer_id = wparam.0;
            if timer_id == IME_RAISE_TIMER_ID {
                raise_ime_windows();
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SETCURSOR => {
            unsafe {
                let desired = DESIRED_CURSOR.with(|c| *c.borrow());
                if let Ok(cursor) = LoadCursorW(None, desired) {
                    SetCursor(Some(cursor));
                }
            }
            LRESULT(1)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
