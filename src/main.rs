// File: src/main.rs
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod components;
mod config;
mod capture;
mod drawing;
mod sticker;
mod ui;
mod utils;

use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use sticker::sticker_core::{
    ClipboardPayload, HotkeyScope
    , LayoutMode, StickerManager, Vec2,
};
use sticker::sticker_view::StickerViewManager;
use ui::tray::{TrayCommand, TrayIcon};
use utils::windows_platform::{read_clipboard_payload, GlobalHotkeyManager, InternalHotkeyManager};

use sticker::sticker_group::group_view::GroupViewManager;
use crate::capture::capture_session::{CaptureRequest, CaptureResult, CaptureSession};
use crate::config::AppConfig;
use components::folder_tree::FolderTreeUI;
use utils::fs_watcher::FsWatcher;
use utils::localize::normalize_lang;
use capture::screen_corner::ScreenCornerTrigger;
use utils::wanderer_api::WandererBridge;
use windows::Win32::Foundation::{HWND, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, MessageBoxW, IDYES, MB_ICONWARNING, MB_YESNO, MESSAGEBOX_STYLE, SM_CXSCREEN, SM_CYSCREEN,
};
use std::sync::Mutex as StdMutex;
use capture::screen_corner;
use sticker::{sticker_core, sticker_view};
use ui::{settings_window, tray};
use utils::{wanderer_api, windows_platform};

/// Tracks the currently active text-edit sticker: (editable_text tag, sticker_id).
static TEXT_EDIT_STICKER: std::sync::LazyLock<StdMutex<Option<(u64, sticker_core::StickerId)>>> =
    std::sync::LazyLock::new(|| StdMutex::new(None));

/// Mode for folder-tree pick operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickFolderMode {
    /// Move selected stickers to the picked folder.
    MoveOnly,
    /// Move selected stickers and then switch to the picked folder.
    MoveAndSwitch,
    /// Copy selected stickers to the picked folder (source unchanged).
    CopyOnly,
}

const TARGET_FRAME_TIME: Duration = Duration::from_micros(6944); // ~144fps
const AUTOSAVE_DEBOUNCE: Duration = Duration::from_secs(3);
const FS_BATCH_DEBOUNCE: Duration = Duration::from_millis(500);
const SCROLL_UNDO_DEBOUNCE: Duration = Duration::from_millis(400);

struct MainLoopState {
    settings_window_open: bool,
    autosave_dirty: bool,
    autosave_last_change: Instant,
    autosave_last_save: Instant,
    pending_fs_events: Vec<utils::fs_watcher::FsEvent>,
    fs_batch_last_event: Instant,
    scroll_undo_last_activity: Instant,
    scroll_undo_pending: bool,
}

impl MainLoopState {
    fn new(now: Instant) -> Self {
        Self {
            settings_window_open: false,
            autosave_dirty: false,
            autosave_last_change: now,
            autosave_last_save: now,
            pending_fs_events: Vec::new(),
            fs_batch_last_event: now,
            scroll_undo_last_activity: now,
            scroll_undo_pending: false,
        }
    }

    fn mark_changed(&mut self, now: Instant) {
        self.autosave_dirty = true;
        self.autosave_last_change = now;
    }
}

#[derive(Debug, Clone)]
enum AppAction {
    PasteClipboard { respect_selected_board: bool },
    ToggleSolo,
    HideSelected,
    ShowAllHidden,
    ShowUnposted,
    ToggleLayoutVisibility,
    StartCapture(CaptureRequest),
    OpenFolderTree,
    CreateBoard,
    UngroupSelected,
    DeleteSelected,
    Undo,
    Redo,
    SelectAll,
    ArrangeLayout,
    CopyToClipboard,
    BringToFront,
    SendToBack,
    LockSelected,
    UnlockSelected,
    MirrorSelected,
    RotateSelected,
    RotateCCWSelected,
    ResetRotateFlipSelected,
    ResetTransformSelected,
    ResetInnerTransformSelected,
    SaveLayout,
    DestroyAllStickers,
    RequestExit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppEffect {
    MarkChanged,
    RequestExit,
}

fn apply_app_effects(
    effects: &[AppEffect],
    frame_start: Instant,
    loop_state: &mut MainLoopState,
    should_exit: &mut bool,
) {
    for effect in effects {
        match effect {
            AppEffect::MarkChanged => loop_state.mark_changed(frame_start),
            AppEffect::RequestExit => *should_exit = true,
        }
    }
}

fn log_debug_error(context: &str, err: &impl std::fmt::Display) {
    if std::env::var("WONDERPIN_DEBUG").ok().as_deref() == Some("1") {
        eprintln!("{context}: {err}");
    }
}



fn summarize_drop_payload(payload: &ClipboardPayload) -> String {
    match payload {
        ClipboardPayload::Paths(paths) => format!("Paths(count={})", paths.len()),
        ClipboardPayload::Folder(path) => format!("Folder(path={})", path.display()),
        ClipboardPayload::Text(text) => format!("Text(chars={})", text.chars().count()),
        ClipboardPayload::Html(html) => format!("Html(chars={})", html.chars().count()),
        ClipboardPayload::Buffer(buf) => format!("Buffer(bytes={})", buf.len()),
    }
}

fn split_external_drop_paths(paths: Vec<PathBuf>) -> (Vec<PathBuf>, Vec<ClipboardPayload>) {
    let mut file_paths = Vec::new();
    let mut extra_payloads = Vec::new();

    for path in paths {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase());
        match ext.as_deref() {
            Some("html") | Some("htm") => {
                if let Ok(html) = std::fs::read_to_string(&path)
                    && !html.trim().is_empty()
                {
                    extra_payloads.push(ClipboardPayload::Html(html));
                    continue;
                }
                file_paths.push(path);
            }
            _ => file_paths.push(path),
        }
    }

    (file_paths, extra_payloads)
}

fn import_payload_for_drop_target(
    manager: &mut StickerManager,
    _target_id: sticker_core::StickerId,
    payload: ClipboardPayload,
) -> std::io::Result<sticker_core::ImportOutcome> {
    // Always import at the top level — never add new stickers into a group.
    manager.import_clipboard(payload, None)
}

fn post_process_import_outcome(
    manager: &mut StickerManager,
    outcome: &sticker_core::ImportOutcome,
) {
    apply_default_import_scale(manager, &outcome.sticker_ids);
    if outcome.group_id.is_none() && outcome.sticker_ids.len() > 1 {
        let mut pt = windows::Win32::Foundation::POINT::default();
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
        }
        let (mx, my, mw, mh) = sticker_view::monitor_rect_at(pt.x, pt.y);
        let margin = 0.1_f32;
        let rect = (
            mx as f32 + mw as f32 * margin,
            my as f32 + mh as f32 * margin,
            mw as f32 * (1.0 - margin * 2.0),
            mh as f32 * (1.0 - margin * 2.0),
        );
        manager.arrange_new_stickers_on_screen(&outcome.sticker_ids, rect);
    }
}


fn main() {
    // Single-instance guard: create a named mutex; exit if another instance already holds it.
    let _single_instance_mutex = unsafe {
        let name: Vec<u16> = "Local\\WonderPin_SingleInstance"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = CreateMutexW(None, true, windows::core::PCWSTR(name.as_ptr()));
        match handle {
            Ok(_h) if windows::Win32::Foundation::GetLastError() == ERROR_ALREADY_EXISTS => {
                return;
            }
            Ok(h) => h,
            Err(_) => return,
        }
    };

    let mut config = AppConfig::load_or_default();
    config.language = normalize_lang(&config.language).to_string();
    utils::localize::set_lang(&config.language);
    sticker_view::set_pointer_modifier_bindings(config.pointer_modifiers.clone());
    sticker_view::set_default_shadow(config.sticker_defaults.shadow_enabled);
    sticker_view::set_preview_inspect_config(
        config.sticker_defaults.rclick_longpress_ms,
        config.sticker_defaults.preview_zoom,
        config.sticker_defaults.detail_inspect_window_factor,
        config.sticker_defaults.detail_inspect_view_factor,
    );
    sticker_view::set_thumbnail_capture_size(config.sticker_defaults.thumbnail_size);
    tray::set_language(&config.language);
    let mut manager = StickerManager::new();
    manager.multi_paste_threshold = config.sticker_defaults.multi_paste_threshold;
    manager.multi_paste_visible_limit = config.sticker_defaults.multi_paste_visible_limit;
    manager.layout_overlap_ratio = config.sticker_defaults.layout_overlap_ratio;
    manager.layout_mode = LayoutMode::from_config_str(&config.sticker_defaults.layout_mode);
    manager.layout_spacing = config.sticker_defaults.layout_spacing;
    manager.layout_container_tolerance = config.sticker_defaults.layout_container_tolerance;
    manager.layout_weight_iters = config.sticker_defaults.layout_weight_iters;
    manager.layout_aspect_probes = config.sticker_defaults.layout_aspect_probes;
    manager.layout_similar_area_weight = config.sticker_defaults.layout_similar_area_weight;
    manager.penalty_container_change = config.sticker_defaults.penalty_container_change;
    manager.penalty_area_similarity = config.sticker_defaults.penalty_area_similarity;
    manager.penalty_fill_gap = config.sticker_defaults.penalty_fill_gap;
    manager.set_group_theme_options(
        config.theme.group_theme_palette.clone(),
        config.theme.group_theme_cycle,
    );
    sticker_view::set_group_theme_palette(config.theme.group_theme_palette.clone());

    // Register default hotkeys from config
    for (action, binding) in config.hotkey_defaults() {
        let scope = if binding.global {
            HotkeyScope::Global
        } else {
            HotkeyScope::Internal
        };
        for key in split_hotkey_bindings(&binding.key) {
            manager.register_hotkey(&action, key, scope);
        }
    }
    if let Some(binding) = config.hotkeys.get("delete_selected")
        && let Some(first_key) = first_hotkey_binding(&binding.key)
    {
        components::context_menu::set_delete_shortcut(&first_key);
    }
    sync_menu_shortcuts(&config);

    // Register default root
    let default_root = config.default_layout_root();
    manager.register_root(default_root.clone());

    // Determine which layout folder to use (last used or default)
    let startup_root = config.last_layout_folder.clone()
        .filter(|p| p.exists())
        .unwrap_or_else(|| default_root.clone());
    manager.set_active_layout_root(startup_root.clone());

    // Register additional roots from config
    for root in &config.additional_roots {
        manager.register_root(root.clone());
    }

    // Try loading existing layout
    let default_layout = startup_root.join(".default.layoutdata");
    if default_layout.exists() {
        if let Err(e) = manager.load_layout(&default_layout) {
            log_debug_error("load layout failed", &e);
        }
    }

    // Global hotkey manager
    let mut global_hotkeys = GlobalHotkeyManager::new();
    sync_global_hotkeys(&mut global_hotkeys, &manager);
    let mut internal_hotkeys = InternalHotkeyManager::new();
    internal_hotkeys.sync_from_manager(&manager);

    // Tray
    let tray = TrayIcon::create().expect("failed to create tray icon");

    // Sticker view
    // Initialise DirectComposition compositor (GPU-accelerated rendering).
    // Falls back to GDI layered windows automatically on failure.
    let _ = sticker::compositor::init();
    let mut view = StickerViewManager::new().expect("failed to create sticker view manager");
    view.ensure_windows_for_manager(&manager)
        .expect("failed to create initial sticker windows");
    // Apply correct display sizes (position, scale, rotation) to the newly created windows.
    let _ = view.sync_with_manager(&mut manager);
    // DComp surfaces are invisible until the first content upload + Commit.
    // Force-paint every visible window now so they appear immediately.
    view.force_present_all();

    // Group view manager
    let mut group_view = GroupViewManager::new();
    // Restore opened groups from the loaded layout so group_view auto-reveals
    // items correctly for groups that were open when the layout was saved.
    group_view.restore_opened_boards(&manager);

    // Capture engine
    let mut capture_engine = CaptureSession::new(config.capture.clone());

    // FS watcher
    let (fs_tx, fs_rx) = mpsc::channel();
    let mut fs_watcher = FsWatcher::new(fs_tx);
    if let Some(root) = &manager.active_layout_root {
        fs_watcher.watch(root);
    }

    // Screen corner triggers
    let mut screen_corners = ScreenCornerTrigger::new(&config.screen_corners);

    // Wanderer bridge
    let mut wanderer = WandererBridge::new(&config.wanderer);

    // Folder tree UI (hidden by default)
    let mut folder_tree = FolderTreeUI::new();
    let mut pick_folder_mode = PickFolderMode::MoveOnly;

    // Warm up FFmpeg sidecar in background so first video drop does not block UI.
    sticker::media::video_player::prefetch_ffmpeg_async();

    println!(
        "WonderPin ready: stickers={}, groups={}, hotkeys={}",
        manager.stickers.len(),
        manager.groups.len(),
        manager.hotkeys.bindings.len()
    );

    let mut loop_state = MainLoopState::new(Instant::now());

    loop {
        let frame_start = Instant::now();

        pump_input(
            frame_start,
            &mut loop_state,
            &mut global_hotkeys,
            &mut internal_hotkeys,
            &mut manager,
            &mut view,
            &mut capture_engine,
            &mut folder_tree,
            &mut group_view,
        );

        pump_fs(
            frame_start,
            &mut loop_state,
            &fs_rx,
            &mut manager,
            &mut view,
            &mut group_view,
        );

        pump_integration(
            frame_start,
            &mut loop_state,
            &mut manager,
            &mut view,
            &mut capture_engine,
            &mut wanderer,
            &mut screen_corners,
        );

        pump_capture(
            frame_start,
            &mut loop_state,
            &mut manager,
            &mut view,
            &mut capture_engine,
        );

        let should_exit = pump_ui(
            frame_start,
            &mut loop_state,
            &mut config,
            &default_layout,
            &mut manager,
            &mut view,
            &mut group_view,
            &mut folder_tree,
            &mut pick_folder_mode,
            &mut fs_watcher,
            &mut capture_engine,
            &tray,
            &wanderer,
            &mut internal_hotkeys,
            &mut global_hotkeys,
        );
        if should_exit {
            break;
        }

        pump_persistence(frame_start, &mut loop_state, &mut manager);

        // Commit all DirectComposition changes accumulated this frame.
        if sticker::compositor::is_available() {
            if let Some(mut comp) = sticker::compositor::get() {
                let _ = comp.commit_if_dirty();
            }
        }

        // Frame limiting
        let elapsed = frame_start.elapsed();
        if elapsed < TARGET_FRAME_TIME {
            thread::sleep(TARGET_FRAME_TIME - elapsed);
        }
    }

    // Save on exit
    if let Some(root) = &manager.active_layout_root {
        let _ = manager.save_layout(&root.join(".default.layoutdata"));
    }

    // Notify wanderer of shutdown
    wanderer.notify_shutdown();
}

