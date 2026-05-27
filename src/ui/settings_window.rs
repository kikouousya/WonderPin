// settings_ui.rs - 完整重写

use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use crate::config::{AppConfig, HotkeyDefault};
use crate::utils::localize::{
    LANG_EN, LANG_ZH_CN, hotkey_action_label, normalize_lang, pointer_action_label, tr,
};

// ── 公共事件接口（保持与原代码兼容）──────────────────────

#[derive(Debug, Clone)]
pub struct SettingsApply {
    pub pointer_modifiers: HashMap<String, String>,
    pub hotkeys: HashMap<String, HotkeyDefault>,
    pub language: String,
    pub group_theme_cycle: bool,
    pub group_theme_palette: Vec<u32>,
    pub rclick_longpress_ms: u32,
    pub preview_zoom: f32,
    pub detail_inspect_window_factor: f32,
    pub detail_inspect_view_factor: f32,
    pub thumbnail_size: u32,
    pub layout_overlap_ratio: f32,
    pub layout_mode: String,
    pub layout_spacing: f32,
    pub layout_container_tolerance: f32,
    pub layout_weight_iters: usize,
    pub layout_aspect_probes: usize,
    pub layout_similar_area_weight: f32,
    pub penalty_container_change: f32,
    pub penalty_area_similarity: f32,
    pub penalty_fill_gap: f32,
}

#[derive(Debug, Clone)]
pub enum SettingsEvent {
    Updated(SettingsApply),
    Applied(SettingsApply),
    Closed,
}

use crate::sticker::sticker_core::LayoutMode;
use crate::t;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use strum::IntoEnumIterator;

static EVENT_QUEUE: OnceLock<Mutex<Vec<SettingsEvent>>> = OnceLock::new();
static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);
static THREAD_ALIVE: AtomicBool = AtomicBool::new(false);
/// Signal from the main thread to the eframe thread to re-show the window.
static SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);
/// The Win32 HWND of the settings window, captured on first frame.
static SETTINGS_HWND: AtomicIsize = AtomicIsize::new(0);
/// Stored egui Context so the main thread can wake the hidden event loop.
static EGUI_CTX: OnceLock<Mutex<Option<egui::Context>>> = OnceLock::new();
/// Pending SettingsApp to swap in when re-showing.
static PENDING_APP: OnceLock<Mutex<Option<SettingsApp>>> = OnceLock::new();

fn event_queue() -> &'static Mutex<Vec<SettingsEvent>> {
    EVENT_QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn is_open() -> bool {
    WINDOW_OPEN.load(Ordering::SeqCst)
}

pub(crate) fn set_open(open: bool) {
    WINDOW_OPEN.store(open, Ordering::SeqCst);
}

pub(crate) fn force_close_state() {
    WINDOW_OPEN.store(false, Ordering::SeqCst);
}

/// Safety-net: force-reset the open flag from the main loop when we
/// know the settings window should be closed (e.g. Closed event received).
pub fn reset_open_state() {
    WINDOW_OPEN.store(false, Ordering::SeqCst);
}

pub(crate) fn emit_closed_once() {
    // 仅当从 true -> false 翻转时才发送事件，避免重复
    if WINDOW_OPEN
        .compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        if let Ok(mut q) = event_queue().lock() {
            q.push(SettingsEvent::Closed);
        }
    }
}

fn egui_ctx_store() -> &'static Mutex<Option<egui::Context>> {
    EGUI_CTX.get_or_init(|| Mutex::new(None))
}

fn pending_app_store() -> &'static Mutex<Option<SettingsApp>> {
    PENDING_APP.get_or_init(|| Mutex::new(None))
}

/// Force the settings HWND visible + foreground via Win32.
fn force_show_settings_hwnd() {
    #[cfg(target_os = "windows")]
    {
        let raw = SETTINGS_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::Graphics::Gdi::InvalidateRect;
            use windows::Win32::UI::WindowsAndMessaging::{
                SW_SHOW, SetForegroundWindow, ShowWindow,
            };
            unsafe {
                let hwnd = HWND(raw as *mut _);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = InvalidateRect(Some(hwnd), None, false);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

/// Hide the settings HWND via Win32.
fn force_hide_settings_hwnd() {
    #[cfg(target_os = "windows")]
    {
        let raw = SETTINGS_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
            unsafe {
                let hwnd = HWND(raw as *mut _);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

/// Open the settings window. If it is already visible, this is a no-op.
/// On first call, spawns a persistent eframe thread that stays alive.
/// On subsequent calls, re-shows the hidden window with fresh config.
pub fn show(config: &AppConfig) {
    if WINDOW_OPEN.load(Ordering::SeqCst) {
        return;
    }
    WINDOW_OPEN.store(true, Ordering::SeqCst);

    let app = SettingsApp::from_config(config);

    if THREAD_ALIVE.load(Ordering::SeqCst) {
        // Thread already alive — re-show the hidden window.
        if let Ok(mut guard) = pending_app_store().lock() {
            *guard = Some(app);
        }
        SHOW_REQUESTED.store(true, Ordering::SeqCst);
        // Wake the egui context so logic() runs even while hidden.
        if let Ok(guard) = egui_ctx_store().lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.request_repaint();
            }
        }
        force_show_settings_hwnd();
        return;
    }

    // First call — spawn the eframe thread (it will stay alive forever).
    THREAD_ALIVE.store(true, Ordering::SeqCst);
    if let Ok(mut guard) = pending_app_store().lock() {
        *guard = Some(app);
    }

    std::thread::spawn(move || {
        // Pin this thread to Per-Monitor V2 DPI awareness so that the
        // eframe/winit event loop cannot change the process-wide DPI
        // context, which would cause sticker windows on the main thread
        // to resize unexpectedly.
        #[cfg(target_os = "windows")]
        unsafe {
            use windows::Win32::UI::HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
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
                    .with_inner_size([1100.0, 820.0])
                    .with_min_inner_size([900.0, 640.0])
                    .with_always_on_top()
                    .with_title("WonderPin Settings"),
            ),
            ..Default::default()
        };

        let _ = eframe::run_native(
            "WonderPin Settings",
            options,
            Box::new(move |cc| {
                configure_style(&cc.egui_ctx);
                // Store egui context for external wakeup.
                if let Ok(mut guard) = egui_ctx_store().lock() {
                    *guard = Some(cc.egui_ctx.clone());
                }
                // Capture HWND via FindWindowW.
                #[cfg(target_os = "windows")]
                {
                    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
                    use windows::core::PCWSTR;
                    let title = "WonderPin Settings";
                    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
                    if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(wide.as_ptr())) }
                    {
                        if !hwnd.is_invalid() {
                            SETTINGS_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
                        }
                    }
                }
                let app = pending_app_store()
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take())
                    .unwrap_or_else(|| SettingsApp::from_config(&AppConfig::default()));
                Ok(Box::new(app))
            }),
        );
        // If run_native ever returns (shouldn't normally), clean up.
        THREAD_ALIVE.store(false, Ordering::SeqCst);
        WINDOW_OPEN.store(false, Ordering::SeqCst);
        SETTINGS_HWND.store(0, Ordering::SeqCst);
        if let Ok(mut guard) = egui_ctx_store().lock() {
            *guard = None;
        }
        if let Ok(mut q) = event_queue().lock() {
            q.push(SettingsEvent::Closed);
        }
    });
}

impl eframe::App for SettingsApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // ALWAYS cancel close — the event loop must stay alive forever.
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);

        // Handle user clicking the X button: hide instead of closing.
        if ctx.input(|i| i.viewport().close_requested()) {
            self.apply_settings();
            WINDOW_OPEN.store(false, Ordering::SeqCst);
            if let Ok(mut q) = event_queue().lock() {
                q.push(SettingsEvent::Closed);
            }
            force_hide_settings_hwnd();
        }

        // Handle re-show request from main thread.
        if SHOW_REQUESTED
            .compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            if let Ok(mut guard) = pending_app_store().lock() {
                if let Some(new_app) = guard.take() {
                    *self = new_app;
                }
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        // Keep event loop responsive even while hidden.
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if WINDOW_OPEN.load(Ordering::SeqCst) {
            self.render_ui(ui.ctx());
        }
    }
}

/// Build a `SettingsApply` snapshot from an `AppConfig` (main-thread side).
pub fn snapshot_from_config(config: &AppConfig) -> SettingsApply {
    SettingsApply {
        pointer_modifiers: config.pointer_modifiers.clone(),
        hotkeys: config.hotkeys.clone(),
        language: normalize_lang(&config.language).to_string(),
        group_theme_cycle: config.theme.group_theme_cycle,
        group_theme_palette: config.theme.group_theme_palette.clone(),
        rclick_longpress_ms: config.sticker_defaults.rclick_longpress_ms,
        preview_zoom: config.sticker_defaults.preview_zoom,
        detail_inspect_window_factor: config.sticker_defaults.detail_inspect_window_factor,
        detail_inspect_view_factor: config.sticker_defaults.detail_inspect_view_factor,
        layout_overlap_ratio: config.sticker_defaults.layout_overlap_ratio,
        thumbnail_size: config.sticker_defaults.thumbnail_size,
        layout_mode: config.sticker_defaults.layout_mode.clone(),
        layout_spacing: config.sticker_defaults.layout_spacing,
        layout_container_tolerance: config.sticker_defaults.layout_container_tolerance,
        layout_weight_iters: config.sticker_defaults.layout_weight_iters,
        layout_aspect_probes: config.sticker_defaults.layout_aspect_probes,
        layout_similar_area_weight: config.sticker_defaults.layout_similar_area_weight,
        penalty_container_change: config.sticker_defaults.penalty_container_change,
        penalty_area_similarity: config.sticker_defaults.penalty_area_similarity,
        penalty_fill_gap: config.sticker_defaults.penalty_fill_gap,
    }
}

