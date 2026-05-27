// window_host.rs — Single eframe host for Settings and Debug windows.
//
// Strategy:
//   • One eframe::run_native() call lives forever on a background thread.
//   • CancelClose is sent EVERY frame so the event loop can never exit.
//   • When no panel is active the OS window is hidden via Visible(false).
//   • Problem: hidden windows receive no WM_PAINT → eframe's update()
//     stops running → mode changes are never picked up.
//   • Solution: the main thread stores the HWND and uses Win32 ShowWindow
//     + InvalidateRect to force the hidden window visible and repaint,
//     which restarts the update() cycle.  update() then handles the rest.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use eframe::egui;

use super::{debug_window, settings_window};
use crate::config::AppConfig;

#[cfg(target_os = "windows")]
use windows::Win32::Foundation::HWND;
#[cfg(target_os = "windows")]
use windows::Win32::Graphics::Gdi::InvalidateRect;
#[cfg(target_os = "windows")]
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetForegroundWindow, ShowWindow, SW_HIDE, SW_SHOW,
};
#[cfg(target_os = "windows")]
use windows::core::PCWSTR;

// ── Mode constants ──────────────────────────────────────

const MODE_IDLE: u8 = 0;
const MODE_SETTINGS: u8 = 1;
const MODE_DEBUG: u8 = 2;

fn mode_name(m: u8) -> &'static str {
    match m {
        MODE_IDLE => "IDLE",
        MODE_SETTINGS => "SETTINGS",
        MODE_DEBUG => "DEBUG",
        _ => "???",
    }
}

// ── Shared state ────────────────────────────────────────

static REQUESTED_MODE: AtomicU8 = AtomicU8::new(MODE_IDLE);
static ACTIVE_MODE: AtomicU8 = AtomicU8::new(MODE_IDLE);
static HOST_ALIVE: AtomicBool = AtomicBool::new(false);
/// The Win32 HWND of the eframe host window, captured on first frame.
static HOST_HWND: AtomicIsize = AtomicIsize::new(0);
static PENDING_SETTINGS: OnceLock<Mutex<Option<settings_window::SettingsApp>>> = OnceLock::new();
static EGUI_CTX: OnceLock<Mutex<Option<egui::Context>>> = OnceLock::new();

fn pending_settings() -> &'static Mutex<Option<settings_window::SettingsApp>> {
    PENDING_SETTINGS.get_or_init(|| Mutex::new(None))
}

fn ctx_store() -> &'static Mutex<Option<egui::Context>> {
    EGUI_CTX.get_or_init(|| Mutex::new(None))
}

fn wake_host() {
    if let Ok(guard) = ctx_store().lock() {
        if let Some(ctx) = guard.as_ref() {
            ctx.request_repaint();
        }
    }
}

/// Make the host window visible at OS level + force a repaint.
/// This is critical because a Visible(false) window does NOT receive
/// WM_PAINT, so eframe's update() never runs.  By calling ShowWindow
/// + InvalidateRect from the main thread we restart the paint cycle.
#[cfg(target_os = "windows")]
fn force_show_hwnd() {
    let raw = HOST_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        eprintln!("[window_host] force_show_hwnd: HWND not yet captured");
        return;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(Some(hwnd), None, false);
        let _ = SetForegroundWindow(hwnd);
    }
    eprintln!("[window_host] force_show_hwnd: done");
}

#[cfg(not(target_os = "windows"))]
fn force_show_hwnd() {}