fn pump_input(
    frame_start: Instant,
    loop_state: &mut MainLoopState,
    global_hotkeys: &mut GlobalHotkeyManager,
    internal_hotkeys: &mut InternalHotkeyManager,
    manager: &mut StickerManager,
    view: &mut StickerViewManager,
    capture_engine: &mut CaptureSession,
    folder_tree: &mut FolderTreeUI,
    group_view: &mut GroupViewManager,
) {
    if loop_state.settings_window_open && !settings_window::is_open() {
        loop_state.settings_window_open = false;
        *global_hotkeys = GlobalHotkeyManager::new();
        sync_global_hotkeys(global_hotkeys, manager);
    }

    // Track foreground window changes for sticker focus detection.
    windows_platform::check_foreground_change();

    // Disable internal hotkeys while capture overlay is active.
    let internal_hotkeys_enabled =
        !capture_engine.is_overlay_active()
            && (windows_platform::is_foreground_window_own_process()
                || windows_platform::is_sticker_focused())
            && !crate::components::editable_text::is_editing();

    if internal_hotkeys_enabled {
        let triggered: Vec<String> = internal_hotkeys.poll_triggered_actions();
        if !triggered.is_empty() {
            loop_state.mark_changed(frame_start);
        }
        for action in triggered {
            handle_hotkey_action(
                &action,
                manager,
                view,
                capture_engine,
                folder_tree,
                group_view,
            );
        }
    } else {
        let _ = internal_hotkeys.poll_triggered_actions();
    }

    let triggered: Vec<String> = global_hotkeys.poll_triggered_actions();
    if !triggered.is_empty() {
        loop_state.mark_changed(frame_start);
    }
    for action in triggered {
        handle_hotkey_action(
            &action,
            manager,
            view,
            capture_engine,
            folder_tree,
            group_view,
        );
    }
}

fn pump_fs(
    frame_start: Instant,
    loop_state: &mut MainLoopState,
    fs_rx: &mpsc::Receiver<utils::fs_watcher::FsEvent>,
    manager: &mut StickerManager,
    view: &mut StickerViewManager,
    group_view: &mut GroupViewManager,
) {
    let mut new_events = Vec::new();
    while let Ok(event) = fs_rx.try_recv() {
        new_events.push(event);
    }

    // Filter out non-sticker files and .trash to avoid save feedback loops.
    new_events.retain(|ev| {
        let path = match ev {
            utils::fs_watcher::FsEvent::Created(p) => p,
            utils::fs_watcher::FsEvent::Modified(p) => p,
            utils::fs_watcher::FsEvent::Deleted(p) => p,
            utils::fs_watcher::FsEvent::Renamed { to, .. } => to,
        };
        if path.components().any(|c| c.as_os_str() == ".trash") {
            return false;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        matches!(
            ext.as_str(),
            "png"
                | "jpg"
                | "jpeg"
                | "bmp"
                | "webp"
                | "gif"
                | "webm"
                | "mp4"
                | "mov"
                | "mkv"
                | "svg"
                | "ico"
                | "tiff"
                | "tif"
                | "txt"
                | "md"
                | "html"
                | "htm"
        )
    });

    if !new_events.is_empty() {
        let mut immediate_events = Vec::new();
        for ev in new_events {
            if matches!(&ev, utils::fs_watcher::FsEvent::Created(_)) {
                loop_state.pending_fs_events.push(ev);
                loop_state.fs_batch_last_event = frame_start;
            } else {
                immediate_events.push(ev);
            }
        }
        if !immediate_events.is_empty() {
            let _ = manager.handle_fs_events_batch(immediate_events);
            let _ = view.sync_with_manager(manager);
            loop_state.mark_changed(frame_start);
        }
    }

    if !loop_state.pending_fs_events.is_empty()
        && frame_start.duration_since(loop_state.fs_batch_last_event) >= FS_BATCH_DEBOUNCE
    {
        let batch = std::mem::take(&mut loop_state.pending_fs_events);
        let (created_ids, new_group_id) = manager.handle_fs_events_batch(batch);
        if !created_ids.is_empty() {
            let mut pt = windows::Win32::Foundation::POINT::default();
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
            }
            let (mx, my, mw, mh) = sticker::sticker_view::monitor_rect_at(pt.x, pt.y);
            let margin = 0.1_f32;
            let rect = (
                mx as f32 + mw as f32 * margin,
                my as f32 + mh as f32 * margin,
                mw as f32 * (1.0 - margin * 2.0),
                mh as f32 * (1.0 - margin * 2.0),
            );
            manager.arrange_new_stickers_on_screen(&created_ids, rect);
            manager.selection.clear();
            for sid in &created_ids {
                manager.selection.insert(*sid);
            }
            let _ = view.ensure_windows_for_ids(manager, &created_ids);
            if let Some(gid) = new_group_id {
                group_view.open_board(gid, manager);
            }
        }
        let _ = view.sync_with_manager(manager);
        loop_state.mark_changed(frame_start);
    }
}

fn pump_integration(
    frame_start: Instant,
    loop_state: &mut MainLoopState,
    manager: &mut StickerManager,
    view: &mut StickerViewManager,
    capture_engine: &mut CaptureSession,
    wanderer: &mut WandererBridge,
    screen_corners: &mut ScreenCornerTrigger,
) {
    for msg in wanderer.poll_incoming() {
        match msg {
            wanderer_api::WandererMessage::AddImages { paths } => {
                if let Ok(outcome) = manager.import_clipboard(ClipboardPayload::Paths(paths), None) {
                    apply_default_import_scale(manager, &outcome.sticker_ids);
                    let _ = view.ensure_windows_for_ids(manager, &outcome.sticker_ids);
                }
            }
            wanderer_api::WandererMessage::AddBuffers { buffers } => {
                for buf in buffers {
                    if let Ok(outcome) = manager.import_clipboard(ClipboardPayload::Buffer(buf), None)
                    {
                        apply_default_import_scale(manager, &outcome.sticker_ids);
                        let _ = view.ensure_windows_for_ids(manager, &outcome.sticker_ids);
                    }
                }
            }
            wanderer_api::WandererMessage::AddFolder { path } => {
                if let Ok(outcome) = manager.import_clipboard(ClipboardPayload::Folder(path), None)
                {
                    apply_default_import_scale(manager, &outcome.sticker_ids);
                    let _ = view.ensure_windows_for_ids(manager, &outcome.sticker_ids);
                }
            }
            wanderer_api::WandererMessage::AddImagesWithMeta { items } => {
                let paths: Vec<PathBuf> = items.iter().map(|m| PathBuf::from(&m.path)).collect();
                if let Ok(outcome) = manager.import_clipboard(ClipboardPayload::Paths(paths), None) {
                    apply_default_import_scale(manager, &outcome.sticker_ids);
                    for (sid, meta) in outcome.sticker_ids.iter().zip(items.into_iter()) {
                        if let Some(sticker) = manager.stickers.get_mut(sid) {
                            sticker.wanderer_meta = Some(meta);
                        }
                    }
                    let _ = view.ensure_windows_for_ids(manager, &outcome.sticker_ids);
                    loop_state.mark_changed(frame_start);
                }
            }
            wanderer_api::WandererMessage::SyncUpdate { path } => {
                manager.handle_external_file_update(&path);
                let _ = view.sync_with_manager(manager);
            }
        }
    }

    if let Some(corner_action) = screen_corners.poll() {
        let effects = handle_corner_action(corner_action, manager, view, capture_engine);
        let mut should_exit = false;
        apply_app_effects(&effects, frame_start, loop_state, &mut should_exit);
    }
}