pub fn poll_events() -> Vec<SettingsEvent> {
    if let Ok(mut q) = event_queue().lock() {
        std::mem::take(&mut *q)
    } else {
        Vec::new()
    }
}

pub fn pump_messages() {
    // egui 在自己的线程中运行事件循环，这里无需手动 pump
}

// ── 常量 ──────────────────────────────────────────────

const PTR_ACTIONS: &[&str] = &[
    // Viewport operations (single group — must stay consecutive so the
    // group header is rendered only once).
    "box_select",
    "select_sticker",
    "rotate_scale",
    "scroll_zoom",
    "scroll_opacity",
    "drag_zoom",
    "pan_window",
    // In-window operations
    "zoom_in_window",
    "pan_in_window",
    "scroll_zoom_in_window",
    "drag_zoom_in_window",
    "drag_rotate_in_window",
    // Touch pinch operations
    "pinch_scale_rotate_in_window",
    "pinch_scale_rotate_window",
    // Edge operations
    "edge_resize_aspect",
    "edge_resize_deform",
    "edge_crop",
    // Other operations
    "preview_overlay",
    "detail_inspect",
    "group_enlarge",
    "close_sticker",
    "thumbnail_toggle",
    "mirror_click",
    "mirror_vertical_click",
    "rotate_90_click",
    "rotate_ccw_90_click",
    "reset_rotate_flip_click",
    "reset_transform_click",
    "reset_inner_transform_click",
    // NOTE: legacy touch_one_finger / touch_two_finger actions are intentionally
    // hidden from the UI. Touch is now expressed by binding the OneFinger /
    // TwoFinger / ThreeFinger "button" tokens to the regular drag/click
    // actions above. Existing touch_* values in config are preserved untouched
    // so that touch.rs continues to honor them until Phase 3 dispatch lands.
];

const HOTKEY_ACTIONS: &[&str] = &[
    "paste_sticker",
    "capture_free_rect",
    // "capture_window",
    "capture_repeat_last",
    // "capture_delayed",
    "toggle_solo",
    "hide_selected",
    "show_all_hidden",
    "toggle_layout",
    "open_folder_tree",
    "group_selected",
    "ungroup_selected",
    "delete_selected",
    "reset_rotate_flip_selected",
    "rotate_selected",
    "rotate_ccw_selected",
    "mirror_selected",
    "reset_transform_selected",
    "reset_inner_transform_selected",
];

// Buttons available for drag-style actions. Op selector is forced to Drag.
const MOUSE_OPTIONS_DRAG: &[&str] = &[
    "None",
    "LButton",
    "RButton",
    "MButton",
    "XButton1",
    "XButton2",
    "OneFinger",
    "TwoFinger",
    "ThreeFinger",
];
// Buttons available for click-style actions. Op selector controls the suffix
// (single click / double click / long press) and is encoded into the binding
// string as "", "Dbl", or "Long" respectively.
const MOUSE_OPTIONS_CLICK: &[&str] = &[
    "None",
    "LButton",
    "RButton",
    "MButton",
    "XButton1",
    "XButton2",
    "OneFinger",
    "TwoFinger",
    "ThreeFinger",
];
// Pinch / two-finger style actions: only None or two/three-finger tokens.
const MOUSE_OPTIONS_PINCH: &[&str] = &[
    "None",
    "TwoFinger",
    "ThreeFinger",
];
const KEY_OPTIONS: &[&str] = &[
    "None",
    "Ctrl",
    "Shift",
    "Space",
    "Ctrl+Shift",
    "Ctrl+Space",
    "Shift+Space",
];

const HOTKEY_BINDING_COL_WIDTH: f32 = 172.0;

// ── 内部状态 ──────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum MainTab {
    General,
    Shortcuts,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShortcutTab {
    Pointer,
    Hotkey,
}

/// Identifies the (action_row, binding_row) currently capturing a hotkey.
#[derive(Clone, Copy, PartialEq, Eq)]
struct HotkeyCaptureTarget {
    action_idx: usize,
    row_idx: usize,
}

/// One pointer action and its list of bindings. Each binding string is the
/// canonical "Button[Op]+Modifier" form (or "None"). Always contains at
/// least one entry so the renderer always has a row to draw.
struct PointerBinding {
    action: &'static str,
    bindings: Vec<String>,
}

/// One hotkey action and its list of key-binding strings (one per row).
struct HotkeyBinding {
    action: &'static str,
    bindings: Vec<String>,
    global: bool,
}

fn ensure_one(v: Vec<String>) -> Vec<String> {
    if v.is_empty() { vec!["None".to_string()] } else { v }
}

/// Decompose a pointer binding string into editable parts.
fn split_pointer_row(binding: &str) -> (String, String, PointerOp) {
    let (b, k, op) = parse_pointer_full(binding);
    (b.to_string(), k.to_string(), op)
}

pub(crate) struct SettingsApp {
    lang: String,
    lang_idx: usize, // 0 = zh_cn, 1 = en
    main_tab: MainTab,
    shortcut_tab: ShortcutTab,
    pointers: Vec<PointerBinding>,
    hotkeys: Vec<HotkeyBinding>,
    default_pointer_modifiers: HashMap<String, String>,
    default_hotkeys: HashMap<String, HotkeyDefault>,
    initial_snapshot: SettingsApply,
    capturing_hotkey: Option<HotkeyCaptureTarget>,
    hotkey_conflict_message: Option<String>,
    group_theme_cycle: bool,
    group_theme_palette: Vec<u32>,
    // Preview / inspect settings
    rclick_longpress_ms: u32,
    preview_zoom: f32,
    detail_inspect_window_factor: f32,
    detail_inspect_view_factor: f32,
    thumbnail_size: u32,
    // Layout settings
    layout_overlap_ratio: f32,
    layout_mode_idx: usize,
    layout_spacing: f32,
    layout_container_tolerance: f32,
    layout_weight_iters: usize,
    layout_aspect_probes: usize,
    layout_similar_area_weight: f32,
    penalty_container_change: f32,
    penalty_area_similarity: f32,
    penalty_fill_gap: f32,
}

impl SettingsApp {
    pub(crate) fn from_config(config: &AppConfig) -> Self {
        let lang = normalize_lang(&config.language).to_string();
        let lang_idx = if lang == LANG_ZH_CN { 0 } else { 1 };

        let pointers = PTR_ACTIONS
            .iter()
            .map(|&action| {
                let value = config
                    .pointer_modifiers
                    .get(action)
                    .cloned()
                    .unwrap_or_default();
                let mut bindings: Vec<String> = split_multi_bindings(&value);
                if bindings.is_empty() {
                    bindings.push("None".to_string());
                }
                PointerBinding { action, bindings }
            })
            .collect();

        let hotkeys = HOTKEY_ACTIONS
            .iter()
            .map(|&action| {
                let hk = config
                    .hotkeys
                    .get(action)
                    .cloned()
                    .unwrap_or(HotkeyDefault {
                        key: String::new(),
                        global: false,
                    });
                let bindings = ensure_one(split_multi_bindings(&hk.key));
                HotkeyBinding {
                    action,
                    bindings,
                    global: hk.global,
                }
            })
            .collect();

        let defaults = AppConfig::default();

        let initial_snapshot = SettingsApply {
            pointer_modifiers: config.pointer_modifiers.clone(),
            hotkeys: config.hotkeys.clone(),
            language: normalize_lang(&config.language).to_string(),
            group_theme_cycle: config.theme.group_theme_cycle,
            group_theme_palette: config.theme.group_theme_palette.clone(),
            rclick_longpress_ms: config.sticker_defaults.rclick_longpress_ms,
            preview_zoom: config.sticker_defaults.preview_zoom,
            detail_inspect_window_factor: config.sticker_defaults.detail_inspect_window_factor,
            detail_inspect_view_factor: config.sticker_defaults.detail_inspect_view_factor,
            thumbnail_size: config.sticker_defaults.thumbnail_size,
            layout_overlap_ratio: config.sticker_defaults.layout_overlap_ratio,
            layout_mode: config.sticker_defaults.layout_mode.clone(),
            layout_spacing: config.sticker_defaults.layout_spacing,
            layout_container_tolerance: config.sticker_defaults.layout_container_tolerance,
            layout_weight_iters: config.sticker_defaults.layout_weight_iters,
            layout_aspect_probes: config.sticker_defaults.layout_aspect_probes,
            layout_similar_area_weight: config.sticker_defaults.layout_similar_area_weight,
            penalty_container_change: config.sticker_defaults.penalty_container_change,
            penalty_area_similarity: config.sticker_defaults.penalty_area_similarity,
            penalty_fill_gap: config.sticker_defaults.penalty_fill_gap,
        };

        let layout_mode_idx =
            LayoutMode::from_config_str(&config.sticker_defaults.layout_mode).as_idx();

        Self {
            lang,
            lang_idx,
            main_tab: MainTab::General,
            shortcut_tab: ShortcutTab::Pointer,
            pointers,
            hotkeys,
            default_pointer_modifiers: defaults.pointer_modifiers,
            default_hotkeys: defaults.hotkeys,
            initial_snapshot,
            capturing_hotkey: None,
            hotkey_conflict_message: None,
            group_theme_cycle: config.theme.group_theme_cycle,
            group_theme_palette: config.theme.group_theme_palette.clone(),
            rclick_longpress_ms: config.sticker_defaults.rclick_longpress_ms,
            preview_zoom: config.sticker_defaults.preview_zoom,
            detail_inspect_window_factor: config.sticker_defaults.detail_inspect_window_factor,
            detail_inspect_view_factor: config.sticker_defaults.detail_inspect_view_factor,
            thumbnail_size: config.sticker_defaults.thumbnail_size,
            layout_overlap_ratio: config.sticker_defaults.layout_overlap_ratio,
            layout_mode_idx,
            layout_spacing: config.sticker_defaults.layout_spacing,
            layout_container_tolerance: config.sticker_defaults.layout_container_tolerance,
            layout_weight_iters: config.sticker_defaults.layout_weight_iters,
            layout_aspect_probes: config.sticker_defaults.layout_aspect_probes,
            layout_similar_area_weight: config.sticker_defaults.layout_similar_area_weight,
            penalty_container_change: config.sticker_defaults.penalty_container_change,
            penalty_area_similarity: config.sticker_defaults.penalty_area_similarity,
            penalty_fill_gap: config.sticker_defaults.penalty_fill_gap,
        }
    }