/// Hide the host window at OS level.
#[cfg(target_os = "windows")]
fn force_hide_hwnd() {
    let raw = HOST_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let hwnd = HWND(raw as *mut _);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

#[cfg(not(target_os = "windows"))]
fn force_hide_hwnd() {}

// ── Public API (main thread) ────────────────────────────

pub fn show_settings(config: &AppConfig) {
    eprintln!(
        "[window_host] show_settings  HOST_ALIVE={}",
        HOST_ALIVE.load(Ordering::SeqCst)
    );
    let app = settings_window::SettingsApp::from_config(config);
    if let Ok(mut guard) = pending_settings().lock() {
        *guard = Some(app);
    }
    REQUESTED_MODE.store(MODE_SETTINGS, Ordering::SeqCst);
    ensure_host_started();
    // Force the window visible at OS level so WM_PAINT resumes.
    force_show_hwnd();
    wake_host();
}

pub fn toggle_debug() {
    let current = ACTIVE_MODE.load(Ordering::SeqCst);
    eprintln!(
        "[window_host] toggle_debug  current={}  HOST_ALIVE={}",
        mode_name(current),
        HOST_ALIVE.load(Ordering::SeqCst)
    );
    if current == MODE_DEBUG {
        REQUESTED_MODE.store(MODE_IDLE, Ordering::SeqCst);
    } else {
        REQUESTED_MODE.store(MODE_DEBUG, Ordering::SeqCst);
        // Force the window visible at OS level so WM_PAINT resumes.
        force_show_hwnd();
    }
    ensure_host_started();
    wake_host();
}

// ── Internal ────────────────────────────────────────────

fn ensure_host_started() {
    if HOST_ALIVE
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        eprintln!("[window_host] host already alive — skipping spawn");
        return;
    }

    if let Ok(mut guard) = ctx_store().lock() {
        *guard = None;
    }

    eprintln!("[window_host] spawning host thread …");
    std::thread::spawn(move || {
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                eprintln!("[window_host] Guard::drop — host thread is ending!");
                if let Ok(mut guard) = ctx_store().lock() {
                    *guard = None;
                }
                HOST_HWND.store(0, Ordering::SeqCst);
                HOST_ALIVE.store(false, Ordering::SeqCst);
                ACTIVE_MODE.store(MODE_IDLE, Ordering::SeqCst);
                REQUESTED_MODE.store(MODE_IDLE, Ordering::SeqCst);
                settings_window::force_close_state();
                debug_window::force_close_state();
            }
        }
        let _guard = Guard;

        let initial_mode = REQUESTED_MODE.load(Ordering::SeqCst);
        eprintln!(
            "[window_host] initial_mode = {}",
            mode_name(initial_mode)
        );

        let (title, size, min_size) = match initial_mode {
            MODE_SETTINGS => (
                "WonderPin Settings",
                [780.0f32, 640.0],
                [600.0f32, 500.0],
            ),
            MODE_DEBUG => (
                "WonderPin Debug \u{2014} Undo History",
                [340.0f32, 480.0],
                [260.0f32, 200.0],
            ),
            _ => ("WonderPin", [780.0, 640.0], [260.0, 200.0]),
        };

        // Pin this thread to Per-Monitor V2 DPI awareness so that the
        // eframe/winit event loop cannot change the process-wide DPI
        // context, which would cause sticker windows on the main thread
        // to resize unexpectedly.
        #[cfg(target_os = "windows")]
        unsafe {
            use windows::Win32::UI::HiDpi::{
                SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            };
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }

        let options = eframe::NativeOptions {
            event_loop_builder: Some(Box::new(|builder| {
                #[cfg(target_os = "windows")]
                {
                    use winit::platform::windows::EventLoopBuilderExtWindows;
                    builder.with_any_thread(true);
                    // Do NOT let winit set process-wide DPI awareness —
                    // that would break sticker windows on the main thread.
                    // Thread-level DPI is already pinned to Per-Monitor V2 above.
                    builder.with_dpi_aware(false);
                }
            })),
            viewport: crate::utils::app_icon::apply_viewport_icon(
                egui::ViewportBuilder::default()
                    .with_inner_size(size)
                    .with_min_inner_size(min_size)
                    .with_always_on_top()
                    .with_title(title),
            ),
            ..Default::default()
        };

        let title_for_find = title.to_string();
        eprintln!("[window_host] calling eframe::run_native …");
        let res = eframe::run_native(
            "WonderPin UI Host",
            options,
            Box::new(move |cc| {
                settings_window::configure_style(&cc.egui_ctx);
                if let Ok(mut guard) = ctx_store().lock() {
                    *guard = Some(cc.egui_ctx.clone());
                }
                // Capture the HWND via FindWindowW so the main thread can
                // call ShowWindow/InvalidateRect on the hidden window later.
                #[cfg(target_os = "windows")]
                {
                    let wide: Vec<u16> = title_for_find
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    let hwnd = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(wide.as_ptr())) };
                    if let Ok(h) = hwnd {
                        if !h.is_invalid() {
                            HOST_HWND.store(h.0 as isize, Ordering::SeqCst);
                            eprintln!("[window_host] captured HWND = {:?}", h.0);
                        } else {
                            eprintln!("[window_host] FindWindowW returned invalid HWND");
                        }
                    } else {
                        eprintln!("[window_host] FindWindowW failed");
                    }
                }
                eprintln!("[window_host] HostApp created inside eframe");
                Ok(Box::new(HostApp::new()))
            }),
        );
        match &res {
            Ok(()) => eprintln!("[window_host] run_native returned Ok"),
            Err(e) => eprintln!("[window_host] run_native returned Err: {e}"),
        }
    });
}