fn pump_capture(
    _frame_start: Instant,
    _loop_state: &mut MainLoopState,
    manager: &mut StickerManager,
    view: &mut StickerViewManager,
    capture_engine: &mut CaptureSession,
) {
    // Keep sticker passthrough HWNDs in sync so element detection sees the desktop beneath.
    if capture_engine.is_overlay_active() {
        capture_engine.set_passthrough_hwnds(view.all_hwnds());
    }
    capture_engine.pump();
    let capture_last_rect = capture_engine.last_rect();
    if let Some(capture_result) = capture_engine.poll_result() {
        match capture_result {
            CaptureResult::Captured(image_data) => {
                if let Ok(outcome) = manager.import_clipboard(ClipboardPayload::Buffer(image_data), None)
                {
                    if let Some(rect) = capture_last_rect {
                        let nr = rect.normalized();
                        for id in &outcome.sticker_ids {
                            if let Some(sticker) = manager.stickers.get_mut(id) {
                                let (dw, dh) = sticker.display_size();
                                if dw > 0.0 && dh > 0.0 {
                                    let sx = nr.w as f32 / dw;
                                    let sy = nr.h as f32 / dh;
                                    let s = sx.min(sy).clamp(0.05, 20.0);
                                    sticker.transform.scale = s;
                                    sticker.transform.x = nr.x as f32;
                                    sticker.transform.y = nr.y as f32;
                                }
                                manager.mark_dirty(*id);
                            }
                        }
                    } else {
                        apply_default_import_scale(manager, &outcome.sticker_ids);
                    }
                    let _ = view.ensure_windows_for_ids(manager, &outcome.sticker_ids);
                }
            }
            CaptureResult::TextRecognized(text) => {
                if let Ok(outcome) = manager.import_clipboard(ClipboardPayload::Text(text), None) {
                    if let Some(rect) = capture_last_rect {
                        let nr = rect.normalized();
                        for id in &outcome.sticker_ids {
                            if let Some(sticker) = manager.stickers.get_mut(id) {
                                sticker.transform.x = nr.x as f32;
                                sticker.transform.y = nr.y as f32;
                                manager.mark_dirty(*id);
                            }
                        }
                    }
                    let _ = view.ensure_windows_for_ids(manager, &outcome.sticker_ids);
                }
            }
            CaptureResult::Cancelled => {}
            CaptureResult::Error(e) => {
                log_debug_error("capture error", &e);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn pump_ui(
    frame_start: Instant,
    loop_state: &mut MainLoopState,
    config: &mut AppConfig,
    default_layout: &std::path::Path,
    manager: &mut StickerManager,
    view: &mut StickerViewManager,
    group_view: &mut GroupViewManager,
    folder_tree: &mut FolderTreeUI,
    pick_folder_mode: &mut PickFolderMode,
    fs_watcher: &mut FsWatcher,
    capture_engine: &mut CaptureSession,
    tray: &TrayIcon,
    wanderer: &WandererBridge,
    internal_hotkeys: &mut InternalHotkeyManager,
    global_hotkeys: &mut GlobalHotkeyManager,
) -> bool {
    let view_events = view.pump_messages_with_events();
    let _ = crate::sticker::sticker_group::group_header::take_z_dirty();
    if capture_engine.is_overlay_active() {
        capture_engine.raise_overlay();
    }
    let had_view_events = !view_events.is_empty();
    for event in view_events {
        let had_scroll = handle_view_event(
            event,
            manager,
            view,
            group_view,
            folder_tree,
            default_layout,
            pick_folder_mode,
            wanderer,
        );
        if had_scroll {
            loop_state.scroll_undo_pending = true;
            loop_state.scroll_undo_last_activity = frame_start;
        }
    }
    if had_view_events {
        loop_state.mark_changed(frame_start);
    }

    crate::components::editable_text::pump_messages();
    crate::components::editable_text::poll_dismiss();
    if let Some((tag, result)) = crate::components::editable_text::poll_result() {
        let mut edited_id = None;
        let mut consumed = false;
        if let Ok(guard) = TEXT_EDIT_STICKER.lock() {
            if let Some((edit_tag, sticker_id)) = *guard {
                if edit_tag == tag {
                    consumed = true;
                    edited_id = Some(sticker_id);
                    if let crate::components::editable_text::EditResult::Committed(new_text) =
                        result.clone()
                    {
                        manager.update_text_content(sticker_id, new_text);
                        if let Some(sticker) = manager.stickers.get(&sticker_id) {
                            view.rebuild_sticker_content(sticker);
                        }
                        loop_state.mark_changed(frame_start);
                    }
                }
            }
        }
        if consumed {
            if let Some(sid) = edited_id {
                view.set_sticker_visible_hwnd(sid, true);
            }
            let _ = view.sync_with_manager(manager);
            if let Ok(mut guard) = TEXT_EDIT_STICKER.lock() {
                *guard = None;
            }
        } else if let Ok(mut pr) = crate::components::editable_text::pending_result_lock() {
            *pr = Some((tag, result));
        }
    }

    group_view.pump(manager, view);
    folder_tree.pump(manager);

    for action in folder_tree.drain_actions() {
        match action {
            components::folder_tree::FolderTreeAction::SwitchLayout(path) => {
                if let Ok(new_groups) = folder_tree.switch_layout(&path, manager) {
                    println!("Switched to layout: {}", path.display());
                    config.last_layout_folder = Some(path.clone());
                    let _ = config.save();
                    loop_state.pending_fs_events.clear();
                    fs_watcher.switch_watch(&path);
                    println!("Switched FS watcher to: {}", path.display());
                    // Restore board open-state and reveal group members before
                    // syncing the view so that all windows are created in one pass
                    // (avoids creating them twice, which reduces DWM churn).
                    group_view.restore_opened_boards(manager);
                    for gid in new_groups {
                        group_view.open_board(gid, manager);
                    }
                    let _ = view.sync_with_manager(manager);
                    view.force_present_all();
                    println!("Synced view and presented all for new layout");
                    folder_tree.rebuild_tree(manager);
                    manager.clear_undo_redo();
                    loop_state.autosave_dirty = false;
                }
            }
            components::folder_tree::FolderTreeAction::RootRegistered(path) => {
                config.register_root(path);
                let _ = config.save();
            }
            components::folder_tree::FolderTreeAction::RootUnregistered(path) => {
                config.unregister_root(&path);
                let _ = config.save();
            }
            components::folder_tree::FolderTreeAction::SubfolderCreated(_) => {
                folder_tree.rebuild_tree(manager);
            }
            components::folder_tree::FolderTreeAction::FolderRenamed { from, to } => {
                if manager.active_layout_root.as_deref() == Some(&from) {
                    manager.set_active_layout_root(&to);
                    fs_watcher.switch_watch(&to);
                }
                folder_tree.rebuild_tree(manager);
            }
            components::folder_tree::FolderTreeAction::FolderPicked(folder) => {
                let mode = *pick_folder_mode;
                *pick_folder_mode = PickFolderMode::MoveOnly;

                match mode {
                    PickFolderMode::MoveOnly => {
                        let _ = manager.move_selected_files_to_folder(&folder);
                        autosave_layout(manager, default_layout);
                        let _ = view.sync_with_manager(manager);
                    }
                    PickFolderMode::MoveAndSwitch => {
                        let _ = manager.move_selected_files_to_folder(&folder);
                        autosave_layout(manager, default_layout);
                        let _ = view.sync_with_manager(manager);
                        folder_tree.request_switch_layout(folder);
                    }
                    PickFolderMode::CopyOnly => {
                        let _ = manager.copy_selected_to_folder(&folder);
                    }
                }
            }
        }
    }

    settings_window::pump_messages();
    if !tray.pump_messages() {
        return true;
    }

    let mut should_exit = false;
    let mut tray_modified = false;
    for command in tray.poll_commands() {
        if let Some(app_action) = app_action_from_tray(command) {
            let effects = reduce_action(
                app_action,
                manager,
                view,
                capture_engine,
                Some(folder_tree),
                Some(group_view),
            );
            apply_app_effects(&effects, frame_start, loop_state, &mut should_exit);
            continue;
        }

        match command {
            TrayCommand::ShowStatus => {
                println!(
                    "status: stickers={}, groups={}, selected={}",
                    manager.stickers.len(),
                    manager.groups.len(),
                    manager.selection.len()
                );
            }
            TrayCommand::OpenSettings => {
                if !loop_state.settings_window_open {
                    settings_window::show(config);
                    loop_state.settings_window_open = true;
                }
            }
            TrayCommand::CreateBoard => {
                if manager.selection.is_empty() {
                    let _ = group_view.create_empty_board(manager, "Group");
                } else if let Some(group_id) = manager.group_selected("Group") {
                    group_view.open_board(group_id, manager);
                    let _ = view.sync_with_manager(manager);
                }
                tray_modified = true;
            }
            TrayCommand::OpenFolderTree => {
                folder_tree.toggle_visible(manager);
            }
            TrayCommand::ShowUnposted => {
                manager.show_unposted(true);
                let _ = view.sync_with_manager(manager);
                tray_modified = true;
            }
            TrayCommand::PasteFromClipboard
            | TrayCommand::ShowAllHidden
            | TrayCommand::ToggleSolo
            | TrayCommand::SaveLayout
            | TrayCommand::DestroyAllStickers
            | TrayCommand::StartCapture
            | TrayCommand::ToggleLayout
            | TrayCommand::Exit => {}
        }
    }

    if tray_modified {
        loop_state.mark_changed(frame_start);
    }

    for event in settings_window::poll_events() {
        match event {
            settings_window::SettingsEvent::Updated(_) => {}
            settings_window::SettingsEvent::Applied(applied) => {
                config.pointer_modifiers = applied.pointer_modifiers;
                for (action, binding) in applied.hotkeys {
                    config.hotkeys.insert(action, binding);
                }
                config.language = normalize_lang(&applied.language).to_string();
                utils::localize::set_lang(&config.language);
                config.theme.group_theme_palette = applied.group_theme_palette;
                config.theme.group_theme_cycle = applied.group_theme_cycle;
                config.sticker_defaults.rclick_longpress_ms = applied.rclick_longpress_ms;
                config.sticker_defaults.preview_zoom = applied.preview_zoom;
                config.sticker_defaults.detail_inspect_window_factor =
                    applied.detail_inspect_window_factor;
                config.sticker_defaults.detail_inspect_view_factor =
                    applied.detail_inspect_view_factor;
                config.sticker_defaults.thumbnail_size = applied.thumbnail_size;
                config.sticker_defaults.layout_overlap_ratio = applied.layout_overlap_ratio;
                config.sticker_defaults.layout_mode = applied.layout_mode;
                config.sticker_defaults.layout_spacing = applied.layout_spacing;
                config.sticker_defaults.layout_container_tolerance =
                    applied.layout_container_tolerance;
                config.sticker_defaults.layout_weight_iters = applied.layout_weight_iters;
                config.sticker_defaults.layout_aspect_probes = applied.layout_aspect_probes;
                config.sticker_defaults.layout_similar_area_weight =
                    applied.layout_similar_area_weight;
                config.sticker_defaults.penalty_container_change = applied.penalty_container_change;
                config.sticker_defaults.penalty_area_similarity = applied.penalty_area_similarity;
                config.sticker_defaults.penalty_fill_gap = applied.penalty_fill_gap;
                manager.layout_overlap_ratio = applied.layout_overlap_ratio;
                manager.layout_mode = LayoutMode::from_config_str(&config.sticker_defaults.layout_mode);
                manager.layout_spacing = config.sticker_defaults.layout_spacing;
                manager.layout_container_tolerance = config.sticker_defaults.layout_container_tolerance;
                manager.layout_weight_iters = config.sticker_defaults.layout_weight_iters;
                manager.layout_aspect_probes = config.sticker_defaults.layout_aspect_probes;
                manager.layout_similar_area_weight = config.sticker_defaults.layout_similar_area_weight;
                manager.penalty_container_change = config.sticker_defaults.penalty_container_change;
                manager.penalty_area_similarity = config.sticker_defaults.penalty_area_similarity;
                manager.penalty_fill_gap = config.sticker_defaults.penalty_fill_gap;
                let _ = config.save();

                sticker_view::set_pointer_modifier_bindings(config.pointer_modifiers.clone());
                sticker_view::set_preview_inspect_config(
                    config.sticker_defaults.rclick_longpress_ms,
                    config.sticker_defaults.preview_zoom,
                    config.sticker_defaults.detail_inspect_window_factor,
                    config.sticker_defaults.detail_inspect_view_factor,
                );
                sticker_view::set_thumbnail_capture_size(config.sticker_defaults.thumbnail_size);
                manager.set_group_theme_options(
                    config.theme.group_theme_palette.clone(),
                    config.theme.group_theme_cycle,
                );
                sticker_view::set_group_theme_palette(config.theme.group_theme_palette.clone());
                tray::set_language(&config.language);

                manager.hotkeys.bindings.clear();
                for (action, binding) in config.hotkey_defaults() {
                    let scope = if binding.global {
                        HotkeyScope::Global
                    } else {
                        HotkeyScope::Internal
                    };
                    for key in split_hotkey_bindings(&binding.key) {
                        manager.register_hotkey(&action, key, scope);
                    }
                }
                if let Some(binding) = config.hotkeys.get("delete_selected")
                    && let Some(first_key) = first_hotkey_binding(&binding.key)
                {
                    components::context_menu::set_delete_shortcut(&first_key);
                }
                sync_menu_shortcuts(&config);

                internal_hotkeys.sync_from_manager(manager);
                *global_hotkeys = GlobalHotkeyManager::new();
                sync_global_hotkeys(global_hotkeys, manager);
                loop_state.mark_changed(frame_start);
            }
            settings_window::SettingsEvent::Closed => {
                loop_state.settings_window_open = false;
                *global_hotkeys = GlobalHotkeyManager::new();
                sync_global_hotkeys(global_hotkeys, manager);
            }
        }
    }

    should_exit
}

fn pump_persistence(
    frame_start: Instant,
    loop_state: &mut MainLoopState,
    manager: &mut StickerManager,
) {
    if loop_state.scroll_undo_pending
        && frame_start.duration_since(loop_state.scroll_undo_last_activity) >= SCROLL_UNDO_DEBOUNCE
    {
        manager.commit_undo_group();
        loop_state.scroll_undo_pending = false;
    }

    if ui::debug_window::is_open() {
        let (undo, redo) = manager.undo_history_summary();
        ui::debug_window::push_snapshot(ui::debug_window::UndoDebugSnapshot {
            undo_stack: undo,
            redo_stack: redo,
        });
    }

    if loop_state.autosave_dirty
        && frame_start.duration_since(loop_state.autosave_last_change) >= AUTOSAVE_DEBOUNCE
        && frame_start.duration_since(loop_state.autosave_last_save) >= AUTOSAVE_DEBOUNCE
    {
        if let Some(root) = &manager.active_layout_root {
            let _ = manager.save_layout(&root.join(".default.layoutdata"));
        }
        loop_state.autosave_dirty = false;
        loop_state.autosave_last_save = frame_start;
    }
}

fn app_action_from_hotkey(action: &str) -> Option<AppAction> {
    match action {
        "paste_sticker" => Some(AppAction::PasteClipboard {
            respect_selected_board: true,
        }),
        "toggle_solo" => Some(AppAction::ToggleSolo),
        "hide_selected" => Some(AppAction::HideSelected),
        "show_all_hidden" => Some(AppAction::ShowAllHidden),
        "open_folder_tree" => Some(AppAction::OpenFolderTree),
        "group_selected" => Some(AppAction::CreateBoard),
        "ungroup_selected" => Some(AppAction::UngroupSelected),
        "delete_selected" => Some(AppAction::DeleteSelected),
        "undo" => Some(AppAction::Undo),
        "redo" | "redo_alt" => Some(AppAction::Redo),
        "select_all" => Some(AppAction::SelectAll),
        "arrange_layout" => Some(AppAction::ArrangeLayout),
        "copy_to_clipboard" => Some(AppAction::CopyToClipboard),
        "bring_to_front" => Some(AppAction::BringToFront),
        "send_to_back" => Some(AppAction::SendToBack),
        "lock_selected" => Some(AppAction::LockSelected),
        "unlock_selected" => Some(AppAction::UnlockSelected),
        "mirror_selected" => Some(AppAction::MirrorSelected),
        "rotate_selected" => Some(AppAction::RotateSelected),
        "rotate_ccw_selected" => Some(AppAction::RotateCCWSelected),
        "reset_rotate_flip_selected" => Some(AppAction::ResetRotateFlipSelected),
        "reset_transform_selected" => Some(AppAction::ResetTransformSelected),
        "reset_inner_transform_selected" => Some(AppAction::ResetInnerTransformSelected),
        "toggle_layout" => Some(AppAction::ToggleLayoutVisibility),
        "capture_free_rect" => Some(AppAction::StartCapture(CaptureRequest::FreeRect)),
        "capture_window" => Some(AppAction::StartCapture(CaptureRequest::ActiveWindow)),
        "capture_repeat_last" => Some(AppAction::StartCapture(CaptureRequest::RepeatLast)),
        "capture_delayed" => Some(AppAction::StartCapture(CaptureRequest::Delayed(3000))),
        _ => None,
    }
}

fn app_action_from_tray(command: TrayCommand) -> Option<AppAction> {
    match command {
        TrayCommand::PasteFromClipboard => Some(AppAction::PasteClipboard {
            respect_selected_board: true,
        }),
        TrayCommand::ShowAllHidden => Some(AppAction::ShowAllHidden),
        TrayCommand::ShowUnposted => Some(AppAction::ShowUnposted),
        TrayCommand::ToggleSolo => Some(AppAction::ToggleSolo),
        TrayCommand::OpenFolderTree => Some(AppAction::OpenFolderTree),
        TrayCommand::CreateBoard => Some(AppAction::CreateBoard),
        TrayCommand::SaveLayout => Some(AppAction::SaveLayout),
        TrayCommand::DestroyAllStickers => Some(AppAction::DestroyAllStickers),
        TrayCommand::StartCapture => Some(AppAction::StartCapture(CaptureRequest::FreeRect)),
        TrayCommand::ToggleLayout => Some(AppAction::ToggleLayoutVisibility),
        TrayCommand::Exit => Some(AppAction::RequestExit),
        _ => None,
    }
}

fn app_action_from_corner(action: screen_corner::CornerAction) -> AppAction {
    match action {
        screen_corner::CornerAction::StartCapture => AppAction::StartCapture(CaptureRequest::FreeRect),
        screen_corner::CornerAction::ToggleLayout => AppAction::ToggleLayoutVisibility,
        screen_corner::CornerAction::ShowAllHidden => AppAction::ShowAllHidden,
        screen_corner::CornerAction::PasteClipboard => AppAction::PasteClipboard {
            respect_selected_board: false,
        },
    }
}

fn reduce_action(
    action: AppAction,
    manager: &mut StickerManager,
    view: &mut StickerViewManager,
    capture: &mut CaptureSession,
    folder_tree: Option<&mut FolderTreeUI>,
    group_view: Option<&mut GroupViewManager>,
) -> Vec<AppEffect> {
    let mut effects = Vec::new();

    match action {
        AppAction::PasteClipboard {
            respect_selected_board: _,
        } => {
            if let Ok(Some(payload)) = read_clipboard_payload() {
                // Always import at the top level — never add new stickers into a group.
                let result = manager.import_clipboard(payload, None);

                match result {
                    Ok(outcome) => {
                        apply_default_import_scale(manager, &outcome.sticker_ids);
                        if outcome.group_id.is_none() && outcome.sticker_ids.len() > 1 {
                            let mut pt = windows::Win32::Foundation::POINT::default();
                            unsafe {
                                let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
                            }
                            let (mx, my, mw, mh) = sticker_view::monitor_rect_at(pt.x, pt.y);
                            let margin = 0.1_f32;
                            let rect = (
                                mx as f32 + mw as f32 * margin,
                                my as f32 + mh as f32 * margin,
                                mw as f32 * (1.0 - margin * 2.0),
                                mh as f32 * (1.0 - margin * 2.0),
                            );
                            manager.arrange_new_stickers_on_screen(&outcome.sticker_ids, rect);
                        }
                        manager.selection.clear();
                        for sid in &outcome.sticker_ids {
                            manager.selection.insert(*sid);
                        }
                        let _ = view.sync_with_manager(manager);
                        view.force_present_all();
                        effects.push(AppEffect::MarkChanged);
                    }
                    Err(err) => log_debug_error("paste failed", &err),
                }
            }
        }
        AppAction::ToggleSolo => {
            manager.solo_selected();
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::HideSelected => {
            manager.hide_selected();
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::ShowAllHidden => {
            manager.show_all_hidden();
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::ShowUnposted => {
            manager.show_unposted(true);
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::ToggleLayoutVisibility => {
            manager.toggle_all_visibility();
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::StartCapture(request) => {
            capture.start(request);
        }
        AppAction::OpenFolderTree => {
            if let Some(folder_tree) = folder_tree {
                folder_tree.toggle_visible(manager);
            }
        }
        AppAction::CreateBoard => {
            if manager.selection.is_empty() {
                if let Some(group_view) = group_view {
                    let _ = group_view.create_empty_board(manager, "Group");
                    effects.push(AppEffect::MarkChanged);
                }
            } else if let Some(group_id) = manager.group_selected("Group") {
                if let Some(group_view) = group_view {
                    group_view.open_board(group_id, manager);
                }
                let _ = view.sync_with_manager(manager);
                effects.push(AppEffect::MarkChanged);
            }
        }
        AppAction::UngroupSelected => {
            manager.ungroup_selected();
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::DeleteSelected => {
            let trash = manager
                .active_layout_root
                .clone()
                .unwrap_or_else(|| PathBuf::from("./data/trash"));
            let _ = manager.delete_selected_to_trash(&trash.join(".trash"));
            let _ = view.sync_with_manager(manager);
            view.focus_any_visible(manager);
            if let Some(root) = &manager.active_layout_root {
                let _ = manager.save_layout(&root.join(".default.layoutdata"));
            }
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::Undo => {
            manager.undo();
            let _ = view.sync_with_manager(manager);
            view.focus_any_visible(manager);
            windows_platform::mark_sticker_focused();
            if let Some(root) = &manager.active_layout_root {
                let _ = manager.save_layout(&root.join(".default.layoutdata"));
            }
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::Redo => {
            manager.redo();
            let _ = view.sync_with_manager(manager);
            view.focus_any_visible(manager);
            windows_platform::mark_sticker_focused();
            if let Some(root) = &manager.active_layout_root {
                let _ = manager.save_layout(&root.join(".default.layoutdata"));
            }
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::SelectAll => {
            manager.select_all_contextual();
            let _ = view.update_selection_highlights(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::ArrangeLayout => {
            let mut pt = windows::Win32::Foundation::POINT::default();
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
            }
            let (mx, my, mw, mh) = sticker_view::monitor_rect_at(pt.x, pt.y);
            let margin = 0.1_f32;
            let screen_rect = (
                mx as f32 + mw as f32 * margin,
                my as f32 + mh as f32 * margin,
                mw as f32 * (1.0 - margin * 2.0),
                mh as f32 * (1.0 - margin * 2.0),
            );
            manager.arrange_selected_dp(screen_rect);
            let _ = view.sync_with_manager(manager);
            windows_platform::mark_sticker_focused();
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::CopyToClipboard => {
            let paths = manager.collect_selected_paths();
            if !paths.is_empty() {
                let _ = windows_platform::copy_paths_to_clipboard(&paths);
            }
        }
        AppAction::BringToFront => {
            for id in manager.selection.clone() {
                manager.bring_to_front(id);
            }
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::SendToBack => {
            for id in manager.selection.clone() {
                manager.send_to_back(id);
            }
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::LockSelected => {
            let _ = manager.execute_command(sticker_core::StickerCommand::Lock);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::UnlockSelected => {
            let _ = manager.execute_command(sticker_core::StickerCommand::Unlock);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::MirrorSelected => {
            manager.mirror_selected();
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::RotateSelected => {
            manager.rotate_selected(90);
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::RotateCCWSelected => {
            manager.rotate_selected(-90);
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::ResetRotateFlipSelected => {
            let ids: Vec<_> = manager.selection.iter().copied().collect();
            for sid in ids {
                if let Some(sticker) = manager.stickers.get_mut(&sid) {
                    sticker.transform.rotation_deg = 0;
                    sticker.view_rotation_deg = 0;
                    sticker.mirrored = false;
                    sticker.mirrored_vertical = false;
                }
                manager.mark_dirty(sid);
            }
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::ResetTransformSelected => {
            let ids: Vec<_> = manager.selection.iter().copied().collect();
            for sid in ids {
                if let Some(s) = manager.stickers.get_mut(&sid) {
                    s.transform.scale = 1.0;
                    s.transform.rotation_deg = 0;
                    s.view_rotation_deg = 0;
                    s.mirrored = false;
                    s.mirrored_vertical = false;
                    s.crop = None;
                }
                manager.mark_dirty(sid);
            }
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::ResetInnerTransformSelected => {
            let ids: Vec<_> = manager.selection.iter().copied().collect();
            for sid in ids {
                if let Some(s) = manager.stickers.get_mut(&sid) {
                    let (old_w, old_h) = s.display_size();
                    let center_x = s.transform.x + old_w * 0.5;
                    let center_y = s.transform.y + old_h * 0.5;

                    let source_w = s.width.max(1.0);
                    let source_h = s.height.max(1.0);
                    let contain_scale = (old_w / source_w)
                        .min(old_h / source_h)
                        .clamp(0.002, 20.0);

                    s.crop = None;
                    s.view_rotation_deg = 0;
                    s.transform.scale = contain_scale;

                    let (new_w, new_h) = s.display_size();
                    s.transform.x = center_x - new_w * 0.5;
                    s.transform.y = center_y - new_h * 0.5;
                }
                manager.mark_dirty(sid);
            }
            let _ = view.sync_with_manager(manager);
            effects.push(AppEffect::MarkChanged);
        }
        AppAction::SaveLayout => {
            if let Some(root) = &manager.active_layout_root {
                let _ = manager.save_layout(&root.join(".default.layoutdata"));
            }
        }
        AppAction::DestroyAllStickers => {
            if confirm_destroy_all_stickers() {
                manager.destroy_all_stickers();
                let _ = view.sync_with_manager(manager);
                if let Some(root) = &manager.active_layout_root {
                    let _ = manager.save_layout(&root.join(".default.layoutdata"));
                }
                effects.push(AppEffect::MarkChanged);
            }
        }
        AppAction::RequestExit => effects.push(AppEffect::RequestExit),
    }

    effects
}

fn split_hotkey_bindings(raw: &str) -> Vec<String> {
    raw
        .split(|c| c == '|' || c == ';' || c == '\n')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
        .map(|s| s.to_string())
        .collect()
}

fn first_hotkey_binding(raw: &str) -> Option<String> {
    split_hotkey_bindings(raw).into_iter().next()
}

fn handle_hotkey_action(
    action: &str,
    manager: &mut StickerManager,
    view: &mut StickerViewManager,
    capture: &mut CaptureSession,
    folder_tree: &mut FolderTreeUI,
    group_view: &mut GroupViewManager,
) {
    if let Some(app_action) = app_action_from_hotkey(action) {
        let _ = reduce_action(
            app_action,
            manager,
            view,
            capture,
            Some(folder_tree),
            Some(group_view),
        );
        return;
    }

    match action {
        "debug_z_view" => {
            let on = sticker_view::toggle_debug_z_view();
            println!("[debug] z-order overlay: {}", if on { "ON" } else { "OFF" });
            let _ = view.sync_with_manager(manager);
        }
        "debug_undo_history" => {
            // prepare_toggle_debug_window();
            println!("[debug] undo history open");
            ui::debug_window::toggle();
        }
        _ => {}
    }
}

fn handle_corner_action(
    action: screen_corner::CornerAction,
    manager: &mut StickerManager,
    view: &mut StickerViewManager,
    capture: &mut CaptureSession,
) -> Vec<AppEffect> {
    let app_action = app_action_from_corner(action);
    reduce_action(app_action, manager, view, capture, None, None)
}

fn handle_view_event(
    event: sticker_view::ViewEvent,
    manager: &mut StickerManager,
    view: &mut StickerViewManager,
    group_view: &mut GroupViewManager,
    folder_tree: &mut FolderTreeUI,
    default_layout: &std::path::Path,
    switch_after_pick_move: &mut PickFolderMode,
    wanderer: &wanderer_api::WandererBridge,
) -> bool {
    // Returns true if a scroll-based undo group was started/continued.
    let mut scroll_undo_active = false;
    match event {
        sticker_view::ViewEvent::StickerClicked { id, ctrl, shift } => {
            if ctrl || shift {
                manager.toggle_select(id);
            } else {
                manager.selection.clear();
                manager.selection.insert(id);
            }
            manager.sanitize_selection_hierarchy();
            // Raise the clicked sticker (or its group tree) above everything else.
            manager.bring_interactive_to_front(id);
            // Update selection highlights for all stickers so that previously
            // selected stickers lose their visual highlight immediately.
            let _ = view.update_selection_highlights(manager);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::StickerMoved { id, dx, dy } => {
            // Snapshot for undo before the first move tick.
            let had_undo = manager.has_pending_undo();
            if manager.group_id_by_frame(id).is_some() {
                let affected = manager.affected_ids_for_frame(id);
                manager.begin_undo_group(&affected);
            } else if manager.selection.contains(&id) {
                let ids: Vec<_> = manager.selection.iter().copied().collect();
                manager.begin_undo_group(&ids);
            } else {
                manager.begin_undo_group(&[id]);
            }

            // Raise the dragged sticker (or group tree) to the top only on
            // the first drag tick (pending_undo was None before begin_undo_group).
            // Doing it every tick would trigger a full z-reorder each frame,
            // causing flicker.
            if !had_undo {
                manager.bring_interactive_to_front(id);
            }

            // If this is a group frame nested inside a parent group, use the
            // drag variant that skips ancestor refresh so the user can drag
            // the sub-group out of its parent.
            let is_nested_frame = manager.group_id_by_frame(id).is_some()
                && manager.stickers.get(&id).and_then(|s| s.group_id).is_some();
            let is_frame = manager.group_id_by_frame(id).is_some();
            if is_frame {
                // Ensure the frame is in the selection so move_selected covers it.
                if !manager.selection.contains(&id) {
                    manager.selection.clear();
                    manager.selection.insert(id);
                    let _ = view.update_selection_highlights(manager);
                }
                // move_selected now handles group frames properly (moves descendants).
                manager.move_selected(Vec2 { x: dx, y: dy });
                if is_nested_frame {
                    // Only refresh this group, not ancestors (allows dragging out).
                    if let Some(gid) = manager.group_id_by_frame(id) {
                        manager.refresh_board_frame(gid);
                    }
                } else {
                    // Refresh the group and ancestors normally.
                    if let Some(gid) = manager.group_id_by_frame(id) {
                        manager.refresh_board_and_ancestors(gid);
                    }
                }
                let _ = view.sync_with_manager(manager);
                return scroll_undo_active;
            }

            if !manager.selection.contains(&id) {
                manager.selection.clear();
                manager.selection.insert(id);
                let _ = view.update_selection_highlights(manager);
            }
            if manager.selection.contains(&id) {
                manager.move_selected(Vec2 { x: dx, y: dy });
            } else {
                if let Some(s) = manager.stickers.get_mut(&id) {
                    s.transform.x += dx;
                    s.transform.y += dy;
                }
                manager.mark_dirty(id);
            }
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::StickerMoveEnded { id } => {
            // Commit undo group before refresh (refresh may alter transforms).
            manager.commit_undo_group();
            // After move completes, refresh group frames for moved stickers
            // so that Adaptive-mode groups resize to fit their children.
            let mut ids: Vec<_> = if manager.selection.contains(&id) {
                manager.selection.iter().copied().collect()
            } else {
                vec![id]
            };
            if !ids.contains(&id) {
                ids.push(id);
            }
            manager.refresh_frames_for_stickers(&ids);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::StickerScaled { id, factor, focus } => {
            // Promote only on first scale tick to avoid z-order churn.
            let had_undo = manager.has_pending_undo();
            // Snapshot for undo on first scale tick.
            if manager.group_id_by_frame(id).is_some() {
                let affected = manager.affected_ids_for_frame(id);
                manager.begin_undo_group(&affected);
            } else if manager.selection.contains(&id) {
                let ids: Vec<_> = manager.selection.iter().copied().collect();
                manager.begin_undo_group(&ids);
            } else {
                manager.begin_undo_group(&[id]);
            }
            if !had_undo {
                manager.bring_interactive_to_front(id);
            }
            scroll_undo_active = true;
            // Only use single-group fast path when this group is NOT
            // part of a multi-selection.
            if !manager.selection.contains(&id) || manager.selection.len() <= 1 {
                if manager.scale_board_frame_and_descendants_at(id, factor, focus) {
                    let _ = view.sync_with_manager(manager);
                    return scroll_undo_active;
                }
            }
            if !manager.selection.contains(&id) {
                manager.selection.clear();
                manager.selection.insert(id);
                manager.sanitize_selection_hierarchy();
                let _ = view.update_selection_highlights(manager);
            }
            // scale_selected_at now handles group frames (scales descendants).
            manager.scale_selected_at(factor, focus);
            let ids: Vec<_> = manager.selection.iter().copied().collect();
            manager.refresh_frames_for_stickers(&ids);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::TextFontScaled { id, factor } => {
            let had_undo = manager.has_pending_undo();
            manager.begin_undo_group(&[id]);
            if !had_undo {
                manager.bring_interactive_to_front(id);
            }
            scroll_undo_active = true;
            if let Some(sticker) = manager.stickers.get_mut(&id) {
                sticker.font_scale = (sticker.font_scale * factor).clamp(0.1, 20.0);
                manager.mark_dirty(id);
            }
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::StickerRotatedInWindow { id, delta_deg } => {
            if delta_deg == 0 {
                return scroll_undo_active;
            }
            let had_undo = manager.has_pending_undo();
            if manager.selection.contains(&id) {
                let ids: Vec<_> = manager.selection.iter().copied().collect();
                manager.begin_undo_group(&ids);
            } else {
                manager.begin_undo_group(&[id]);
            }
            if !had_undo {
                manager.bring_interactive_to_front(id);
            }
            scroll_undo_active = true;
            if !manager.selection.contains(&id) {
                manager.selection.clear();
                manager.selection.insert(id);
                manager.sanitize_selection_hierarchy();
                let _ = view.update_selection_highlights(manager);
            }
            for sid in manager.selection.clone() {
                manager.rotate_sticker_in_window(sid, delta_deg);
            }
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::StickerRotated { id, delta_deg } => {
            let had_undo = manager.has_pending_undo();
            // Snapshot for undo on first rotate tick.
            if manager.group_id_by_frame(id).is_some() {
                let affected = manager.affected_ids_for_frame(id);
                manager.begin_undo_group(&affected);
            } else if manager.selection.contains(&id) {
                let ids: Vec<_> = manager.selection.iter().copied().collect();
                manager.begin_undo_group(&ids);
            } else {
                manager.begin_undo_group(&[id]);
            }
            if !had_undo {
                manager.bring_interactive_to_front(id);
            }
            if delta_deg != 0 && manager.rotate_board_frame_and_descendants(id, delta_deg) {
                let _ = view.sync_with_manager(manager);
                return scroll_undo_active;
            }
            if !manager.selection.contains(&id) {
                manager.selection.clear();
                manager.selection.insert(id);
                manager.sanitize_selection_hierarchy();
                let _ = view.update_selection_highlights(manager);
            }
            if delta_deg != 0 {
                if manager.selection.contains(&id) {
                    manager.rotate_selected(delta_deg);
                    let ids: Vec<_> = manager.selection.iter().copied().collect();
                    manager.refresh_frames_for_stickers(&ids);
                } else if let Some(s) = manager.stickers.get_mut(&id) {
                    s.rotate(delta_deg);
                    manager.mark_dirty(id);
                    manager.refresh_frames_for_stickers(&[id]);
                }
                let _ = view.sync_with_manager(manager);
            }
        }
        sticker_view::ViewEvent::StickerRotationEnded { id: _ } => {
            manager.commit_undo_group();
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::OpacityChanged { id, delta } => {
            // Promote only on first tick; repeated promotion causes z-order churn/flicker.
            let had_undo = manager.has_pending_undo();
            // Snapshot for undo on first opacity tick.
            if manager.group_id_by_frame(id).is_some() {
                let affected = manager.affected_ids_for_frame(id);
                manager.begin_undo_group(&affected);
            } else if manager.selection.contains(&id) {
                let ids: Vec<_> = manager.selection.iter().copied().collect();
                manager.begin_undo_group(&ids);
            } else {
                manager.begin_undo_group(&[id]);
            }
            if !had_undo {
                manager.bring_interactive_to_front(id);
            }
            scroll_undo_active = true;
            if manager.opacity_board_frame_and_descendants(id, delta) {
                let _ = view.sync_opacity(manager);
                return scroll_undo_active;
            }
            if manager.selection.contains(&id) {
                let ids: Vec<_> = manager.selection.iter().copied().collect();
                for sid in ids {
                    if let Some(s) = manager.stickers.get_mut(&sid) {
                        s.opacity = (s.opacity + delta).clamp(0.05, 1.0);
                    }
                    manager.mark_dirty(sid);
                }
            } else {
                if let Some(s) = manager.stickers.get_mut(&id) {
                    s.opacity = (s.opacity + delta).clamp(0.05, 1.0);
                }
                manager.mark_dirty(id);
            }
            let _ = view.sync_opacity(manager);
        }
        sticker_view::ViewEvent::BoxSelectUpdated { rect, source_id, additive } => {
            // Real-time selection during Ctrl+drag box select.
            if let Some(group_id) = manager.group_id_by_frame(source_id) {
                manager.box_select_board_children(group_id, rect, additive);
            } else if let Some(group_id) = manager.stickers.get(&source_id).and_then(|s| s.group_id) {
                manager.box_select_board_children(group_id, rect, additive);
            } else {
                manager.box_select_top_level(rect, additive);
            }
            manager.sanitize_selection_hierarchy();
            let _ = view.update_selection_highlights(manager);
        }
        sticker_view::ViewEvent::BoxSelectCompleted { rect, source_id, additive } => {
            // Determine the level of the source sticker and select same-level content.
            if let Some(group_id) = manager.group_id_by_frame(source_id) {
                // Source is a group frame: select only direct children of that group.
                manager.box_select_board_children(group_id, rect, additive);
            } else if let Some(group_id) = manager.stickers.get(&source_id).and_then(|s| s.group_id) {
                // Source is inside a group: select siblings (direct children of same group).
                manager.box_select_board_children(group_id, rect, additive);
            } else {
                // Source is a top-level sticker: select only other top-level stickers.
                manager.box_select_top_level(rect, additive);
            }
            manager.sanitize_selection_hierarchy();
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::ContextMenuAction { id, action } => {
            match action {
                sticker_view::ContextAction::PickMoveFolder => {
                    *switch_after_pick_move = PickFolderMode::MoveOnly;
                    // Open the folder tree in pick mode; the actual move happens
                    // when FolderPicked is drained from folder_tree later.
                    folder_tree.show_for_pick(manager);
                }
                sticker_view::ContextAction::PickMoveFolderAndSwitch => {
                    *switch_after_pick_move = PickFolderMode::MoveAndSwitch;
                    folder_tree.show_for_pick(manager);
                }
                sticker_view::ContextAction::PickCopyFolder => {
                    *switch_after_pick_move = PickFolderMode::CopyOnly;
                    folder_tree.show_for_pick(manager);
                }
                sticker_view::ContextAction::OpenInWanderer => {
                    // Collect metadata for selected stickers and send to Wanderer
                    let target_ids: Vec<_> = if manager.selection.contains(&id) {
                        manager.selection.iter().copied().collect()
                    } else {
                        vec![id]
                    };
                    let mut items = Vec::new();
                    for sid in &target_ids {
                        if let Some(sticker) = manager.stickers.get(sid) {
                            if let Some(meta) = &sticker.wanderer_meta {
                                items.push(meta.clone());
                            } else if let sticker_core::StickerSource::File(p) = &sticker.source {
                                items.push(wanderer_api::meta_from_sticker_path(p));
                            }
                        }
                    }
                    if !items.is_empty() {
                        wanderer.open_in_wanderer(items);
                    }
                }
                sticker_view::ContextAction::OpenLayoutFolderInWanderer => {
                    let folder_path = manager.active_layout_root.clone()
                        .unwrap_or_else(|| PathBuf::from("./data/layouts"));
                    let mut items = Vec::new();
                    for sticker in manager.stickers.values() {
                        if let Some(meta) = &sticker.wanderer_meta {
                            items.push(meta.clone());
                        } else if let sticker_core::StickerSource::File(p) = &sticker.source {
                            items.push(wanderer_api::meta_from_sticker_path(p));
                        }
                    }
                    wanderer.open_layout_folder_in_wanderer(folder_path, items);
                }
                _ => {
                    handle_context_menu_action(id, action, manager, view, group_view, default_layout);
                }
            }
        }
        sticker_view::ViewEvent::ExternalDrop { id, paths } => {
            eprintln!(
                "[drag-event] ExternalDrop target={:?} paths_count={}",
                id,
                paths.len()
            );

            let (file_paths, extra_payloads) = split_external_drop_paths(paths);
            let mut payloads = Vec::new();
            if !file_paths.is_empty() {
                payloads.push(ClipboardPayload::Paths(file_paths));
            }
            payloads.extend(extra_payloads);

            if payloads.is_empty() {
                eprintln!("[drag-event] ExternalDrop target={:?} has no usable payload", id);
                return scroll_undo_active;
            }

            let mut imported_ids: Vec<sticker_core::StickerId> = Vec::new();
            for payload in payloads {
                eprintln!(
                    "[drag-event] importing payload={} target={:?}",
                    summarize_drop_payload(&payload),
                    id
                );
                match import_payload_for_drop_target(manager, id, payload) {
                    Ok(outcome) => {
                        post_process_import_outcome(manager, &outcome);
                        imported_ids.extend(outcome.sticker_ids);
                    }
                    Err(err) => {
                        eprintln!("[drag-event] ExternalDrop import failed target={:?}: {}", id, err);
                    }
                }
            }

            if !imported_ids.is_empty() {
                manager.selection.clear();
                for sid in imported_ids {
                    manager.selection.insert(sid);
                }
                let _ = view.sync_with_manager(manager);
                view.force_present_all();
            }
        }
        sticker_view::ViewEvent::ExternalDropPayload { id, payload, source } => {
            eprintln!(
                "[drag-event] ExternalDropPayload source={} target={:?} payload={}",
                source,
                id,
                summarize_drop_payload(&payload)
            );
            match import_payload_for_drop_target(manager, id, payload) {
                Ok(outcome) => {
                    post_process_import_outcome(manager, &outcome);
                    manager.selection.clear();
                    for sid in &outcome.sticker_ids {
                        manager.selection.insert(*sid);
                    }
                    let _ = view.sync_with_manager(manager);
                    view.force_present_all();
                }
                Err(err) => {
                    eprintln!(
                        "[drag-event] ExternalDropPayload import failed source={} target={:?}: {}",
                        source,
                        id,
                        err
                    );
                }
            }
        }
        sticker_view::ViewEvent::DragToBoard { sticker_id, group_id } => {
            // Move the dragged sticker and all other selected stickers into the group.
            let mut ids: Vec<_> = if manager.selection.contains(&sticker_id) {
                manager.selection.iter().copied()
                    .filter(|id| manager.group_id_by_frame(*id).is_none())
                    .collect()
            } else {
                vec![sticker_id]
            };
            if !ids.contains(&sticker_id) {
                ids.push(sticker_id);
            }
            for id in ids {
                manager.add_sticker_to_board_via_drag(id, group_id);
            }
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::DragOutOfBoard { sticker_id } => {
            // Move the dragged sticker and all other selected stickers out of the group.
            let mut ids: Vec<_> = if manager.selection.contains(&sticker_id) {
                manager.selection.iter().copied()
                    .filter(|id| {
                        manager.stickers.get(id)
                            .map(|s| s.group_id.is_some())
                            .unwrap_or(false)
                    })
                    .collect()
            } else {
                vec![sticker_id]
            };
            if !ids.contains(&sticker_id) {
                ids.push(sticker_id);
            }
            for id in ids {
                manager.remove_sticker_from_board(id);
            }
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::EdgeResize {
            id,
            edge,
            dx,
            dy,
            preserve_aspect,
        } => {
            // Snapshot for undo on first edge resize tick.
            if manager.group_id_by_frame(id).is_some() {
                let affected = manager.affected_ids_for_frame(id);
                manager.begin_undo_group(&affected);
            } else {
                manager.begin_undo_group(&[id]);
            }
            if manager.group_id_by_frame(id).is_some() {
                if let Some(frame) = manager.stickers.get(&id) {
                    let (ow, oh) = frame.display_size();
                    if ow > 0.0 && oh > 0.0 {
                        // Compute signed size delta based on edge direction.
                        let (dw, dh) = match edge {
                            sticker_core::Edge::Right       => ( dx,  0.0),
                            sticker_core::Edge::Left        => (-dx,  0.0),
                            sticker_core::Edge::Bottom      => ( 0.0, dy),
                            sticker_core::Edge::Top         => ( 0.0,-dy),
                            sticker_core::Edge::BottomRight => ( dx,  dy),
                            sticker_core::Edge::TopLeft     => (-dx, -dy),
                            sticker_core::Edge::TopRight    => ( dx, -dy),
                            sticker_core::Edge::BottomLeft  => (-dx,  dy),
                        };
                        let nw = (ow + dw).max(32.0);
                        let nh = (oh + dh).max(32.0);
                        let sx = nw / ow;
                        let sy = nh / oh;
                        // For single-axis edges only one of dw/dh is non-zero.
                        // Use only the changed axis so the unchanged one (1.0)
                        // does not prevent shrinking.
                        let factor = if preserve_aspect {
                            if dw.abs() > f32::EPSILON && dh.abs() > f32::EPSILON {
                                sx.max(sy)
                            } else if dw.abs() > f32::EPSILON {
                                sx
                            } else {
                                sy
                            }
                        } else if dw.abs() > f32::EPSILON && dh.abs() > f32::EPSILON {
                            sx.min(sy).max(sx.max(sy) * 0.5)
                        } else if dw.abs() > f32::EPSILON {
                            sx
                        } else {
                            sy
                        }
                        .clamp(0.05, 20.0);
                        // Anchor at the opposite edge so the dragged edge moves
                        // and the far side stays fixed.
                        let fx = frame.transform.x;
                        let fy = frame.transform.y;
                        let focus = match edge {
                            sticker_core::Edge::Right       => sticker_core::Vec2 { x: fx,      y: fy + oh * 0.5 },
                            sticker_core::Edge::Left        => sticker_core::Vec2 { x: fx + ow, y: fy + oh * 0.5 },
                            sticker_core::Edge::Bottom      => sticker_core::Vec2 { x: fx + ow * 0.5, y: fy },
                            sticker_core::Edge::Top         => sticker_core::Vec2 { x: fx + ow * 0.5, y: fy + oh },
                            sticker_core::Edge::BottomRight => sticker_core::Vec2 { x: fx,      y: fy },
                            sticker_core::Edge::TopLeft     => sticker_core::Vec2 { x: fx + ow, y: fy + oh },
                            sticker_core::Edge::TopRight    => sticker_core::Vec2 { x: fx,      y: fy + oh },
                            sticker_core::Edge::BottomLeft  => sticker_core::Vec2 { x: fx + ow, y: fy },
                        };
                        let _ = manager.scale_board_frame_and_descendants_at(id, factor, focus);
                        let _ = view.sync_with_manager(manager);
                        return scroll_undo_active;
                    }
                }
            }

            if !manager.selection.contains(&id) {
                manager.selection.clear();
                manager.selection.insert(id);
                manager.sanitize_selection_hierarchy();
                let _ = view.update_selection_highlights(manager);
            }
            manager.edge_resize_sticker(id, edge, dx, dy, preserve_aspect);
            manager.refresh_frames_for_stickers(&[id]);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::EdgeCrop { id, edge, dx, dy } => {
            // Snapshot for undo on first crop tick.
            manager.begin_undo_group(&[id]);
            if manager.group_id_by_frame(id).is_some() {
                // Shift+edge on group frame: resize frame only, keep children fixed.
                manager.edge_resize_board_frame_only(id, edge, dx, dy);
                let _ = view.sync_with_manager(manager);
                return scroll_undo_active;
            }

            if !manager.selection.contains(&id) {
                manager.selection.clear();
                manager.selection.insert(id);
                manager.sanitize_selection_hierarchy();
                let _ = view.update_selection_highlights(manager);
            }
            manager.edge_crop_sticker(id, edge, dx, dy);
            manager.refresh_frames_for_stickers(&[id]);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::DoubleClickThumbnail { id, rect } => {
            // Toggle thumbnail mode: first double-click crops to a small region
            // around the cursor; second double-click restores the original zoom/crop.
            manager.begin_undo_group(&[id]);
            manager.toggle_thumbnail_mode(id, rect);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::DoubleClickText { id, screen_rect, current_text } => {
            // Hide the sticker window while editing so the edit box is not occluded.
            view.set_sticker_visible_hwnd(id, false);
            // Start an editable text session on double-click.
            let fs = manager.stickers.get(&id).map(|s| s.font_scale).unwrap_or(1.0);
            let tag = crate::components::editable_text::start(
                screen_rect.x as i32,
                screen_rect.y as i32,
                screen_rect.w.max(200.0) as i32,
                screen_rect.h.max(60.0) as i32,
                &current_text,
                None,
                Some(id),
                fs,
            );
            // Store the (tag, sticker_id) mapping for when editing is done.
            TEXT_EDIT_STICKER.lock().unwrap().replace((tag, id));
        }
        sticker_view::ViewEvent::StickerZoomInWindow { id, factor, focus } => {
            // Promote only on the first zoom tick to avoid continuous z-order recompute flicker.
            let had_undo = manager.has_pending_undo();
            // Snapshot for undo on first zoom-in-window tick.
            if manager.group_id_by_frame(id).is_some() {
                let affected = manager.affected_ids_for_frame(id);
                manager.begin_undo_group(&affected);
            } else if manager.selection.contains(&id) {
                let ids: Vec<_> = manager.selection.iter().copied().collect();
                manager.begin_undo_group(&ids);
            } else {
                manager.begin_undo_group(&[id]);
            }
            if !had_undo {
                manager.bring_interactive_to_front(id);
            }
            scroll_undo_active = true;
            // Shift+scroll on group frame empty area: scale children only, keep frame fixed.
            if manager.scale_board_children_at(id, factor, focus) {
                let _ = view.sync_with_manager(manager);
                return scroll_undo_active;
            }
            if !manager.selection.contains(&id) {
                manager.selection.clear();
                manager.selection.insert(id);
                manager.sanitize_selection_hierarchy();
                let _ = view.update_selection_highlights(manager);
            }
            // Apply zoom-in-window to all selected stickers.
            for sid in manager.selection.clone() {
                manager.zoom_sticker_in_window(sid, factor, focus);
            }
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::StickerPanInWindow { id, dx, dy } => {
            let had_undo = manager.has_pending_undo();
            // Snapshot for undo on first pan tick.
            if manager.group_id_by_frame(id).is_some() {
                let affected = manager.affected_ids_for_frame(id);
                manager.begin_undo_group(&affected);
            } else {
                manager.begin_undo_group(&[id]);
            }
            if !had_undo {
                manager.bring_interactive_to_front(id);
            }
            // Shift+drag on group frame empty area: move children only, keep frame fixed.
            if manager.move_board_children_only(id, Vec2 { x: dx, y: dy }) {
                let _ = view.sync_with_manager(manager);
                return scroll_undo_active;
            }
            if !manager.selection.contains(&id) {
                manager.selection.clear();
                manager.selection.insert(id);
                manager.sanitize_selection_hierarchy();
                let _ = view.update_selection_highlights(manager);
            }
            manager.pan_sticker_in_window(id, dx, dy);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::GroupHeaderSelect { group_id } => {
            if let Some(frame_id) = manager.groups.get(&group_id).and_then(|b| b.frame_sticker_id) {
                manager.selection.clear();
                manager.selection.insert(frame_id);
                manager.sanitize_selection_hierarchy();
                manager.bring_interactive_to_front(frame_id);
                let _ = view.update_selection_highlights(manager);
                let _ = view.sync_with_manager(manager);
            }
        }
        sticker_view::ViewEvent::GroupHeaderTogglePin { group_id } => {
            manager.toggle_board_header_pin(group_id);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::GroupHeaderToggleSizeMode { group_id } => {
            manager.toggle_board_size_mode(group_id);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::GroupHeaderToggleAlwaysOnTop {
            group_id,
            always_on_top,
        } => {
            manager.set_board_and_descendants_always_on_top(group_id, always_on_top);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::GroupHeaderToggleMinimize { group_id } => {
            manager.toggle_board_minimize(group_id);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::GroupHeaderToggleMaximize { group_id } => {
            let screen_rect = if let Some(frame_id) = manager.groups.get(&group_id).and_then(|b| b.frame_sticker_id) {
                if let Some(frame) = manager.stickers.get(&frame_id) {
                    sticker_view::monitor_rect_at(frame.transform.x as i32, frame.transform.y as i32)
                } else {
                    (0, 0, 1920, 1080)
                }
            } else {
                (0, 0, 1920, 1080)
            };
            manager.toggle_board_maximize(group_id, screen_rect);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::GroupHeaderRename { group_id, name } => {
            manager.rename_board(group_id, name);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::GroupHeaderDragMove { group_id, dx, dy } => {
            if let Some(frame_id) = manager.groups.get(&group_id).and_then(|b| b.frame_sticker_id) {
                let affected = manager.affected_ids_for_frame(frame_id);
                manager.begin_undo_group(&affected);
                if !manager.selection.contains(&frame_id) {
                    manager.selection.clear();
                    manager.selection.insert(frame_id);
                    manager.sanitize_selection_hierarchy();
                    let _ = view.update_selection_highlights(manager);
                }
                // Move all selected items (including groups with descendants).
                manager.move_selected(Vec2 { x: dx, y: dy });
                // Refresh the dragged group (skip ancestors for nested drag).
                manager.refresh_board_frame(group_id);
                let _ = view.sync_with_manager(manager);
            }
        }
        sticker_view::ViewEvent::GroupHeaderUngroup { group_id } => {
            manager.ungroup(group_id);
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::GroupHeaderClose { group_id } => {
            // if confirm_close_board() {
                manager.close_board(group_id);
                let _ = view.sync_with_manager(manager);
            // }
        }
        sticker_view::ViewEvent::DragEnded { id: _ } => {
            manager.commit_undo_group();
        }
        sticker_view::ViewEvent::PreviewOverlayShow { id, focus } => {
            sticker_view::show_preview_overlay(id, focus);
        }
        sticker_view::ViewEvent::PreviewOverlayDismiss { id: _ } => {
            sticker_view::dismiss_preview_overlay();
        }
        sticker_view::ViewEvent::DetailInspectToggle { id, focus } => {
            manager.begin_undo_group(&[id]);
            let wf = sticker_view::cfg_detail_window_factor();
            let vf = sticker_view::cfg_detail_view_factor();
            manager.toggle_detail_inspect(id, wf, vf, Some(focus));
            manager.commit_undo_group();
            let active = manager.is_detail_inspect(id);
            sticker_view::set_detail_inspect_active(id, active);
            if active {
                manager.bring_interactive_to_front(id);
            }
            let _ = view.sync_with_manager(manager);
        }
        sticker_view::ViewEvent::GroupEnlargeToggle { id } => {
            manager.begin_undo_group(&[id]);
            manager.toggle_group_enlarge(id);
            manager.commit_undo_group();
            if manager.is_group_enlarged(id) {
                manager.bring_interactive_to_front(id);
            }
            let _ = view.sync_with_manager(manager);
        }
    }
    scroll_undo_active
}

/// MB_SYSTEMMODAL (0x1000) + MB_SETFOREGROUND (0x10000) ensure the
/// dialog appears above all HWND_TOPMOST sticker windows.
const MB_TOPMOST_FLAGS: MESSAGEBOX_STYLE = MESSAGEBOX_STYLE(0x00001000 | 0x00010000);

fn confirm_destroy_all_stickers() -> bool {
    unsafe {
        let body = t!("confirm.destroy_all.body");
        let title = t!("confirm.destroy_all.title");
        let body_w = body.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let title_w = title.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let result = MessageBoxW(
            Some(HWND::default()),
            windows::core::PCWSTR(body_w.as_ptr()),
            windows::core::PCWSTR(title_w.as_ptr()),
            MB_YESNO | MB_ICONWARNING | MB_TOPMOST_FLAGS,
        );
        result == IDYES
    }
}

fn apply_default_import_scale(manager: &mut StickerManager, ids: &[sticker_core::StickerId]) {
    let max_w = unsafe { GetSystemMetrics(SM_CXSCREEN) as f32 } * 0.8;
    let max_h = unsafe { GetSystemMetrics(SM_CYSCREEN) as f32 } * 0.8;
    if max_w <= 0.0 || max_h <= 0.0 {
        return;
    }

    for id in ids {
        let Some(sticker) = manager.stickers.get_mut(id) else {
            continue;
        };
        let (dw, dh) = sticker.display_size();
        if dw <= 0.0 || dh <= 0.0 {
            continue;
        }
        let fit = (max_w / dw).min(max_h / dh).min(1.0);
        if fit < 1.0 {
            sticker.transform.scale = (sticker.transform.scale * fit).clamp(0.05, 20.0);
        }
        manager.mark_dirty(*id);
    }
}

/// Build and push the unified shortcut label map to the context menu system.
/// This reads the current hotkey config and sends the first binding of each
/// action so that menu items display dynamic shortcut hints.
fn sync_menu_shortcuts(config: &config::AppConfig) {
    let mut map = std::collections::HashMap::new();
    for (action, binding) in &config.hotkeys {
        if let Some(first) = first_hotkey_binding(&binding.key) {
            map.insert(action.clone(), first);
        }
    }
    components::context_menu::set_menu_shortcuts(map);
}

fn sync_global_hotkeys(global_hotkeys: &mut GlobalHotkeyManager, manager: &StickerManager) {
    for binding in manager
        .hotkeys
        .bindings
        .iter()
        .filter(|b| matches!(b.scope, HotkeyScope::Global))
    {
        let _ = global_hotkeys.register(binding);
    }
}

fn autosave_layout(manager: &StickerManager, _default_layout: &std::path::Path) {
    if let Some(root) = &manager.active_layout_root {
        let _ = manager.save_layout(&root.join(".default.layoutdata"));
    }
}

fn quick_pick_theme_color(initial_color: u32) -> u32 {
    let r = ((initial_color >> 16) & 0xFF) as i32;
    let g = ((initial_color >> 8) & 0xFF) as i32;
    let b = (initial_color & 0xFF) as i32;

    // Deterministic "picker" step: rotate channels and slightly boost contrast.
    let nr = ((g + 22).clamp(0, 255)) as u32;
    let ng = ((b + 28).clamp(0, 255)) as u32;
    let nb = ((r + 18).clamp(0, 255)) as u32;
    (nr << 16) | (ng << 8) | nb
}

fn handle_context_menu_action(
    id: sticker_core::StickerId,
    action: sticker_view::ContextAction,
    manager: &mut StickerManager,
    view: &mut StickerViewManager,
    group_view: &mut GroupViewManager,
    default_layout: &std::path::Path,
) {
    use sticker::sticker_view::ContextAction;

    if !matches!(
        action,
        ContextAction::ShowAllHidden | ContextAction::ShowHiddenInBoard | ContextAction::NewTextSticker
    )
        && !manager.selection.contains(&id)
    {
        manager.selection.clear();
        manager.selection.insert(id);
        manager.sanitize_selection_hierarchy();
        let _ = view.update_selection_highlights(manager);
    }

    manager.sanitize_selection_hierarchy();

    let target_ids: Vec<_> = if manager.selection.contains(&id) {
        manager.selection.iter().copied().collect()
    } else {
        vec![id]
    };

    match action {
        ContextAction::NewTextSticker => {
            let mut pt = windows::Win32::Foundation::POINT::default();
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
            }
            let initial_text = String::new();
            let (tw, th) = sticker_core::estimate_text_dimensions(" ");
            let sid = manager.add_sticker(
                sticker_core::StickerSource::Text(initial_text.clone()),
                sticker_core::StickerKind::Text,
                tw,
                th,
                true,
            );
            if let Some(s) = manager.stickers.get_mut(&sid) {
                s.transform.x = pt.x as f32 - tw * 0.5;
                s.transform.y = pt.y as f32 - th * 0.5;
            }
            manager.selection.clear();
            manager.selection.insert(sid);
            manager.sanitize_selection_hierarchy();
            let _ = view.sync_with_manager(manager);

            // Immediately enter edit mode for newly created text sticker.
            if let Some(sticker) = manager.stickers.get(&sid) {
                let (dw, dh) = sticker.display_size();
                let screen_rect = sticker_core::Rect {
                    x: sticker.transform.x,
                    y: sticker.transform.y,
                    w: dw.max(200.0),
                    h: dh.max(60.0),
                };
                view.set_sticker_visible_hwnd(sid, false);
                let tag = crate::components::editable_text::start(
                    screen_rect.x as i32,
                    screen_rect.y as i32,
                    screen_rect.w as i32,
                    screen_rect.h as i32,
                    &initial_text,
                    None,
                    Some(sid),
                    sticker.font_scale,
                );
                TEXT_EDIT_STICKER.lock().unwrap().replace((tag, sid));
            }
        }
        ContextAction::Hide => {
            manager.hide_selected();
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::Solo => {
            manager.solo_selected();
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::Delete => {
            let trash = manager
                .active_layout_root
                .clone()
                .unwrap_or_else(|| PathBuf::from("./data/trash"));
            let _ = manager.delete_selected_to_trash(&trash.join(".trash"));
            let _ = view.sync_with_manager(manager);
            view.focus_any_visible(manager);
            autosave_layout(manager, default_layout);
        }
        ContextAction::Mirror => {
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    s.mirrored = !s.mirrored;
                }
                manager.mark_dirty(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::MirrorVertical => {
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    s.mirrored_vertical = !s.mirrored_vertical;
                }
                manager.mark_dirty(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::Rotate90 => {
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    s.rotate(90);
                }
                manager.mark_dirty(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::RotateCCW90 => {
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    s.rotate(-90);
                }
                manager.mark_dirty(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::Rotate180 => {
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    s.rotate(180);
                }
                manager.mark_dirty(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::ResetTransform => {
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    s.transform.scale = 1.0;
                    s.transform.rotation_deg = 0;
                    s.view_rotation_deg = 0;
                    s.mirrored = false;
                    s.mirrored_vertical = false;
                    s.crop = None;
                }
                manager.mark_dirty(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::ResetRotateFlip => {
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    s.transform.rotation_deg = 0;
                    s.view_rotation_deg = 0;
                    s.mirrored = false;
                    s.mirrored_vertical = false;
                }
                manager.mark_dirty(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::ResetInnerTransform => {
            // Reset to inner "Contain" using the CURRENT viewport size as the
            // fit reference, then let the viewport wrap the resulting image.
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    let (old_w, old_h) = s.display_size();
                    let center_x = s.transform.x + old_w * 0.5;
                    let center_y = s.transform.y + old_h * 0.5;

                    let source_w = s.width.max(1.0);
                    let source_h = s.height.max(1.0);
                    let contain_scale = (old_w / source_w)
                        .min(old_h / source_h)
                        .clamp(0.002, 20.0);

                    s.crop = None;
                    s.view_rotation_deg = 0;
                    s.transform.scale = contain_scale;

                    // Keep center stable while viewport snaps to wrapped size.
                    let (new_w, new_h) = s.display_size();
                    s.transform.x = center_x - new_w * 0.5;
                    s.transform.y = center_y - new_h * 0.5;
                }
                manager.mark_dirty(*sid);
            }
            manager.refresh_frames_for_stickers(&target_ids);
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::ShowAllHidden => {
            manager.show_all_hidden();
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::ShowHiddenInBoard => {
            group_view.show_hidden_stickers(manager);
        }
        ContextAction::MoveToFolder(folder) => {
            let _ = manager.move_selected_files_to_folder(&folder);
        }
        ContextAction::Filter(filter) => {
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    let same_kind = |other: &sticker_core::StickerFilter| match (filter, other) {
                        (sticker_core::StickerFilter::Grayscale(_), sticker_core::StickerFilter::Grayscale(_)) => true,
                        (sticker_core::StickerFilter::Invert(_), sticker_core::StickerFilter::Invert(_)) => true,
                        (sticker_core::StickerFilter::Brightness(_), sticker_core::StickerFilter::Brightness(_)) => true,
                        (sticker_core::StickerFilter::Saturation(_), sticker_core::StickerFilter::Saturation(_)) => true,
                        (sticker_core::StickerFilter::Hue(_), sticker_core::StickerFilter::Hue(_)) => true,
                        _ => false,
                    };
                    s.filters.retain(|existing| !same_kind(existing));

                    let keep = match filter {
                        sticker_core::StickerFilter::Grayscale(value)
                        | sticker_core::StickerFilter::Invert(value)
                        | sticker_core::StickerFilter::Brightness(value)
                        | sticker_core::StickerFilter::Saturation(value)
                        | sticker_core::StickerFilter::Hue(value) => value != 0,
                    };
                    if keep {
                        s.filters.push(filter);
                    }
                }
                manager.mark_dirty(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::ToggleShadow => {
            for sid in &target_ids {
                view.toggle_shadow(*sid);
            }
        }
        ContextAction::IgnoreTransparentClick(toggle) => {
            for sid in &target_ids {
                manager.set_ignore_transparent_click(*sid, toggle);
            }
        }
        ContextAction::CopyAsFile => {
            if let Some(s) = manager.stickers.get(&id) {
                let _ = crate::windows_platform::copy_sticker_as_file(s);
            }
        }
        ContextAction::CopyPathsToClipboard => {
            let paths = manager.collect_selected_paths();
            if !paths.is_empty() {
                let _ = crate::windows_platform::copy_paths_to_clipboard(&paths);
            }
        }
        ContextAction::ExportTo => {
            if let Some(folder) = crate::windows_platform::pick_folder_dialog() {
                let _ = manager.export_selected_to(&folder);
            }
        }
        ContextAction::GroupSelected => {
            if let Some(group_id) = manager.group_selected("Group") {
                group_view.open_board(group_id, manager);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::UngroupSelected => {
            if let Some(group_id) = manager.group_id_by_frame(id) {
                manager.ungroup(group_id);
            } else {
                manager.ungroup_selected();
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::RemoveFromGroup => {
            let ids = if manager.selection.contains(&id) {
                manager.selection.iter().copied().collect::<Vec<_>>()
            } else {
                vec![id]
            };
            for sid in ids {
                manager.remove_sticker_from_board(sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::CycleGroupTheme(step) => {
            let group_id = manager
                .group_id_by_frame(id)
                .or_else(|| manager.stickers.get(&id).and_then(|s| s.group_id));
            if let Some(bid) = group_id {
                manager.cycle_board_theme(bid, step);
                let _ = view.sync_with_manager(manager);
            }
        }
        ContextAction::SetGroupTheme(color) => {
            let group_id = manager
                .group_id_by_frame(id)
                .or_else(|| manager.stickers.get(&id).and_then(|s| s.group_id));
            if let Some(bid) = group_id {
                manager.set_board_theme_color(bid, color);
                let _ = view.sync_with_manager(manager);
            }
        }
        ContextAction::PickGroupThemeColor => {
            let group_id = manager
                .group_id_by_frame(id)
                .or_else(|| manager.stickers.get(&id).and_then(|s| s.group_id));
            if let Some(bid) = group_id {
                let initial = manager
                    .groups
                    .get(&bid)
                    .map(|b| b.theme_color)
                    .unwrap_or(0x3C8CE6);
                manager.set_board_theme_color(bid, quick_pick_theme_color(initial));
                let _ = view.sync_with_manager(manager);
            }
        }
        ContextAction::BringToFront => {
            for sid in &target_ids {
                manager.bring_to_front(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::SendToBack => {
            for sid in &target_ids {
                manager.send_to_back(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::ToggleAlwaysOnTop(always_on_top) => {
            for sid in &target_ids {
                if let Some(group_id) = manager.group_id_by_frame(*sid) {
                    manager.set_board_and_descendants_always_on_top(group_id, always_on_top);
                } else {
                    manager.set_always_on_top(*sid, always_on_top);
                }
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::Lock => {
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    s.locked = true;
                }
                manager.mark_dirty(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::Unlock => {
            for sid in &target_ids {
                if let Some(s) = manager.stickers.get_mut(sid) {
                    s.locked = false;
                }
                manager.mark_dirty(*sid);
            }
            let _ = view.sync_with_manager(manager);
        }
        ContextAction::SelectAll => {
            manager.select_all_contextual();
            let _ = view.update_selection_highlights(manager);
        }
        ContextAction::ArrangeLayout(mode) => {
            let prev_mode = manager.layout_mode;
            // If a specific mode is selected from the menu, use it only for this arrange run.
            if let Some(selected_mode) = mode {
                manager.layout_mode = selected_mode;
            }
            let mut pt = windows::Win32::Foundation::POINT::default();
            unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt); }
            let (mx, my, mw, mh) = sticker_view::monitor_rect_at(pt.x, pt.y);
            let margin = 0.35_f32;
            let screen_rect = (
                mx as f32 + mw as f32 * margin,
                my as f32 + mh as f32 * margin,
                mw as f32 * (1.0 - margin * 2.0),
                mh as f32 * (1.0 - margin * 2.0),
            );
            manager.arrange_selected_dp(screen_rect);
            manager.layout_mode = prev_mode;
            let _ = view.sync_with_manager(manager);
            windows_platform::mark_sticker_focused();
        }
        ContextAction::PickMoveFolder => {
            // Handled at the event dispatch level; should not reach here.
        }
        ContextAction::PickMoveFolderAndSwitch => {
            // Handled at the event dispatch level; should not reach here.
        }
        ContextAction::PickCopyFolder => {
            // Handled at the event dispatch level; should not reach here.
        }
        ContextAction::OpenInWanderer | ContextAction::OpenLayoutFolderInWanderer => {
            // Handled at the event dispatch level; should not reach here.
        }
    }
}