    fn validate_hotkey_conflict(&self, lang: &str) -> Option<String> {
        let conflicts = self.hotkey_conflict_indices();
        if conflicts.is_empty() {
            return None;
        }
        Some(tr(lang, "settings.hotkey.conflict"))
    }

    fn hotkey_conflict_indices(&self) -> HashSet<(usize, usize)> {
        let mut by_key: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        for (a_idx, h) in self.hotkeys.iter().enumerate() {
            for (r_idx, raw) in h.bindings.iter().enumerate() {
                if let Some(norm) = normalize_hotkey_binding(raw) {
                    by_key.entry(norm.to_ascii_uppercase()).or_default().push((a_idx, r_idx));
                }
            }
        }
        let mut out = HashSet::new();
        for indices in by_key.values() {
            // A conflict is any time the same key appears in more than one
            // distinct action row. Multiple identical rows on the same action
            // also count (duplicate within action).
            if indices.len() > 1 {
                for k in indices {
                    out.insert(*k);
                }
            }
        }
        out
    }

    /// Set of (action_idx, row_idx) tuples whose pointer binding collides
    /// with any other row across all pointer actions.
    ///
    /// Buckets:
    /// * Edge actions (those whose `pointer_group_key` is
    ///   `settings.pointer_group.edge`) only fire when the cursor sits on a
    ///   sticker edge, so they never compete with body/viewport/preview/in-window
    ///   actions. They still conflict among themselves.
    /// * Touch actions (`pan_window`, `pinch_scale_rotate_*`) only fire from
    ///   touch contacts, never from mouse buttons. Within touch we further
    ///   separate "drag" gestures (parallel finger motion) from "pinch"
    ///   gestures (spread/rotate), so bindings such as `pan_window=TwoFinger`
    ///   and `pinch_scale_rotate_in_window=TwoFinger` don't collide.
    /// * Pure finger-token rows on non-touch actions are ignored entirely,
    ///   because finger contact and mouse buttons never fire together.
    fn pointer_conflict_indices(&self) -> HashSet<(usize, usize)> {
        #[derive(Hash, Eq, PartialEq)]
        enum Bucket {
            // Mouse-driven groups split by interaction mode so that a drag
            // binding and a click/long-press binding sharing the same button
            // do NOT cross-conflict (drag vs click is disambiguated at
            // dispatch time by movement / hold duration).
            MouseDrag,
            MouseClick,
            MouseLong,
            Edge,
            // Touch finger-token bindings, similarly split.
            TouchDrag,
            TouchClick,
            TouchLong,
            TouchPinch,
        }
        let mut by_key: HashMap<(Bucket, String), Vec<(usize, usize)>> = HashMap::new();
        for (a_idx, p) in self.pointers.iter().enumerate() {
            let group = pointer_group_key(p.action);
            let is_edge = group == "settings.pointer_group.edge";
            let is_pinch = matches!(
                p.action,
                "pinch_scale_rotate_in_window" | "pinch_scale_rotate_window"
            );
            let action_is_drag = is_drag_pointer_action(p.action);
            for (r_idx, raw) in p.bindings.iter().enumerate() {
                let norm = normalize_pointer_binding(raw);
                if norm.eq_ignore_ascii_case("NONE") {
                    continue;
                }
                let low = norm.to_ascii_lowercase();
                let is_finger_token = low.contains("onefinger")
                    || low.contains("twofinger")
                    || low.contains("threefinger");
                // Long-press bindings (PointerOp::Long, encoded as e.g.
                // "LButtonLong" / "TwoFingerLong") should NOT conflict with
                // single/double click bindings on the same button — the
                // dispatcher disambiguates by hold duration. Keep them in
                // their own buckets.
                let (_, _, op) = parse_pointer_full(raw);
                let is_long = op == PointerOp::Long;
                let bucket = if is_pinch {
                    Bucket::TouchPinch
                } else if is_finger_token {
                    if action_is_drag {
                        Bucket::TouchDrag
                    } else if is_long {
                        Bucket::TouchLong
                    } else {
                        Bucket::TouchClick
                    }
                } else if is_edge {
                    Bucket::Edge
                } else if action_is_drag {
                    Bucket::MouseDrag
                } else if is_long {
                    Bucket::MouseLong
                } else {
                    Bucket::MouseClick
                };
                by_key.entry((bucket, norm)).or_default().push((a_idx, r_idx));
            }
        }
        let mut out = HashSet::new();
        for indices in by_key.values() {
            if indices.len() > 1 {
                for k in indices {
                    out.insert(*k);
                }
            }
        }
        out
    }

    fn build_apply(&self) -> SettingsApply {
        let mut pointer_map = HashMap::new();
        for p in &self.pointers {
            let mut variants: Vec<String> = Vec::new();
            let mut seen = HashSet::new();
            for raw in &p.bindings {
                let (b, k, op) = parse_pointer_full(raw);
                let canon = encode_pointer_full(b, k, op);
                if canon.eq_ignore_ascii_case("none") {
                    continue;
                }
                let norm = normalize_pointer_binding(&canon);
                if seen.insert(norm) {
                    variants.push(canon);
                }
            }
            pointer_map.insert(
                p.action.to_string(),
                if variants.is_empty() { "None".to_string() } else { variants.join(" | ") },
            );
        }

        let mut hotkey_map = HashMap::new();
        for h in &self.hotkeys {
            let mut variants: Vec<String> = Vec::new();
            let mut seen = HashSet::new();
            for raw in &h.bindings {
                if let Some(norm) = normalize_hotkey_binding(raw) {
                    let dedupe = norm.to_ascii_uppercase();
                    if seen.insert(dedupe) {
                        variants.push(norm);
                    }
                }
            }
            let key = if variants.is_empty() { String::new() } else { variants.join(" | ") };
            hotkey_map.insert(
                h.action.to_string(),
                HotkeyDefault { key, global: h.global },
            );
        }

        let language = if self.lang_idx == 0 {
            LANG_ZH_CN
        } else {
            LANG_EN
        }
        .to_string();

        SettingsApply {
            pointer_modifiers: pointer_map,
            hotkeys: hotkey_map,
            language,
            group_theme_cycle: self.group_theme_cycle,
            group_theme_palette: self.group_theme_palette.clone(),
            rclick_longpress_ms: self.rclick_longpress_ms,
            preview_zoom: self.preview_zoom,
            detail_inspect_window_factor: self.detail_inspect_window_factor,
            detail_inspect_view_factor: self.detail_inspect_view_factor,
            thumbnail_size: self.thumbnail_size,
            layout_overlap_ratio: self.layout_overlap_ratio,
            layout_mode: LayoutMode::from_idx(self.layout_mode_idx)
                .as_ref()
                .to_string(),
            layout_spacing: self.layout_spacing,
            layout_container_tolerance: self.layout_container_tolerance,
            layout_weight_iters: self.layout_weight_iters,
            layout_aspect_probes: self.layout_aspect_probes,
            layout_similar_area_weight: self.layout_similar_area_weight,
            penalty_container_change: self.penalty_container_change,
            penalty_area_similarity: self.penalty_area_similarity,
            penalty_fill_gap: self.penalty_fill_gap,
        }
    }

    pub(crate) fn apply_settings(&self) {
        if let Ok(mut q) = event_queue().lock() {
            q.push(SettingsEvent::Applied(self.build_apply()));
        }
    }

    fn emit_updated(&self) {
        if let Ok(mut q) = event_queue().lock() {
            q.push(SettingsEvent::Updated(self.build_apply()));
        }
    }