// ── Host App ────────────────────────────────────────────

struct HostApp {
    settings: Option<settings_window::SettingsApp>,
    debug: debug_window::DebugApp,
    current_mode: u8,
    frame_count: u64,
}

impl HostApp {
    fn new() -> Self {
        let initial_mode = REQUESTED_MODE.load(Ordering::SeqCst);
        let settings = if initial_mode == MODE_SETTINGS {
            pending_settings().lock().ok().and_then(|mut g| g.take())
        } else {
            None
        };

        match initial_mode {
            MODE_SETTINGS => settings_window::set_open(true),
            MODE_DEBUG => debug_window::set_open(true),
            _ => {}
        }
        ACTIVE_MODE.store(initial_mode, Ordering::SeqCst);

        Self {
            settings,
            debug: debug_window::DebugApp::default(),
            current_mode: initial_mode,
            frame_count: 0,
        }
    }

    fn leave_current_mode(&mut self) {
        match self.current_mode {
            MODE_SETTINGS => {
                if let Some(s) = &self.settings {
                    s.apply_settings();
                }
                settings_window::emit_closed_once();
            }
            MODE_DEBUG => {
                debug_window::set_open(false);
            }
            _ => {}
        }
    }

    fn switch_mode(&mut self, new_mode: u8, ctx: &egui::Context) {
        if new_mode == self.current_mode {
            return;
        }

        eprintln!(
            "[window_host] switch_mode {} → {}  (frame {})",
            mode_name(self.current_mode),
            mode_name(new_mode),
            self.frame_count,
        );

        self.leave_current_mode();

        match new_mode {
            MODE_IDLE => {
                // Hide via Win32 directly — Visible(false) would also work
                // but we need force_hide for consistency.
                force_hide_hwnd();
            }
            MODE_SETTINGS => {
                if let Some(new_app) = pending_settings().lock().ok().and_then(|mut g| g.take()) {
                    self.settings = Some(new_app);
                }
                settings_window::set_open(true);
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(
                    "WonderPin Settings".into(),
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(
                    [600.0, 500.0].into(),
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                    [780.0, 640.0].into(),
                ));
                // Visibility is handled by force_show_hwnd() on main thread.
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            MODE_DEBUG => {
                debug_window::set_open(true);
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(
                    "WonderPin Debug \u{2014} Undo History".into(),
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(
                    [260.0, 200.0].into(),
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                    [340.0, 480.0].into(),
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            _ => {}
        }

        self.current_mode = new_mode;
        ACTIVE_MODE.store(new_mode, Ordering::SeqCst);
    }
}

impl eframe::App for HostApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame_count += 1;

        // ── Periodic repaint so we stay responsive while minimized ──
        ctx.request_repaint_after(Duration::from_millis(100));

        // ── ALWAYS cancel any pending close — keep the event loop alive ──
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);

        // ── Check for mode-change requests ──
        let requested = REQUESTED_MODE.load(Ordering::SeqCst);
        if requested != self.current_mode {
            self.switch_mode(requested, ctx);
        }

        // ── Handle the OS close button — minimize instead of destroy ──
        if ctx.input(|i| i.viewport().close_requested()) {
            eprintln!(
                "[window_host] close_requested!  mode={}  frame={}",
                mode_name(self.current_mode),
                self.frame_count,
            );
            // CancelClose was already sent above.
            if self.current_mode != MODE_IDLE {
                self.leave_current_mode();
                self.current_mode = MODE_IDLE;
                ACTIVE_MODE.store(MODE_IDLE, Ordering::SeqCst);
                REQUESTED_MODE.store(MODE_IDLE, Ordering::SeqCst);
                force_hide_hwnd();
            }
        }

        // ── Render the active panel ──
        match self.current_mode {
            MODE_SETTINGS => {
                if let Some(settings) = &mut self.settings {
                    settings.render_ui(ctx);
                }
            }
            MODE_DEBUG => {
                self.debug.render_ui(ctx);
            }
            _ => {} // IDLE — nothing to render
        }

        // Periodic heartbeat log (every ~10 s at 100 ms repaint interval)
        if self.frame_count % 100 == 0 {
            eprintln!(
                "[window_host] heartbeat  frame={}  mode={}",
                self.frame_count,
                mode_name(self.current_mode),
            );
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        eprintln!(
            "[window_host] on_exit!  frame={}  — event loop is dying",
            self.frame_count,
        );
        if let Some(s) = &self.settings {
            s.apply_settings();
        }
        settings_window::emit_closed_once();
        debug_window::force_close_state();
    }
}