    fn default_snapshot() -> SettingsApply {
        let defaults = AppConfig::default();
        SettingsApply {
            pointer_modifiers: defaults.pointer_modifiers,
            hotkeys: defaults.hotkeys,
            language: normalize_lang(&defaults.language).to_string(),
            group_theme_cycle: defaults.theme.group_theme_cycle,
            group_theme_palette: defaults.theme.group_theme_palette,
            rclick_longpress_ms: defaults.sticker_defaults.rclick_longpress_ms,
            preview_zoom: defaults.sticker_defaults.preview_zoom,
            detail_inspect_window_factor: defaults.sticker_defaults.detail_inspect_window_factor,
            detail_inspect_view_factor: defaults.sticker_defaults.detail_inspect_view_factor,
            thumbnail_size: defaults.sticker_defaults.thumbnail_size,
            layout_overlap_ratio: defaults.sticker_defaults.layout_overlap_ratio,
            layout_mode: defaults.sticker_defaults.layout_mode,
            layout_spacing: defaults.sticker_defaults.layout_spacing,
            layout_container_tolerance: defaults.sticker_defaults.layout_container_tolerance,
            layout_weight_iters: defaults.sticker_defaults.layout_weight_iters,
            layout_aspect_probes: defaults.sticker_defaults.layout_aspect_probes,
            layout_similar_area_weight: defaults.sticker_defaults.layout_similar_area_weight,
            penalty_container_change: defaults.sticker_defaults.penalty_container_change,
            penalty_area_similarity: defaults.sticker_defaults.penalty_area_similarity,
            penalty_fill_gap: defaults.sticker_defaults.penalty_fill_gap,
        }
    }

    fn restore_from_snapshot(&mut self, snap: &SettingsApply) {
        self.lang = normalize_lang(&snap.language).to_string();
        self.lang_idx = if self.lang == LANG_ZH_CN { 0 } else { 1 };
        self.group_theme_cycle = snap.group_theme_cycle;
        self.group_theme_palette = snap.group_theme_palette.clone();
        self.rclick_longpress_ms = snap.rclick_longpress_ms;
        self.preview_zoom = snap.preview_zoom;
        self.detail_inspect_window_factor = snap.detail_inspect_window_factor;
        self.detail_inspect_view_factor = snap.detail_inspect_view_factor;
        self.thumbnail_size = snap.thumbnail_size;
        self.layout_overlap_ratio = snap.layout_overlap_ratio;
        self.layout_mode_idx = LayoutMode::from_config_str(&*snap.layout_mode).as_idx();
        self.layout_spacing = snap.layout_spacing;
        self.layout_container_tolerance = snap.layout_container_tolerance;
        self.layout_weight_iters = snap.layout_weight_iters;
        self.layout_aspect_probes = snap.layout_aspect_probes;
        self.layout_similar_area_weight = snap.layout_similar_area_weight;
        self.penalty_container_change = snap.penalty_container_change;
        self.penalty_area_similarity = snap.penalty_area_similarity;
        self.penalty_fill_gap = snap.penalty_fill_gap;

        // Restore pointer bindings
        self.pointers = PTR_ACTIONS
            .iter()
            .map(|&action| {
                let value = snap
                    .pointer_modifiers
                    .get(action)
                    .cloned()
                    .unwrap_or_default();
                let bindings = ensure_one(split_multi_bindings(&value));
                PointerBinding { action, bindings }
            })
            .collect();

        // Restore hotkey bindings
        self.hotkeys = HOTKEY_ACTIONS
            .iter()
            .map(|&action| {
                let hk = snap.hotkeys.get(action).cloned().unwrap_or(HotkeyDefault {
                    key: String::new(),
                    global: false,
                });
                let bindings = ensure_one(split_multi_bindings(&hk.key));
                HotkeyBinding {
                    action,
                    bindings,
                    global: hk.global,
                }
            })
            .collect();

        self.hotkey_conflict_message = None;
    }
}

// ── UI rendering (called by window_host) ──────────────

impl SettingsApp {
    /// Called each frame by the window host to render the settings panel.
    pub(crate) fn render_ui(&mut self, ctx: &egui::Context) {
        let lang = if self.lang_idx == 0 {
            LANG_ZH_CN
        } else {
            LANG_EN
        };
        let zh = lang == LANG_ZH_CN;
        let mut changed = false;

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // ── 标题区 ──
                    ui.add_space(8.0);
                    ui.heading(
                        egui::RichText::new(tr(lang, "settings.title"))
                            .size(26.0)
                            .strong(),
                    );
                    ui.label(
                        egui::RichText::new(tr(lang, "settings.hint.layered_tabs"))
                            .size(13.0)
                            .color(egui::Color32::GRAY),
                    );

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(4.0);

                    // ── 主 Tab ──
                    ui.horizontal(|ui| {
                        ui.selectable_value(
                            &mut self.main_tab,
                            MainTab::General,
                            egui::RichText::new(format!(
                                "🛠  {}",
                                tr(lang, "settings.main.general")
                            ))
                            .size(15.0),
                        );
                        ui.selectable_value(
                            &mut self.main_tab,
                            MainTab::Shortcuts,
                            egui::RichText::new(format!(
                                "⌨  {}",
                                tr(lang, "settings.main.shortcuts")
                            ))
                            .size(15.0),
                        );
                    });

                    ui.add_space(6.0);

                    match self.main_tab {
                        MainTab::General => {
                            if self.ui_general(ui, lang, zh) {
                                changed = true;
                            }
                        }
                        MainTab::Shortcuts => {
                            if self.ui_shortcuts(ui, lang, zh) {
                                changed = true;
                            }
                        }
                    }

                    self.hotkey_conflict_message = self.validate_hotkey_conflict(lang);

                    // ── 底部按钮 ──
                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(4.0);

                    if let Some(msg) = &self.hotkey_conflict_message {
                        ui.colored_label(egui::Color32::from_rgb(210, 60, 60), msg);
                        ui.add_space(4.0);
                    }

                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let revert_text = tr(lang, "settings.revert");
                            let restore_defaults_text = tr(lang, "settings.restore_defaults");

                            if ui
                                .button(egui::RichText::new(&revert_text).size(14.0))
                                .clicked()
                            {
                                if let Ok(mut q) = event_queue().lock() {
                                    q.push(SettingsEvent::Updated(self.initial_snapshot.clone()));
                                }
                                self.restore_from_snapshot(&self.initial_snapshot.clone());
                            }

                            if ui
                                .button(egui::RichText::new(&restore_defaults_text).size(14.0))
                                .clicked()
                            {
                                let defaults = Self::default_snapshot();
                                if let Ok(mut q) = event_queue().lock() {
                                    q.push(SettingsEvent::Updated(defaults.clone()));
                                }
                                self.restore_from_snapshot(&defaults);
                            }
                        });
                    });
                });
        });

        if changed && self.hotkey_conflict_message.is_none() {
            self.emit_updated();
        }
    }
}

impl SettingsApp {
    fn ui_general(&mut self, ui: &mut egui::Ui, lang: &str, zh: bool) -> bool {
        let mut changed = false;
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(16))
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(tr(lang, "settings.general.language_title"))
                        .size(16.0)
                        .strong(),
                );
                ui.add_space(4.0);

                let lang_options = [
                    tr(lang, "settings.lang.zh_cn"),
                    tr(lang, "settings.lang.en"),
                ];

                egui::ComboBox::from_label(tr(lang, "settings.language"))
                    .width(220.0)
                    .selected_text(&lang_options[self.lang_idx])
                    .show_ui(ui, |ui| {
                        for (i, opt) in lang_options.iter().enumerate() {
                            let resp = ui.selectable_value(&mut self.lang_idx, i, opt);
                            if resp.changed() {
                                changed = true;
                            }
                        }
                    });

                // 切换语言时实时刷新
                self.lang = if self.lang_idx == 0 {
                    LANG_ZH_CN
                } else {
                    LANG_EN
                }
                .to_string();

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                ui.label(egui::RichText::new("组主题色与循环").size(16.0).strong());
                if ui
                    .checkbox(
                        &mut self.group_theme_cycle,
                        "新建组时按调色板顺序循环主题色",
                    )
                    .changed()
                {
                    changed = true;
                }

                ui.add_space(6.0);
                ui.label("调色板 (支持自由 ColorPicker):");
                egui::Grid::new("group_theme_palette")
                    .num_columns(4)
                    .spacing([8.0, 8.0])
                    .show(ui, |ui| {
                        for (idx, color) in self.group_theme_palette.iter_mut().enumerate() {
                            let mut c32 = color_u32_to_egui(*color);
                            let resp = egui::color_picker::color_edit_button_srgba(
                                ui,
                                &mut c32,
                                egui::color_picker::Alpha::Opaque,
                            );
                            if resp.changed() {
                                *color = egui_to_color_u32(c32);
                                changed = true;
                            }
                            ui.label(format!("#{}", idx + 1));
                            if idx % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });
            });

        // ── Preview / Detail Inspect settings ──
        ui.add_space(12.0);
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(16))
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(tr(lang, "settings.preview_inspect.title"))
                        .size(16.0)
                        .strong(),
                );
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    ui.label(tr(lang, "settings.preview_inspect.longpress_ms"));
                    let resp = ui.add(
                        egui::DragValue::new(&mut self.rclick_longpress_ms)
                            .range(100..=2000)
                            .suffix(" ms")
                            .speed(10),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(tr(lang, "settings.preview_inspect.preview_zoom"));
                    let resp = ui.add(
                        egui::DragValue::new(&mut self.preview_zoom)
                            .range(1.0..=20.0)
                            .suffix("×")
                            .speed(0.1),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(tr(lang, "settings.preview_inspect.inspect_window"));
                    let resp = ui.add(
                        egui::DragValue::new(&mut self.detail_inspect_window_factor)
                            .range(1.0..=5.0)
                            .suffix("×")
                            .speed(0.1),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(tr(lang, "settings.preview_inspect.inspect_view"));
                    let resp = ui.add(
                        egui::DragValue::new(&mut self.detail_inspect_view_factor)
                            .range(1.0..=10.0)
                            .suffix("×")
                            .speed(0.1),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(tr(lang, "settings.preview_inspect.thumbnail_size"));
                    let resp = ui.add(
                        egui::DragValue::new(&mut self.thumbnail_size)
                            .range(16..=512)
                            .suffix(" px")
                            .speed(1),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                });
            });

        // ── Layout settings ──
        ui.add_space(12.0);
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(16))
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.label(egui::RichText::new(t!("排列布局")).size(16.0).strong());
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    ui.label(t!("默认布局算法"));

                    let mut current_mode = LayoutMode::from_idx(self.layout_mode_idx);

                    let combo_resp = egui::ComboBox::from_id_source("layout_mode")
                        .selected_text(current_mode.to_label())
                        .show_ui(ui, |ui| {
                            for mode in LayoutMode::iter() {
                                // 使用 t! 宏来获取翻译后的标签
                                ui.selectable_value(&mut current_mode, mode, t!(mode.as_ref()));
                            }
                        });

                    // 检查是否有变化
                    if current_mode.as_idx() != self.layout_mode_idx {
                        self.layout_mode_idx = current_mode.as_idx();
                        changed = true;
                    }

                    // 在 ComboBox 的整体响应上添加悬停文本
                    // if let Some(inner_resp) = combo_resp.inner {
                    //     inner_resp.on_hover_text(t!("影响 Ctrl+L、右键排列以及批量粘贴的默认布局算法。"));
                    // }
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(t!("间距 spacing (px)"));
                    let resp = ui.add(
                        egui::DragValue::new(&mut self.layout_spacing)
                            .range(0.0..=64.0)
                            .speed(0.5),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                    resp.on_hover_text(t!("子图之间的最小间距，值越小缝隙越少。"));
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(t!("容器收缩容差"));
                    let pct_text = format!("{:.0}%", self.layout_container_tolerance * 100.0);
                    let resp = ui.add(
                        egui::Slider::new(&mut self.layout_container_tolerance, 0.0..=0.3)
                            .step_by(0.01)
                            .text(pct_text),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                    resp.on_hover_text(t!("允许布局区域缩小以换取更少空隙，例如 10%。"));
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(t!("weight 迭代次数"));
                    let resp = ui.add(
                        egui::DragValue::new(&mut self.layout_weight_iters)
                            .range(1..=12)
                            .speed(1),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                    resp.on_hover_text(t!("布局权重再分配迭代次数，越高越稳但更慢。"));
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(t!("aspect 探测数"));
                    let resp = ui.add(
                        egui::DragValue::new(&mut self.layout_aspect_probes)
                            .range(1..=16)
                            .speed(1),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                    resp.on_hover_text(t!("候选宽高比采样点数量，更多可降低局部缝隙。"));
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(t!("面积相近权重"));
                    let resp = ui.add(
                        egui::Slider::new(&mut self.layout_similar_area_weight, 0.0..=2.0)
                            .step_by(0.05),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                    resp.on_hover_text(t!(
                        "控制多图子组的面积权重放大程度。1.0 表示 n 张子图约等于 n 倍权重。"
                    ));
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(t!("排列允许重叠程度"));
                    let pct_text = format!("{:.0}%", self.layout_overlap_ratio * 100.0);
                    let resp = ui.add(
                        egui::Slider::new(&mut self.layout_overlap_ratio, 0.0..=1.0)
                            .step_by(0.05_f64)
                            .text(pct_text),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                });

                // ── Penalty multipliers ──
                ui.add_space(8.0);
                ui.label(egui::RichText::new(t!("布局惩罚倍率")).size(14.0).strong());
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(t!("组范围变化"));
                    let resp = ui.add(
                        egui::Slider::new(&mut self.penalty_container_change, 0.0..=20.0)
                            .step_by(0.5),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                    resp.on_hover_text(t!(
                        "容器/组范围偏离目标的惩罚权重。值越大越优先保持原始范围。"
                    ));
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(t!("面积相似度"));
                    let resp = ui.add(
                        egui::Slider::new(&mut self.penalty_area_similarity, 0.0..=20.0)
                            .step_by(0.5),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                    resp.on_hover_text(t!(
                        "各图面积与理想比例偏离的惩罚权重。值越大越优先保持面积比例。"
                    ));
                });
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label(t!("组空隙"));
                    let resp = ui.add(
                        egui::Slider::new(&mut self.penalty_fill_gap, 0.0..=20.0).step_by(0.5),
                    );
                    if resp.changed() {
                        changed = true;
                    }
                    resp.on_hover_text(t!("容器内空白区域的惩罚权重。值越大越优先减少空隙。"));
                });
            });

        changed
    }

    fn ui_shortcuts(&mut self, ui: &mut egui::Ui, lang: &str, zh: bool) -> bool {
        let mut changed = false;
        // 子 Tab
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut self.shortcut_tab,
                ShortcutTab::Pointer,
                egui::RichText::new(tr(lang, "settings.pointer_section")).size(14.0),
            );
            ui.selectable_value(
                &mut self.shortcut_tab,
                ShortcutTab::Hotkey,
                egui::RichText::new(tr(lang, "settings.hotkey_section")).size(14.0),
            );
        });

        ui.add_space(6.0);

        match self.shortcut_tab {
            ShortcutTab::Pointer => {
                if self.ui_pointer_table(ui, lang, zh) {
                    changed = true;
                }
            }
            ShortcutTab::Hotkey => {
                if self.ui_hotkey_table(ui, lang, zh) {
                    changed = true;
                }
            }
        }
        changed
    }

    fn ui_pointer_table(&mut self, ui: &mut egui::Ui, lang: &str, _zh: bool) -> bool {
        let mut changed = false;
        let conflicts = self.pointer_conflict_indices();
        let conflict_stroke = egui::Stroke::new(1.8, egui::Color32::from_rgb(210, 60, 60));
        let default_map = self.default_pointer_modifiers.clone();
        let action_col_w = 220.0;

        egui::ScrollArea::vertical()
            .max_height(560.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut last_group: Option<&str> = None;
                for (a_idx, p) in self.pointers.iter_mut().enumerate() {
                    let group_key = pointer_group_key(p.action);
                    if last_group != Some(group_key) {
                        if last_group.is_some() {
                            ui.add_space(6.0);
                        }
                        ui.label(
                            egui::RichText::new(tr(lang, group_key))
                                .strong()
                                .size(14.0)
                                .color(egui::Color32::from_rgb(92, 138, 230)),
                        );
                        ui.separator();
                        last_group = Some(group_key);
                    }

                    let is_drag = is_drag_pointer_action(p.action);
                    let is_wheel = is_wheel_pointer_action(p.action);
                    let mouse_options = mouse_options_for_action(p.action);

                    // Custom-vs-default check
                    let cur_multi = p.bindings.join(" | ");
                    let default_binding = default_map
                        .get(p.action)
                        .cloned()
                        .unwrap_or_else(|| "None".to_string());
                    let is_custom = !pointer_binding_multi_eq(&cur_multi, &default_binding);

                    let mut to_remove: Option<usize> = None;
                    let mut to_add = false;
                    let mut do_reset = false;
                    let row_count = p.bindings.len();

                    ui.horizontal_top(|ui| {
                        // Action label column — wrapped in the SAME
                        // Frame::NONE.inner_margin(symmetric(3, 2)) used by
                        // each binding row so the label cell has identical
                        // outer dimensions (label is centered inside the
                        // 22-px sized box, then the 2-px vertical frame
                        // margin matches the binding row's frame). Without
                        // matching the horizontal margin too, the label
                        // baseline sat slightly above the dropdown row.
                        egui::Frame::NONE
                            .inner_margin(egui::Margin::symmetric(3, 2))
                            .show(ui, |ui| {
                                ui.add_sized(
                                    [action_col_w, 22.0],
                                    egui::Label::new(
                                        egui::RichText::new(pointer_action_label(p.action))
                                            .size(13.0),
                                    ),
                                );
                            });

                        // Bindings rows column
                        ui.vertical(|ui| {
                            // When the binding list is effectively cleared
                            // (single "None" entry), render only a `+` button
                            // so the row visually reads as "no binding". The
                            // user can click `+` to start adding a new binding.
                            // Wheel actions skip this shortcut: they always
                            // render exactly one (locked-button) row so users
                            // can pick the modifier even when “cleared”.
                            let is_cleared = !is_wheel
                                && p.bindings.len() == 1
                                && p.bindings[0].eq_ignore_ascii_case("none");
                            if is_cleared {
                                ui.horizontal(|ui| {
                                    if ui
                                        .small_button("+")
                                        .on_hover_text(tr(lang, "settings.binding.add"))
                                        .clicked()
                                    {
                                        to_add = true;
                                    }
                                    if is_custom {
                                        if ui
                                            .add(egui::Link::new(
                                                egui::RichText::new(tr(
                                                    lang,
                                                    "settings.reset",
                                                ))
                                                .size(11.0),
                                            ))
                                            .clicked()
                                        {
                                            do_reset = true;
                                        }
                                    }
                                });
                                return;
                            }
                            for (r_idx, raw) in p.bindings.iter_mut().enumerate() {
                                let (mut button, mut key, mut op) = split_pointer_row(raw);
                                let is_conflict = conflicts.contains(&(a_idx, r_idx));
                                let stroke = if is_conflict {
                                    conflict_stroke
                                } else {
                                    egui::Stroke::NONE
                                };

                                egui::Frame::NONE
                                    .stroke(stroke)
                                    .corner_radius(4.0)
                                    .inner_margin(egui::Margin::symmetric(3, 2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            // Modifier key combo
                                            let mut k_idx = find_index(KEY_OPTIONS, &key);
                                            egui::ComboBox::from_id_salt(format!(
                                                "pk_{}_{}",
                                                p.action, r_idx
                                            ))
                                            .width(110.0)
                                            .selected_text(KEY_OPTIONS[k_idx])
                                            .show_ui(ui, |ui| {
                                                for (i, opt) in KEY_OPTIONS.iter().enumerate() {
                                                    ui.selectable_value(&mut k_idx, i, *opt);
                                                }
                                            });
                                            key = KEY_OPTIONS[k_idx].to_string();

                                            // Button combo (disabled for wheel actions)
                                            let mut b_idx = find_index(mouse_options, &button);
                                            ui.add_enabled_ui(!is_wheel, |ui| {
                                                let cur_label = if is_wheel {
                                                    tr(lang, "settings.op.wheel")
                                                } else {
                                                    mouse_option_label(
                                                        mouse_options[b_idx],
                                                        lang,
                                                        p.action,
                                                    )
                                                };
                                                egui::ComboBox::from_id_salt(format!(
                                                    "pb_{}_{}",
                                                    p.action, r_idx
                                                ))
                                                .width(150.0)
                                                .selected_text(cur_label)
                                                .show_ui(ui, |ui| {
                                                    for (i, opt) in mouse_options.iter().enumerate()
                                                    {
                                                        ui.selectable_value(
                                                            &mut b_idx,
                                                            i,
                                                            mouse_option_label(
                                                                opt, lang, p.action,
                                                            ),
                                                        );
                                                    }
                                                });
                                            });
                                            button = if is_wheel {
                                                "None".to_string()
                                            } else {
                                                mouse_options[b_idx].to_string()
                                            };

                                            // Op selector
                                            let allow_op = !is_drag && !is_wheel && button != "None";
                                            let cur_op_label = if is_drag {
                                                tr(lang, "settings.op.drag")
                                            } else if is_wheel {
                                                tr(lang, "settings.op.wheel")
                                            } else {
                                                op.label(lang)
                                            };
                                            ui.add_enabled_ui(allow_op, |ui| {
                                                egui::ComboBox::from_id_salt(format!(
                                                    "po_{}_{}",
                                                    p.action, r_idx
                                                ))
                                                .width(96.0)
                                                .selected_text(cur_op_label)
                                                .show_ui(ui, |ui| {
                                                    for o in [
                                                        PointerOp::Single,
                                                        PointerOp::Double,
                                                        PointerOp::Long,
                                                    ] {
                                                        ui.selectable_value(
                                                            &mut op,
                                                            o,
                                                            o.label(lang),
                                                        );
                                                    }
                                                });
                                            });
                                            if is_drag || is_wheel {
                                                op = PointerOp::Single;
                                            }

                                            // Re-encode and compare
                                            let new_raw = encode_pointer_full(&button, &key, op);
                                            if new_raw != *raw {
                                                *raw = new_raw;
                                                changed = true;
                                            }

                                            // Remove button (always enabled).
                                            // Removing the only remaining row
                                            // collapses the action to its
                                            // cleared placeholder ("+" only).
                                            // Wheel actions are single-row by
                                            // nature, so neither remove nor
                                            // add buttons make sense.
                                            if !is_wheel
                                                && ui
                                                    .small_button("\u{2212}")
                                                    .on_hover_text(tr(
                                                        lang,
                                                        "settings.binding.remove",
                                                    ))
                                                    .clicked()
                                            {
                                                to_remove = Some(r_idx);
                                            }

                                            // Add button only on last row
                                            // (and never for wheel actions).
                                            if !is_wheel && r_idx + 1 == row_count {
                                                if ui
                                                    .small_button("+")
                                                    .on_hover_text(tr(
                                                        lang,
                                                        "settings.binding.add",
                                                    ))
                                                    .clicked()
                                                {
                                                    to_add = true;
                                                }
                                            }

                                            // Reset link sits to the right of the +/- buttons,
                                            // shown only on the first row of an action.
                                            if r_idx == 0 && is_custom {
                                                if ui
                                                    .add(egui::Link::new(
                                                        egui::RichText::new(tr(
                                                            lang,
                                                            "settings.reset",
                                                        ))
                                                        .size(11.0)
                                                        .color(egui::Color32::GRAY),
                                                    ))
                                                    .clicked()
                                                {
                                                    do_reset = true;
                                                }
                                            }
                                        });
                                    });
                            }
                        });
                    });

                    if to_add {
                        p.bindings.push("None".to_string());
                        changed = true;
                    }
                    if let Some(i) = to_remove {
                        p.bindings.remove(i);
                        if p.bindings.is_empty() {
                            p.bindings.push("None".to_string());
                        }
                        changed = true;
                    }
                    if do_reset {
                        let def = split_multi_bindings(&default_binding);
                        p.bindings = if def.is_empty() {
                            vec!["None".to_string()]
                        } else {
                            def
                        };
                        changed = true;
                    }

                    ui.add_space(2.0);
                }
            });
        changed
    }

    fn ui_hotkey_table(&mut self, ui: &mut egui::Ui, lang: &str, _zh: bool) -> bool {
        let mut changed = false;
        let conflicts = self.hotkey_conflict_indices();
        let conflict_stroke = egui::Stroke::new(1.8, egui::Color32::from_rgb(210, 60, 60));
        let accent_stroke = egui::Stroke::new(1.5, egui::Color32::from_rgb(45, 120, 220));
        let default_map = self.default_hotkeys.clone();
        let action_col_w = 220.0;
        let row_w = HOTKEY_BINDING_COL_WIDTH;

        // Capture state must be read/cleared on the SettingsApp (not inside the
        // iter_mut closure) — collect intent and apply afterwards.
        let mut capture_change: Option<Option<HotkeyCaptureTarget>> = None;

        egui::ScrollArea::vertical()
            .max_height(560.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (a_idx, h) in self.hotkeys.iter_mut().enumerate() {
                    let default_hk = default_map.get(h.action);
                    let default_key =
                        default_hk.map(|d| d.key.as_str()).unwrap_or("None");
                    let default_global = default_hk.map(|d| d.global).unwrap_or(false);
                    let cur_multi = h.bindings.join(" | ");
                    let is_custom = !hotkey_binding_multi_eq(&cur_multi, default_key)
                        || h.global != default_global;

                    let mut to_remove: Option<usize> = None;
                    let mut to_add = false;
                    let mut do_reset = false;
                    let row_count = h.bindings.len();

                    ui.horizontal_top(|ui| {
                        // Action label only \u2014 the Global checkbox and Reset
                        // link are rendered to the right of the +/- buttons
                        // inside the first binding row.
                        ui.add_sized(
                            [action_col_w, 22.0],
                            egui::Label::new(
                                egui::RichText::new(hotkey_action_label(h.action))
                                    .size(13.0),
                            ),
                        );

                        ui.vertical(|ui| {
                            for (r_idx, raw) in h.bindings.iter_mut().enumerate() {
                                let target =
                                    HotkeyCaptureTarget { action_idx: a_idx, row_idx: r_idx };
                                let is_capturing = self.capturing_hotkey == Some(target);
                                let is_conflict = conflicts.contains(&(a_idx, r_idx));
                                let stroke = if is_conflict {
                                    conflict_stroke
                                } else if is_custom && !is_capturing {
                                    accent_stroke
                                } else {
                                    egui::Stroke::NONE
                                };

                                let display = if is_capturing {
                                    tr(lang, "settings.hotkey.capture_prompt")
                                } else if raw.trim().is_empty() {
                                    "None".to_string()
                                } else {
                                    raw.clone()
                                };

                                ui.horizontal(|ui| {
                                    let mut button = egui::Button::new(display).stroke(stroke);
                                    if is_capturing {
                                        button = button
                                            .fill(egui::Color32::from_rgb(45, 120, 220));
                                    }
                                    let resp = ui.add_sized([row_w, 24.0], button);
                                    if resp.clicked() {
                                        capture_change = Some(Some(target));
                                    }

                                    if is_capturing {
                                        let result = ui.input(|input| {
                                            capture_hotkey_from_events(input, raw)
                                        });
                                        match result {
                                            HotkeyCaptureResult::Changed => {
                                                capture_change = Some(None);
                                                changed = true;
                                            }
                                            HotkeyCaptureResult::Canceled => {
                                                capture_change = Some(None);
                                            }
                                            HotkeyCaptureResult::None => {}
                                        }
                                    }

                                    ui.add_enabled_ui(row_count > 1, |ui| {
                                        if ui
                                            .small_button("\u{2212}")
                                            .on_hover_text(tr(lang, "settings.binding.remove"))
                                            .clicked()
                                        {
                                            to_remove = Some(r_idx);
                                        }
                                    });
                                    if r_idx + 1 == row_count {
                                        if ui
                                            .small_button("+")
                                            .on_hover_text(tr(lang, "settings.binding.add"))
                                            .clicked()
                                        {
                                            to_add = true;
                                        }
                                    }

                                    // Global checkbox + Reset link follow the
                                    // +/- buttons on the first row.
                                    if r_idx == 0 {
                                        if ui
                                            .checkbox(
                                                &mut h.global,
                                                tr(lang, "settings.column.global"),
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                        if is_custom {
                                            if ui
                                                .add(egui::Link::new(
                                                    egui::RichText::new(tr(
                                                        lang,
                                                        "settings.reset",
                                                    ))
                                                    .size(11.0)
                                                    .color(egui::Color32::GRAY),
                                                ))
                                                .clicked()
                                            {
                                                do_reset = true;
                                            }
                                        }
                                    }
                                });
                            }
                        });
                    });

                    if to_add {
                        h.bindings.push("None".to_string());
                        changed = true;
                    }
                    if let Some(i) = to_remove {
                        h.bindings.remove(i);
                        if h.bindings.is_empty() {
                            h.bindings.push("None".to_string());
                        }
                        changed = true;
                    }
                    if do_reset {
                        if let Some(d) = default_hk {
                            let def = split_multi_bindings(&d.key);
                            h.bindings = if def.is_empty() {
                                vec!["None".to_string()]
                            } else {
                                def
                            };
                            h.global = d.global;
                            changed = true;
                        }
                    }

                    ui.add_space(2.0);
                }
            });

        if let Some(target) = capture_change {
            self.capturing_hotkey = target;
            self.hotkey_conflict_message = None;
        }

        changed
    }
}

fn color_u32_to_egui(color: u32) -> egui::Color32 {
    let r = ((color >> 16) & 0xFF) as u8;
    let g = ((color >> 8) & 0xFF) as u8;
    let b = (color & 0xFF) as u8;
    egui::Color32::from_rgb(r, g, b)
}

fn egui_to_color_u32(color: egui::Color32) -> u32 {
    ((color.r() as u32) << 16) | ((color.g() as u32) << 8) | (color.b() as u32)
}

// ── 样式配置 ──────────────────────────────────────────

pub(crate) fn configure_style(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();

    // 圆角
    style.visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(4);
    style.visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);
    style.visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);
    style.visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);

    // 间距
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);

    // 窗口圆角
    style.visuals.window_corner_radius = egui::CornerRadius::same(10);

    // Tab 选中颜色
    style.visuals.selection.bg_fill = egui::Color32::from_rgb(45, 120, 220);

    ctx.set_style(style);

    // 中文字体支持
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "chinese_fallback".to_string(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            // 你需要把一个中文字体文件放到这里
            // 例如 "assets/MiSans-Regular.ttf"
            // 或使用系统字体加载
            "../assets/msyh.ttc"
        ))),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push("chinese_fallback".to_string());
    ctx.set_fonts(fonts);
}

// ── 辅助函数 ──────────────────────────────────────────

fn find_index(options: &[&str], value: &str) -> usize {
    options
        .iter()
        .position(|o| o.eq_ignore_ascii_case(value))
        .unwrap_or(0)
}

fn split_multi_bindings(raw: &str) -> Vec<String> {
    raw.split(|c| c == '|' || c == ';' || c == '\n')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
        .map(|s| s.to_string())
        .collect()
}

/// Parsed pieces of a single pointer binding. The `op` is meaningful only
/// for click-style actions; drag/wheel actions force it to `Single`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerOp {
    Single,
    Double,
    Long,
}

impl PointerOp {
    fn suffix(self) -> &'static str {
        match self {
            Self::Single => "",
            Self::Double => "Dbl",
            Self::Long => "Long",
        }
    }
    fn label(self, lang: &str) -> String {
        let key = match self {
            Self::Single => "settings.op.single",
            Self::Double => "settings.op.double",
            Self::Long => "settings.op.long",
        };
        tr(lang, key)
    }
}

/// Recognised base button tokens (without op suffix or modifiers).
const BUTTON_TOKENS: &[&str] = &[
    "LButton",
    "RButton",
    "MButton",
    "XButton1",
    "XButton2",
    "OneFinger",
    "TwoFinger",
    "ThreeFinger",
];

/// Parse a binding into (base_button, modifier_key, op).
/// `base_button` is one of `BUTTON_TOKENS` or "None".
fn parse_pointer_full(binding: &str) -> (&'static str, &'static str, PointerOp) {
    let trimmed = binding.trim();
    let low = trimmed.to_ascii_lowercase();

    // Op suffix detection (order matters: Long should not be confused with anything).
    let op = if low.contains("long") {
        PointerOp::Long
    } else if low.contains("dbl") || low.contains("double") {
        PointerOp::Double
    } else {
        PointerOp::Single
    };

    // Button detection (specific tokens first — e.g. xbutton1 before xbutton).
    let mouse: &'static str = if low.contains("threefinger") || low.contains("three_finger") {
        "ThreeFinger"
    } else if low.contains("twofinger") || low.contains("two_finger") {
        "TwoFinger"
    } else if low.contains("onefinger") || low.contains("one_finger") {
        "OneFinger"
    } else if low.contains("xbutton1") {
        "XButton1"
    } else if low.contains("xbutton2") {
        "XButton2"
    } else if low.contains("lbutton") {
        "LButton"
    } else if low.contains("rbutton") {
        "RButton"
    } else if low.contains("mbutton") {
        "MButton"
    } else {
        "None"
    };

    let ctrl = low.contains("ctrl");
    let shift = low.contains("shift");
    let space = low.contains("space");
    let key = match (ctrl, shift, space) {
        (true, true, false) => "Ctrl+Shift",
        (true, false, true) => "Ctrl+Space",
        (false, true, true) => "Shift+Space",
        (true, false, false) => "Ctrl",
        (false, true, false) => "Shift",
        (false, false, true) => "Space",
        _ => "None",
    };

    (mouse, key, op)
}

/// Encode (base_button, modifier_key, op) back into the canonical binding string.
fn encode_pointer_full(button: &str, key: &str, op: PointerOp) -> String {
    let b = button.trim();
    let k = key.trim();
    let has_btn = !b.is_empty() && !b.eq_ignore_ascii_case("none");
    let has_key = !k.is_empty() && !k.eq_ignore_ascii_case("none");
    let token = if has_btn {
        format!("{}{}", b, op.suffix())
    } else {
        String::new()
    };
    match (has_btn, has_key) {
        (true, true) => format!("{}+{}", token, k),
        (true, false) => token,
        (false, true) => k.to_string(),
        _ => "None".to_string(),
    }
}

/// Backwards-compatible (mouse, key) parse used by older callers. The mouse
/// component encodes the op via the `*Dbl` suffix (legacy convention).
fn parse_pointer_binding(binding: &str) -> (&'static str, &'static str) {
    let (b, k, op) = parse_pointer_full(binding);
    let mouse: &'static str = match (b, op) {
        ("LButton", PointerOp::Double) => "LButtonDbl",
        ("RButton", PointerOp::Double) => "RButtonDbl",
        ("MButton", PointerOp::Double) => "MButtonDbl",
        ("XButton1", PointerOp::Double) => "XButton1Dbl",
        ("XButton2", PointerOp::Double) => "XButton2Dbl",
        _ => b,
    };
    (mouse, k)
}

fn is_wheel_pointer_action(action: &str) -> bool {
    matches!(
        action,
        "scroll_zoom" | "scroll_opacity" | "scroll_zoom_in_window"
    )
}

/// Touch tokens are now button choices, not their own actions. This helper
/// is retained for the (currently empty) legacy touch_* group ordering.
#[allow(dead_code)]
fn is_touch_action(action: &str) -> bool {
    matches!(
        action,
        "touch_one_finger"
            | "touch_one_finger_in_window"
            | "touch_two_finger"
            | "touch_two_finger_in_window",
    )
}

fn is_drag_pointer_action(action: &str) -> bool {
    matches!(
        action,
        "box_select"
            | "rotate_scale"
            | "zoom_in_window"
            | "pan_in_window"
            | "drag_zoom"
            | "drag_zoom_in_window"
            | "drag_rotate_in_window"
            | "edge_resize_aspect"
            | "edge_resize_deform"
            | "edge_crop"
            | "pan_window"
            | "pinch_scale_rotate_in_window"
            | "pinch_scale_rotate_window"
    )
}

fn mouse_options_for_action(action: &str) -> &'static [&'static str] {
    // Pinch actions are restricted to multi-finger tokens (no mouse buttons
    // make sense for a pinch gesture). All other actions get the full
    // drag/click menu so the user can rebind freely.
    match action {
        "pinch_scale_rotate_in_window" | "pinch_scale_rotate_window" => MOUSE_OPTIONS_PINCH,
        _ => {
            if is_drag_pointer_action(action) {
                MOUSE_OPTIONS_DRAG
            } else {
                MOUSE_OPTIONS_CLICK
            }
        }
    }
}

fn pointer_group_key(action: &str) -> &'static str {
    match action {
        "box_select" | "rotate_scale" | "scroll_zoom" | "scroll_opacity" | "drag_zoom"
        | "pan_window" | "select_sticker" => {
            "settings.pointer_group.viewport"
        }
        "zoom_in_window"
        | "pan_in_window"
        | "scroll_zoom_in_window"
        | "drag_zoom_in_window"
        | "drag_rotate_in_window" => "settings.pointer_group.in_window",
        "pinch_scale_rotate_in_window"
        | "pinch_scale_rotate_window" => "settings.pointer_group.touch",
        "edge_resize_aspect"
        | "edge_resize_deform"
        | "edge_crop" => "settings.pointer_group.edge",
        _ => "settings.pointer_group.preview",
    }
}

fn mouse_option_label(option: &str, lang: &str, action: &str) -> String {
    let base = match option {
        "None" => return tr(lang, "settings.mouse.none"),
        "LButton" | "LButtonDbl" => tr(lang, "settings.mouse.left"),
        "RButton" | "RButtonDbl" => tr(lang, "settings.mouse.right"),
        "MButton" | "MButtonDbl" => tr(lang, "settings.mouse.middle"),
        "XButton1" | "XButton1Dbl" => tr(lang, "settings.mouse.x1"),
        "XButton2" | "XButton2Dbl" => tr(lang, "settings.mouse.x2"),
        "OneFinger" => return tr(lang, "settings.mouse.one_finger"),
        "TwoFinger" => return tr(lang, "settings.mouse.two_finger"),
        "ThreeFinger" => return tr(lang, "settings.mouse.three_finger"),
        _ => option.to_string(),
    };

    // let suffix = if option.ends_with("Dbl") {
    //     tr(lang, "settings.mouse.suffix.dbl")
    // } else if is_drag_pointer_action(action) {
    //     tr(lang, "settings.mouse.suffix.drag")
    // } else {
    //     tr(lang, "settings.mouse.suffix.click_dbl")
    // };
    //
    // if normalize_lang(lang) == LANG_ZH_CN {
    //     format!("{}{}", base, suffix)
    // } else {
    //     format!("{} {}", base, suffix)
    // }
    base
}

fn build_pointer_binding(mouse: &str, key: &str) -> String {
    let m = mouse.trim();
    let k = key.trim();
    let has_mouse = !m.is_empty() && !m.eq_ignore_ascii_case("none");
    let has_key = !k.is_empty() && !k.eq_ignore_ascii_case("none");

    match (has_mouse, has_key) {
        (true, true) => format!("{}+{}", m, k),
        (true, false) => m.to_string(),
        (false, true) => k.to_string(),
        _ => "None".to_string(),
    }
}

fn normalize_hotkey_binding(binding: &str) -> Option<String> {
    let raw = binding.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("none") {
        return None;
    }

    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let mut key_parts: Vec<String> = Vec::new();

    for part in raw.split('+') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }

        if p.eq_ignore_ascii_case("ctrl") || p.eq_ignore_ascii_case("control") {
            ctrl = true;
        } else if p.eq_ignore_ascii_case("shift") {
            shift = true;
        } else if p.eq_ignore_ascii_case("alt") {
            alt = true;
        } else {
            key_parts.push(p.to_ascii_uppercase());
        }
    }

    if key_parts.is_empty() {
        return None;
    }

    let mut parts: Vec<String> = Vec::new();
    if ctrl {
        parts.push("Ctrl".to_string());
    }
    if shift {
        parts.push("Shift".to_string());
    }
    if alt {
        parts.push("Alt".to_string());
    }
    parts.push(key_parts.join("+"));

    Some(parts.join("+"))
}

fn pointer_binding_eq(left: &str, right: &str) -> bool {
    let l = normalize_pointer_binding(left);
    let r = normalize_pointer_binding(right);
    l == r
}

fn pointer_binding_multi_eq(left: &str, right: &str) -> bool {
    let to_set = |raw: &str| {
        split_multi_bindings(raw)
            .into_iter()
            .map(|v| normalize_pointer_binding(&v))
            .collect::<HashSet<_>>()
    };
    to_set(left) == to_set(right)
}

fn normalize_pointer_binding(binding: &str) -> String {
    let (mouse, key) = parse_pointer_binding(binding);
    build_pointer_binding(mouse, key).to_ascii_uppercase()
}

fn hotkey_binding_eq(left: &str, right: &str) -> bool {
    normalize_hotkey_binding(left) == normalize_hotkey_binding(right)
}

fn hotkey_binding_multi_eq(left: &str, right: &str) -> bool {
    let to_set = |raw: &str| {
        split_multi_bindings(raw)
            .into_iter()
            .filter_map(|v| normalize_hotkey_binding(&v))
            .collect::<HashSet<_>>()
    };
    to_set(left) == to_set(right)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HotkeyCaptureResult {
    None,
    Changed,
    Canceled,
}

fn capture_hotkey_from_events(
    input: &egui::InputState,
    target_text: &mut String,
) -> HotkeyCaptureResult {
    for event in &input.events {
        match event {
            // Some ctrl-based combos are translated by egui into command events.
            egui::Event::Copy => {
                *target_text = "Ctrl+C".to_string();
                return HotkeyCaptureResult::Changed;
            }
            egui::Event::Cut => {
                *target_text = "Ctrl+X".to_string();
                return HotkeyCaptureResult::Changed;
            }
            egui::Event::Paste(_) => {
                *target_text = if input.modifiers.shift {
                    "Ctrl+Shift+V".to_string()
                } else {
                    "Ctrl+V".to_string()
                };
                return HotkeyCaptureResult::Changed;
            }
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                if *key == egui::Key::Escape {
                    return HotkeyCaptureResult::Canceled;
                }

                if *key == egui::Key::Backspace || *key == egui::Key::Delete {
                    *target_text = "None".to_string();
                    return HotkeyCaptureResult::Changed;
                }

                let mut parts = Vec::new();
                if modifiers.ctrl {
                    parts.push("Ctrl");
                }
                if modifiers.shift {
                    parts.push("Shift");
                }
                if modifiers.alt {
                    parts.push("Alt");
                }
                parts.push(egui_key_name(*key));
                *target_text = parts.join("+");
                return HotkeyCaptureResult::Changed;
            }
            _ => {}
        }
    }

    HotkeyCaptureResult::None
}

fn egui_key_name(key: egui::Key) -> &'static str {
    match key {
        egui::Key::A => "A",
        egui::Key::B => "B",
        egui::Key::C => "C",
        egui::Key::D => "D",
        egui::Key::E => "E",
        egui::Key::F => "F",
        egui::Key::G => "G",
        egui::Key::H => "H",
        egui::Key::I => "I",
        egui::Key::J => "J",
        egui::Key::K => "K",
        egui::Key::L => "L",
        egui::Key::M => "M",
        egui::Key::N => "N",
        egui::Key::O => "O",
        egui::Key::P => "P",
        egui::Key::Q => "Q",
        egui::Key::R => "R",
        egui::Key::S => "S",
        egui::Key::T => "T",
        egui::Key::U => "U",
        egui::Key::V => "V",
        egui::Key::W => "W",
        egui::Key::X => "X",
        egui::Key::Y => "Y",
        egui::Key::Z => "Z",
        egui::Key::Num0 => "0",
        egui::Key::Num1 => "1",
        egui::Key::Num2 => "2",
        egui::Key::Num3 => "3",
        egui::Key::Num4 => "4",
        egui::Key::Num5 => "5",
        egui::Key::Num6 => "6",
        egui::Key::Num7 => "7",
        egui::Key::Num8 => "8",
        egui::Key::Num9 => "9",
        egui::Key::F1 => "F1",
        egui::Key::F2 => "F2",
        egui::Key::F3 => "F3",
        egui::Key::F4 => "F4",
        egui::Key::F5 => "F5",
        egui::Key::F6 => "F6",
        egui::Key::F7 => "F7",
        egui::Key::F8 => "F8",
        egui::Key::F9 => "F9",
        egui::Key::F10 => "F10",
        egui::Key::F11 => "F11",
        egui::Key::F12 => "F12",
        egui::Key::Space => "Space",
        egui::Key::Enter => "Enter",
        egui::Key::Tab => "Tab",
        egui::Key::ArrowLeft => "Left",
        egui::Key::ArrowRight => "Right",
        egui::Key::ArrowUp => "Up",
        egui::Key::ArrowDown => "Down",
        egui::Key::Home => "Home",
        egui::Key::End => "End",
        egui::Key::PageUp => "PageUp",
        egui::Key::PageDown => "PageDown",
        _ => "?",
    }
}
