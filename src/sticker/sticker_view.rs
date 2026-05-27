// File: src/sticker_view.rs

#![allow(unsafe_op_in_unsafe_fn)]

use std::collections::HashMap;
use std::io;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use image::RgbaImage;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, BeginPaint,
    CombineRgn, CreateCompatibleDC, CreateDIBSection, CreateRectRgn, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, EndPaint, HGDIOBJ, HRGN, InvalidateRect, PAINTSTRUCT, RGN_AND,
    RGN_OR, SelectObject, SetWindowRgn,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageExtraInfo, GetWindowLongW, GetWindowRect, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, IDC_CROSS, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, LoadCursorW, SetCursor, HTCLIENT, HTTRANSPARENT, KillTimer, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SetTimer, SetWindowLongW, SetWindowPos, ShowWindow, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOZORDER, SWP_NOSIZE, SWP_NOACTIVATE, SWP_NOREDRAW, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CHAR, WM_COMMAND, WM_CONTEXTMENU, WM_DROPFILES, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SYSCHAR, WM_TIMER, WM_ERASEBKGND, WM_DESTROY, WNDCLASSW, WS_EX_ACCEPTFILES, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_EX_NOACTIVATE, WM_MOUSEACTIVATE, MA_NOACTIVATE, BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos};
use windows::core::PCWSTR;

use crate::sticker::sticker_core::{ClipboardPayload, Edge, Rect, Sticker, StickerFilter, StickerId, StickerManager, StickerSource, Vec2};
use crate::components::context_menu;

mod drag_drop;
mod hit_test;
mod preview_overlay;
mod render;
mod render_present;
mod video_controls;
mod z_order;
mod actions;
use actions::{
    action_combo_matches as action_combo_matches_impl,
    action_combo_matches_btn as action_combo_matches_btn_impl,
    action_combo_matches_btn_click as action_combo_matches_btn_click_impl,
    default_pointer_bindings,
    menu_command_to_action,
    ACTION_BOX_SELECT,
    ACTION_CLOSE_STICKER,
    ACTION_DETAIL_INSPECT,
    ACTION_DRAG_ROTATE_IN_WINDOW,
    ACTION_DRAG_ZOOM,
    ACTION_DRAG_ZOOM_IN_WINDOW,
    ACTION_EDGE_CROP,
    ACTION_EDGE_RESIZE_ASPECT,
    ACTION_EDGE_RESIZE_DEFORM,
    ACTION_GROUP_ENLARGE,
    ACTION_MIRROR_CLICK,
    ACTION_MIRROR_VERTICAL_CLICK,
    ACTION_PAN_IN_WINDOW,
    ACTION_PREVIEW_OVERLAY,
    ACTION_RESET_INNER_TRANSFORM_CLICK,
    ACTION_RESET_ROTATE_FLIP_CLICK,
    ACTION_RESET_TRANSFORM_CLICK,
    ACTION_ROTATE_90_CLICK,
    ACTION_ROTATE_CCW_90_CLICK,
    ACTION_ROTATE_SCALE,
    ACTION_SCROLL_OPACITY,
    ACTION_SCROLL_ZOOM,
    ACTION_SCROLL_ZOOM_IN_WINDOW,
    ACTION_SELECT_STICKER,
    ACTION_THUMBNAIL_TOGGLE,
    ACTION_ZOOM_IN_WINDOW,
};
use drag_drop::{
    clear_board_dim,
    clear_board_preview_emphasis,
    dismiss_box_select_overlay,
    dismiss_drag_ghost,
    drag_ghost_wndproc,
    handle_drop_files,
    register_ole_drop_target,
    show_box_select_overlay,
    unregister_ole_drop_target,
    update_drag_hold_preview,
};
use hit_test::{detect_edge, group_has_child_hit, hit_transparent_pixel, is_transparent_at_screen};
use preview_overlay::preview_overlay_wndproc;
use render::{
    build_render_content,
    ensure_prepared,
};
use render_present::{dcomp_present, dcomp_present_commit};
pub(crate) use render_present::present_layered;
use video_controls::calc_video_control_layout;
use z_order::apply_hierarchical_z_order;
pub(crate) use z_order::{debug_z_map, draw_debug_z_badge, DEBUG_Z_VIEW};
pub use z_order::{toggle_debug_z_view, is_debug_z_view};
pub use preview_overlay::{dismiss_preview_overlay, show_preview_overlay, is_preview_overlay_visible};
mod touch;
use touch::TouchState;

// XButton (side mouse button) message constants
const WM_XBUTTONDOWN: u32 = 0x020B;
const WM_XBUTTONUP:   u32 = 0x020C;
const WM_CAPTURECHANGED: u32 = 0x0215;

// ─── Constants ───────────────────────────────────────────────────────

const CLASS_NAME: &str = "WonderPinStickerWindow";
const DRAG_GHOST_CLASS_NAME: &str = "WonderPinDragGhostWindow";
pub(crate) const HIT_ALPHA_THRESHOLD: u8 = 10;

/// WS_EX_NOREDIRECTIONBITMAP – the window has no GDI surface;
/// all visual content comes from DirectComposition.
const WS_EX_NOREDIRECTIONBITMAP_RAW: u32 = 0x00200000;
const REFINE_TIMER_ID: usize = 4201;
const REFINE_TICK_MS: u32 = 60;
const ZOOM_SETTLE_MS: u64 = 150;

const DRAG_HOLD_TO_GROUP_MS: u64 = 600;
const DRAG_PREVIEW_TIMER_ID: usize = 4202;
const DRAG_PREVIEW_TICK_MS: u32 = 33;

/// Timer for detecting right-click long press (preview overlay / detail inspect).
const RCLICK_LONGPRESS_TIMER_ID: usize = 4203;
const ANIM_FRAME_TIMER_ID: usize = 4204;
const VIDEO_FRAME_TIMER_ID: usize = 4205;
const VIDEO_CONTROL_H: i32 = 30;
const VIDEO_CONTROL_BTN_W: i32 = 30;
const VIDEO_CONTROL_PAD: i32 = 8;
const VIDEO_CONTROL_VOLUME_W: i32 = 64;
const VIDEO_CONTROL_TIME_W: i32 = 54;
const VIDEO_CONTROL_HIDE_DELAY_MS: u64 = 9000;
const VIDEO_SEEK_DRAG_DEBOUNCE_MS: u64 = 100;
/// How often we poll the right-click hold state (ms).
const RCLICK_LONGPRESS_TICK_MS: u32 = 33;
/// Preview overlay fade-in / fade-out animation duration (ms).
const PREVIEW_ANIM_DURATION_MS: u64 = 300;

// Edge detection threshold in pixels
const EDGE_DETECT_PX: i32 = 14;

// ─── Events ──────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum ViewEvent {
    StickerClicked {
        id: StickerId,
        ctrl: bool,
        shift: bool,
    },
    StickerMoved {
        id: StickerId,
        dx: f32,
        dy: f32,
    },
    /// Emitted on mouse release after a body-drag move completed.
    StickerMoveEnded {
        id: StickerId,
    },
    StickerScaled {
        id: StickerId,
        factor: f32,
        focus: Vec2,
    },
    StickerRotated {
        id: StickerId,
        delta_deg: i32,
    },
    StickerRotatedInWindow {
        id: StickerId,
        delta_deg: i32,
    },
    StickerRotationEnded {
        id: StickerId,
    },
    OpacityChanged {
        id: StickerId,
        delta: f32,
    },
    /// Real-time box selection update during Ctrl+drag.
    BoxSelectUpdated {
        rect: Rect,
        source_id: StickerId,
        additive: bool,
    },
    BoxSelectCompleted {
        rect: Rect,
        /// The sticker that was the source of the box select drag.
        /// If it's a group frame, only that group's direct children should be selected.
        source_id: StickerId,
        additive: bool,
    },
    ContextMenuAction {
        id: StickerId,
        action: ContextAction,
    },
    ExternalDrop {
        id: StickerId,
        paths: Vec<std::path::PathBuf>,
    },
    ExternalDropPayload {
        id: StickerId,
        payload: ClipboardPayload,
        source: &'static str,
    },
    DragToBoard {
        sticker_id: StickerId,
        group_id: crate::sticker_core::GroupId,
    },
    DragOutOfBoard {
        sticker_id: StickerId,
    },
    EdgeResize {
        id: StickerId,
        edge: Edge,
        dx: f32,
        dy: f32,
        preserve_aspect: bool,
    },
    EdgeCrop {
        id: StickerId,
        edge: Edge,
        dx: f32,
        dy: f32,
    },
    DoubleClickThumbnail {
        id: StickerId,
        rect: Rect,
    },
    /// Double-click on a text sticker to begin editing.
    DoubleClickText {
        id: StickerId,
        screen_rect: Rect,
        current_text: String,
    },
    /// Change the font scale of a text sticker (Shift+scroll on Label).
    TextFontScaled {
        id: StickerId,
        factor: f32,
    },
    /// Zoom image content within a fixed on-screen window (Shift+scroll / Shift+MButton drag).
    /// Window position and size stay unchanged; only the visible image region changes.
    StickerZoomInWindow {
        id: StickerId,
        factor: f32,
        focus: Vec2,
    },
    /// Pan image content within a fixed window (Shift+body-drag by default).
    /// Adjusts crop.x/crop.y without changing crop.w/h or transform.scale.
    StickerPanInWindow {
        id: StickerId,
        dx: f32,
        dy: f32,
    },
    GroupHeaderTogglePin {
        group_id: crate::sticker_core::GroupId,
    },
    GroupHeaderSelect {
        group_id: crate::sticker_core::GroupId,
    },
    GroupHeaderToggleSizeMode {
        group_id: crate::sticker_core::GroupId,
    },
    GroupHeaderToggleAlwaysOnTop {
        group_id: crate::sticker_core::GroupId,
        always_on_top: bool,
    },
    GroupHeaderToggleMinimize {
        group_id: crate::sticker_core::GroupId,
    },
    GroupHeaderToggleMaximize {
        group_id: crate::sticker_core::GroupId,
    },
    GroupHeaderRename {
        group_id: crate::sticker_core::GroupId,
        name: String,
    },
    GroupHeaderDragMove {
        group_id: crate::sticker_core::GroupId,
        dx: f32,
        dy: f32,
    },
    GroupHeaderUngroup {
        group_id: crate::sticker_core::GroupId,
    },
    GroupHeaderClose {
        group_id: crate::sticker_core::GroupId,
    },
    /// Emitted on right-button or x-button release after an edge resize/crop drag.
    DragEnded {
        id: StickerId,
    },
    /// Right-click long press: show preview overlay at 4x zoom.
    PreviewOverlayShow {
        id: StickerId,
        /// Mouse position in screen coordinates (focus point).
        focus: Vec2,
    },
    /// Dismiss the preview overlay (right-click while preview is showing).
    PreviewOverlayDismiss {
        id: StickerId,
    },
    /// Shift+right-click long press: toggle detail inspect mode.
    DetailInspectToggle {
        id: StickerId,
        /// Mouse position in screen coordinates (focus point).
        focus: Vec2,
    },
    /// Ctrl+right-click long press: toggle group-enlarge mode.
    GroupEnlargeToggle {
        id: StickerId,
    },
}

pub use crate::components::context_menu::ContextAction;
use render::draw_selection_border;
// ─── Per-window metadata ─────────────────────────────────────────────

#[derive(Debug)]
pub(crate) enum RenderContent {
    Image {
        base: RgbaImage,
        mips: Vec<RgbaImage>,
        /// Optional original-resolution image kept only when `base` was downscaled.
        hi_res: Option<RgbaImage>,
    },
    /// Animated image (e.g. GIF) with per-frame durations.
    AnimatedImage {
        frames: Vec<super::media::DecodedFrame>,
        current_frame_idx: usize,
        loop_count: u32,
        loops_done: u32,
    },
    /// Video sticker — frames are decoded on demand via VideoPlayer.
    Video {
        player: super::media::video_player::VideoPlayer,
        /// Cached current frame for rendering.
        cached_frame: Option<RgbaImage>,
        frame_version: u64,
    },
    /// Text/label sticker. Carries the text content for rendering.
    Label { text: String },
    GroupFrame,
}

pub(super) struct WindowMeta {
    pub(super) sticker_id: StickerId,
    pub(super) opacity: u8,
    pub(super) shadow_enabled: bool,
    pub(super) content: RenderContent,
    pub(super) filters: Vec<StickerFilter>,
    pub(super) mirrored: bool,
    pub(super) mirrored_vertical: bool,
    pub(super) rotation_deg: i32,
    pub(super) view_rotation_deg: i32,
    pub(super) prepared_w: i32,
    pub(super) prepared_h: i32,
    pub(super) prepared_fast: bool,
    pub(super) prepared_bgra: Vec<u8>,
    pub(super) prepared_alpha: Vec<u8>,
    pub(super) interactive_until: Instant,
    // Drag state
    pub(super) dragging: bool,
    pub(super) drag_start: POINT,
    pub(super) drag_edge: Option<Edge>,
    pub(super) drag_right_button: bool, // right-click edge = crop
    pub(super) drag_preserve_aspect: bool,
    /// Stretch image to fill window instead of fit-with-letterbox (Ctrl+drag by default)
    pub(super) deform_render: bool,
    // Selection highlight
    pub(super) selected_highlight: bool,
    // Box select
    pub(super) box_selecting: bool,
    pub(super) box_start: POINT,
    pub(super) video_seek_dragging: bool,
    pub(super) video_volume_dragging: bool,
    pub(super) video_seek_drag_last: Instant,
    pub(super) video_controls_visible: bool,
    pub(super) video_controls_until: Instant,
    pub(super) pending_click: bool,
    pub(super) pending_click_ctrl: bool,
    pub(super) pending_click_shift: bool,
    pub(super) middle_rotating: bool,
    /// True when middle drag should zoom-in-window (Shift+MButton) instead of rotate+scale
    pub(super) mid_zoom_fixed_window: bool,
    pub(super) middle_moved: bool,
    pub(super) rotate_last_angle: f32,
    pub(super) rotate_last_radius: f32,
    pub(super) rotate_ref_w: i32,
    pub(super) rotate_ref_h: i32,
    pub(super) drag_moved: bool,
    /// True when LButton body drag should pan image inside window (Shift+drag)
    pub(super) drag_pan_in_window: bool,
    /// Ctrl+Space+LButton: drag to scale using press point as fixed focus.
    pub(super) drag_zooming: bool,
    /// Shift+Space+LButton: zoom image within fixed window while dragging.
    pub(super) drag_zoom_in_window: bool,
    /// Ctrl+Shift+LButton: rotate image inside the current window.
    pub(super) drag_rotate_in_window: bool,
    pub(super) drag_zoom_focus: POINT,
    /// Current crop rect from the sticker model, used by the renderer.
    pub(super) crop: Option<crate::sticker_core::Rect>,
    // Last synced layout state for incremental updates.
    pub(super) group_id: Option<crate::sticker_core::GroupId>,
    pub(super) group_frame_for: Option<crate::sticker_core::GroupId>,
    pub(super) theme_color: Option<u32>,
    pub(super) z_order: i32,
    pub(super) always_on_top: bool,
    pub(super) drag_target_board: Option<crate::sticker_core::GroupId>,
    pub(super) drag_target_since: Option<Instant>,
    pub(super) drag_out_since: Option<Instant>,
    /// Anchor point for near-stationary hover detection during drag-to-group.
    pub(super) drag_hover_anchor: Option<POINT>,
    pub(super) preview_emphasis_until: Instant,
    /// When set, this group frame renders dimmed (drag-out visual feedback).
    pub(super) drag_dim_until: Instant,
    /// When edge dragging on behalf of a parent group frame, this holds the
    /// frame's StickerId so that edge events target the frame instead of self.
    pub(super) proxy_edge_for: Option<StickerId>,
    // ── Right-click long press state ──
    /// When right-button was pressed (None if not pressed or consumed by edge).
    pub(super) rclick_press_time: Option<Instant>,
    /// Whether Shift was held at right-button press time.
    pub(super) rclick_shift: bool,
    /// Whether Ctrl was held at right-button press time.
    pub(super) rclick_ctrl: bool,
    /// Whether the right-click long press already fired (preview/inspect).
    pub(super) rclick_longpress_fired: bool,
    /// Which mouse button is being polled for long-press ("LButton", "RButton",
    /// etc.). `None` when no long-press is armed. Used by the WM_TIMER handler
    /// to look up the right action via `action_combo_matches_btn_long`.
    pub(super) longpress_button: Option<&'static str>,
    /// Phase 4: which mouse button (if any) initiated the currently-active
    /// drag / rotate-scale state via `try_start_button_drag` /
    /// `try_start_button_rotate_scale`. The matching `WM_*BUTTONUP` handler
    /// uses this to release `dragging`, `box_selecting`, `middle_rotating`
    /// when the originating button isn't the one whose UP handler normally
    /// owns that state (e.g. rotate_scale bound to RButton).
    pub(super) phase4_active_button: Option<&'static str>,
    /// Whether the preview overlay is currently visible for this sticker.
    pub(super) preview_overlay_active: bool,
    /// Whether detail inspect mode is currently active for this sticker.
    pub(super) detail_inspect_active: bool,
    pub(super) last_x: i32,
    pub(super) last_y: i32,
    pub(super) last_w: i32,
    pub(super) last_h: i32,
    pub(super) last_visible: bool,
    pub(super) ignore_transparent_click: bool,
    /// For double-click detection on text stickers.
    pub(super) last_lclick_time: Option<Instant>,
    pub(super) last_lclick_id: Option<StickerId>,
    pub(super) last_mclick_time: Option<Instant>,
    pub(super) last_mclick_id: Option<StickerId>,
    pub(super) last_x1click_time: Option<Instant>,
    pub(super) last_x1click_id: Option<StickerId>,
    pub(super) last_x2click_time: Option<Instant>,
    pub(super) last_x2click_id: Option<StickerId>,
    pub(super) font_scale: f32,
    /// Dirty flag — set when prepared_alpha changes, cleared when the
    /// opaque region (SetWindowRgn) is recomputed and applied.
    pub(super) rgn_needs_update: bool,
    /// Cached group clip bounds (screen coords: left, top, right, bottom).
    pub(super) group_clip_rect: Option<(i32, i32, i32, i32)>,
    /// Two-finger touch gesture tracking state.
    pub(super) touch_state: TouchState,
}

static WINDOW_META: OnceLock<Mutex<HashMap<isize, WindowMeta>>> = OnceLock::new();
static EVENT_QUEUE: OnceLock<Mutex<Vec<ViewEvent>>> = OnceLock::new();
/// Count of active OLE drag-over sessions.  While > 0, suppress
/// `WS_EX_TRANSPARENT` toggling so the window remains a valid OLE drop
/// target.
static OLE_DRAG_OVER_COUNT: AtomicU32 = AtomicU32::new(0);
static POINTER_BINDINGS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
static GROUP_THEME_PALETTE: OnceLock<Mutex<Vec<u32>>> = OnceLock::new();
/// Maps GroupId → group frame HWND key, so child stickers can forward edge
/// interactions to their parent group frame.
static GROUP_FRAME_HWNDS: OnceLock<Mutex<HashMap<crate::sticker_core::GroupId, isize>>> =
    OnceLock::new();
static DEFAULT_SHADOW_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_default_shadow(enabled: bool) {
    DEFAULT_SHADOW_ENABLED.store(enabled, Ordering::Relaxed);
}

static CFG_RCLICK_LONGPRESS_MS: AtomicU64 = AtomicU64::new(400);
static CFG_PREVIEW_ZOOM: AtomicU32 = AtomicU32::new(0); // lazy-init below
static CFG_DETAIL_WINDOW_FACTOR: AtomicU32 = AtomicU32::new(0);
static CFG_DETAIL_VIEW_FACTOR: AtomicU32 = AtomicU32::new(0);

fn init_cfg_floats() {
    // Only needed once; first call sets defaults.
    if CFG_PREVIEW_ZOOM.load(Ordering::Relaxed) == 0 {
        CFG_PREVIEW_ZOOM.store(4.0f32.to_bits(), Ordering::Relaxed);
        CFG_DETAIL_WINDOW_FACTOR.store(1.5f32.to_bits(), Ordering::Relaxed);
        CFG_DETAIL_VIEW_FACTOR.store(3.0f32.to_bits(), Ordering::Relaxed);
    }
}

fn cfg_rclick_longpress_ms() -> u64 {
    CFG_RCLICK_LONGPRESS_MS.load(Ordering::Relaxed)
}
fn cfg_preview_zoom() -> f32 {
    init_cfg_floats();
    f32::from_bits(CFG_PREVIEW_ZOOM.load(Ordering::Relaxed))
}
pub fn cfg_detail_window_factor() -> f32 {
    init_cfg_floats();
    f32::from_bits(CFG_DETAIL_WINDOW_FACTOR.load(Ordering::Relaxed))
}
pub fn cfg_detail_view_factor() -> f32 {
    init_cfg_floats();
    f32::from_bits(CFG_DETAIL_VIEW_FACTOR.load(Ordering::Relaxed))
}

/// Update the configurable preview / inspect parameters from settings.
pub fn set_preview_inspect_config(
    rclick_longpress_ms: u32,
    preview_zoom: f32,
    detail_window_factor: f32,
    detail_view_factor: f32,
) {
    CFG_RCLICK_LONGPRESS_MS.store(rclick_longpress_ms as u64, Ordering::Relaxed);
    CFG_PREVIEW_ZOOM.store(preview_zoom.to_bits(), Ordering::Relaxed);
    CFG_DETAIL_WINDOW_FACTOR.store(detail_window_factor.to_bits(), Ordering::Relaxed);
    CFG_DETAIL_VIEW_FACTOR.store(detail_view_factor.to_bits(), Ordering::Relaxed);
}

// ─── Configurable thumbnail capture size ─────────────────────────────

static CFG_THUMBNAIL_SIZE: AtomicU32 = AtomicU32::new(100);

/// Set the double-click thumbnail capture size (in pixels).
pub fn set_thumbnail_capture_size(size: u32) {
    CFG_THUMBNAIL_SIZE.store(size, Ordering::Relaxed);
}

fn thumbnail_capture_size() -> u32 {
    CFG_THUMBNAIL_SIZE.load(Ordering::Relaxed)
}

pub(super) fn window_meta() -> &'static Mutex<HashMap<isize, WindowMeta>> {
    WINDOW_META.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn group_frame_hwnds() -> &'static Mutex<HashMap<crate::sticker_core::GroupId, isize>> {
    GROUP_FRAME_HWNDS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn event_queue() -> &'static Mutex<Vec<ViewEvent>> {
    EVENT_QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

fn pointer_bindings() -> &'static Mutex<HashMap<String, String>> {
    POINTER_BINDINGS.get_or_init(|| Mutex::new(default_pointer_bindings()))
}

fn group_theme_palette() -> &'static Mutex<Vec<u32>> {
    GROUP_THEME_PALETTE.get_or_init(|| {
        Mutex::new(vec![0x3C8CE6, 0x22A06B, 0xE57C23, 0xB34DCC, 0xD94A62, 0x1AA7A1, 0x8E6CE6, 0xC2A03D])
    })
}

pub(crate) fn action_combo_matches(action: &str, ctrl: bool, shift: bool) -> bool {
    let space = is_space_pressed();
    if let Ok(map) = pointer_bindings().lock() {
        return action_combo_matches_impl(&map, action, ctrl, shift, space);
    }
    false
}

pub(crate) fn action_combo_matches_btn(action: &str, button: &str, ctrl: bool, shift: bool) -> bool {
    let space = is_space_pressed();
    if let Ok(map) = pointer_bindings().lock() {
        return action_combo_matches_btn_impl(&map, action, button, ctrl, shift, space);
    }
    false
}

/// Like `action_combo_matches_btn`, but only matches bindings that are
/// explicitly tagged as long-press (suffix `Long`, e.g. `RButtonLong+Shift`).
pub(crate) fn action_combo_matches_btn_long(
    action: &str,
    button: &str,
    ctrl: bool,
    shift: bool,
) -> bool {
    let space = is_space_pressed();
    if let Ok(map) = pointer_bindings().lock() {
        return actions::action_combo_matches_btn_long(&map, action, button, ctrl, shift, space);
    }
    false
}

/// Returns true if any of the long-press-eligible actions
/// (`preview_overlay`, `detail_inspect`, `group_enlarge`) has a binding
/// of the form `<button>Long[+modifiers]` matching the given state.
fn any_longpress_action_matches(button: &str, ctrl: bool, shift: bool) -> bool {
    action_combo_matches_btn_long(ACTION_PREVIEW_OVERLAY, button, ctrl, shift)
        || action_combo_matches_btn_long(ACTION_DETAIL_INSPECT, button, ctrl, shift)
        || action_combo_matches_btn_long(ACTION_GROUP_ENLARGE, button, ctrl, shift)
}

/// Phase 4: try to start one of the explicit "drag" pointer actions
/// (`drag_zoom`, `drag_zoom_in_window`, `drag_rotate_in_window`,
/// `box_select`) bound to `btn_str` with the current modifier state.
///
/// Returns `true` if a drag was started (caller should `SetCapture` and
/// return immediately); `false` if no drag action matches.
///
/// `edge_present` should be `true` when the cursor is over an edge — those
/// actions are then suppressed so the edge-resize / edge-crop path can run
/// instead.
unsafe fn try_start_button_drag(
    hwnd: HWND,
    btn_str: &str,
    ctrl: bool,
    shift: bool,
    cursor: POINT,
    edge_present: bool,
) -> bool {
    if edge_present {
        return false;
    }

    let zoom = action_combo_matches_btn(ACTION_DRAG_ZOOM, btn_str, ctrl, shift);
    let zoom_in_win = action_combo_matches_btn(ACTION_DRAG_ZOOM_IN_WINDOW, btn_str, ctrl, shift);
    let rot_in_win = action_combo_matches_btn(ACTION_DRAG_ROTATE_IN_WINDOW, btn_str, ctrl, shift);
    let box_sel = action_combo_matches_btn(ACTION_BOX_SELECT, btn_str, ctrl, shift);
    let pan_in_win = action_combo_matches_btn(ACTION_PAN_IN_WINDOW, btn_str, ctrl, shift);

    if !(zoom || zoom_in_win || rot_in_win || box_sel || pan_in_win) {
        return false;
    }

    if let Ok(mut map) = window_meta().lock() {
        if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
            if box_sel {
                meta.box_selecting = true;
                meta.box_start = cursor;
                meta.dragging = false;
            } else {
                meta.dragging = true;
                meta.drag_start = cursor;
                meta.drag_edge = None;
                meta.drag_pan_in_window = pan_in_win && !zoom && !zoom_in_win && !rot_in_win;
                meta.drag_zooming = zoom;
                meta.drag_zoom_in_window = zoom_in_win;
                meta.drag_rotate_in_window = rot_in_win;
                meta.drag_zoom_focus = cursor;
                meta.drag_hover_anchor = Some(cursor);
            }
            meta.pending_click = false;
            meta.pending_click_ctrl = ctrl;
            meta.pending_click_shift = shift;
            meta.drag_moved = false;
            // Remember which button started the drag so the matching
            // WM_*BUTTONUP can release the state.
            meta.phase4_active_button = match btn_str {
                "LButton" => Some("LButton"),
                "MButton" => Some("MButton"),
                "RButton" => Some("RButton"),
                "XButton1" => Some("XButton1"),
                "XButton2" => Some("XButton2"),
                _ => None,
            };
        }
    }
    let _ = SetCapture(hwnd);
    true
}

/// Phase 4: if `btn_str`'s WM_*BUTTONUP fires while we own a Phase 4-started
/// drag/rotate-scale, release the state and capture. Returns `true` if the
/// release handled this UP (caller should `return LRESULT(0)`).
unsafe fn try_release_phase4_button(hwnd: HWND, btn_str: &str) -> bool {
    let mut handled = false;
    if let Ok(mut map) = window_meta().lock() {
        if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
            if meta.phase4_active_button == Some(unsafe_static_btn(btn_str)) {
                meta.dragging = false;
                meta.box_selecting = false;
                meta.middle_rotating = false;
                meta.mid_zoom_fixed_window = false;
                meta.middle_moved = false;
                meta.drag_pan_in_window = false;
                meta.drag_zooming = false;
                meta.drag_zoom_in_window = false;
                meta.drag_rotate_in_window = false;
                meta.drag_edge = None;
                meta.pending_click = false;
                meta.drag_moved = false;
                meta.phase4_active_button = None;
                handled = true;
            }
        }
    }
    if handled {
        let _ = ReleaseCapture();
    }
    handled
}

/// Helper: map a runtime &str button name back to one of the static names
/// used by the helpers, so we can compare against `phase4_active_button`
/// (which holds a `&'static str`).
fn unsafe_static_btn(btn: &str) -> &'static str {
    match btn {
        "LButton" => "LButton",
        "MButton" => "MButton",
        "RButton" => "RButton",
        "XButton1" => "XButton1",
        "XButton2" => "XButton2",
        _ => "",
    }
}
/// (`rotate_scale`, `zoom_in_window`) bound to `btn_str` with the current
/// modifier state. Returns `true` on match.
unsafe fn try_start_button_rotate_scale(
    hwnd: HWND,
    btn_str: &str,
    ctrl: bool,
    shift: bool,
    _cursor: POINT,
) -> bool {
    let rotate = action_combo_matches_btn(ACTION_ROTATE_SCALE, btn_str, ctrl, shift);
    let zoom_fixed = action_combo_matches_btn(ACTION_ZOOM_IN_WINDOW, btn_str, ctrl, shift);
    if !(rotate || zoom_fixed) {
        return false;
    }

    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return false;
    }

    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    let cx = (rect.left + rect.right) as f32 * 0.5;
    let cy = (rect.top + rect.bottom) as f32 * 0.5;
    let angle = (cursor.y as f32 - cy).atan2(cursor.x as f32 - cx);
    let radius = ((cursor.x as f32 - cx).powi(2) + (cursor.y as f32 - cy).powi(2))
        .sqrt()
        .max(1.0);

    if let Ok(mut map) = window_meta().lock() {
        if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
            meta.middle_rotating = true;
            meta.mid_zoom_fixed_window = zoom_fixed;
            meta.middle_moved = false;
            meta.rotate_last_angle = angle;
            meta.rotate_last_radius = radius;
            meta.rotate_ref_w = (rect.right - rect.left).max(1);
            meta.rotate_ref_h = (rect.bottom - rect.top).max(1);
            meta.pending_click = false;
            meta.dragging = false;
            meta.drag_edge = None;
            meta.phase4_active_button = match btn_str {
                "LButton" => Some("LButton"),
                "MButton" => Some("MButton"),
                "RButton" => Some("RButton"),
                "XButton1" => Some("XButton1"),
                "XButton2" => Some("XButton2"),
                _ => None,
            };
        }
    }
    let _ = SetCapture(hwnd);
    true
}

pub(crate) fn action_combo_matches_btn_click(
    action: &str,
    button: &str,
    ctrl: bool,
    shift: bool,
    is_double: bool,
) -> bool {
    let space = is_space_pressed();
    if let Ok(map) = pointer_bindings().lock() {
        return action_combo_matches_btn_click_impl(
            &map,
            action,
            button,
            ctrl,
            shift,
            space,
            is_double,
        );
    }
    false
}

/// Check if the Space key is currently pressed.
fn is_space_pressed() -> bool {
    unsafe { GetKeyState(VK_SPACE.0 as i32) < 0 }
}

/// Returns `true` if the current Windows message was synthesized from a
/// touch or pen pointer input.  When we handle WM_POINTER* natively the
/// legacy mouse messages generated by the OS must be suppressed to avoid
/// double-processing (wrong operations, jitter, phantom zoom).
unsafe fn is_touch_or_pen_generated() -> bool {
    let extra = GetMessageExtraInfo().0 as u32;
    // MI_WP_SIGNATURE = 0xFF515700 — see MSDN "Pointer Input Messages and Notifications"
    (extra & 0xFFFFFF00) == 0xFF515700
}

pub fn set_pointer_modifier_bindings(bindings: HashMap<String, String>) {
    if let Ok(mut map) = pointer_bindings().lock() {
        *map = default_pointer_bindings();
        for (k, v) in bindings {
            map.insert(k, v);
        }
    }
}

pub(crate) fn push_event(event: ViewEvent) {
    if let Ok(mut q) = event_queue().lock() {
        q.push(event);
    }
}

fn pointer_click_context_action(action: &str) -> Option<ContextAction> {
    match action {
        ACTION_CLOSE_STICKER => Some(ContextAction::Delete),
        ACTION_MIRROR_CLICK => Some(ContextAction::Mirror),
        ACTION_MIRROR_VERTICAL_CLICK => Some(ContextAction::MirrorVertical),
        ACTION_ROTATE_90_CLICK => Some(ContextAction::Rotate90),
        ACTION_ROTATE_CCW_90_CLICK => Some(ContextAction::RotateCCW90),
        ACTION_RESET_ROTATE_FLIP_CLICK => Some(ContextAction::ResetRotateFlip),
        ACTION_RESET_TRANSFORM_CLICK => Some(ContextAction::ResetTransform),
        ACTION_RESET_INNER_TRANSFORM_CLICK => Some(ContextAction::ResetInnerTransform),
        _ => None,
    }
}

fn dispatch_pointer_click_actions(
    sticker_id: StickerId,
    button: &str,
    ctrl: bool,
    shift: bool,
    is_double: bool,
) -> bool {
    let action_keys = [
        ACTION_CLOSE_STICKER,
        ACTION_MIRROR_CLICK,
        ACTION_MIRROR_VERTICAL_CLICK,
        ACTION_ROTATE_90_CLICK,
        ACTION_ROTATE_CCW_90_CLICK,
        ACTION_RESET_ROTATE_FLIP_CLICK,
        ACTION_RESET_TRANSFORM_CLICK,
        ACTION_RESET_INNER_TRANSFORM_CLICK,
    ];

    for action in action_keys {
        if action_combo_matches_btn_click(action, button, ctrl, shift, is_double)
            && let Some(context_action) = pointer_click_context_action(action)
        {
            push_event(ViewEvent::ContextMenuAction {
                id: sticker_id,
                action: context_action,
            });
            return true;
        }
    }

    // select_sticker: emit a StickerClicked event so the sticker becomes
    // the focused/selected sticker. Mirrors what the LBUTTONDOWN mouse
    // path does for plain left-clicks; this dispatch makes the action
    // configurable for touch taps and other bound buttons.
    if !is_double
        && action_combo_matches_btn_click(
            ACTION_SELECT_STICKER, button, ctrl, shift, false,
        )
    {
        push_event(ViewEvent::StickerClicked {
            id: sticker_id,
            ctrl,
            shift,
        });
        return true;
    }

    false
}

fn thumbnail_toggle_click_matches(button: &str, ctrl: bool, shift: bool, is_double: bool) -> bool {
    action_combo_matches_btn_click(ACTION_THUMBNAIL_TOGGLE, button, ctrl, shift, is_double)
}

// ─── Public API ──────────────────────────────────────────────────────

pub struct StickerViewManager {
    hwnd_by_sticker: HashMap<StickerId, HWND>,
}

impl StickerViewManager {
    pub fn new() -> io::Result<Self> {
        register_sticker_class()?;
        Ok(Self {
            hwnd_by_sticker: HashMap::new(),
        })
    }

    /// Force `UpdateLayeredWindow` for every visible window so that layered
    /// windows become visible immediately (e.g. at startup, before the
    /// message pump has dispatched any `WM_PAINT`).
    pub fn force_present_all(&self) {
        for hwnd in self.hwnd_by_sticker.values() {
            unsafe {
                // Only repaint windows that are currently shown.
                if windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(*hwnd).as_bool() {
                    repaint_current(*hwnd);
                }
            }
        }
        // Commit all DComp surface updates in one batch.
        if crate::sticker::compositor::is_available() {
            if let Some(mut comp) = crate::sticker::compositor::get() {
                let _ = comp.commit();
            }
        }
    }

    /// Collect raw HWND values for all sticker windows (including group headers).
    /// Used by the capture session to make these windows transparent to hit-testing
    /// during element detection.
    pub fn all_hwnds(&self) -> Vec<isize> {
        let mut out: Vec<isize> = self.hwnd_by_sticker.values().map(|h| h.0 as isize).collect();
        // Also include group header windows.
        out.extend(crate::sticker::sticker_group::group_header::all_header_hwnds());
        out
    }

    /// Try to focus any visible sticker window so internal hotkeys keep working.
    /// Call after undo/redo operations which may have removed the focused window.
    pub fn focus_any_visible(&self, manager: &StickerManager) {
        // Pick the topmost visible sticker by z_order.
        let mut best: Option<(i32, HWND)> = None;
        for (id, hwnd) in &self.hwnd_by_sticker {
            if let Some(s) = manager.stickers.get(id) {
                if s.visible {
                    if best.map_or(true, |(z, _)| s.z_order > z) {
                        best = Some((s.z_order, *hwnd));
                    }
                }
            }
        }
        if let Some((_, hwnd)) = best {
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
            }
            crate::windows_platform::mark_sticker_focused();
        }
    }

    /// Rebuild the render content for a specific sticker (e.g., after editing text).
    pub fn rebuild_sticker_content(&self, sticker: &crate::sticker_core::Sticker) {
        if let Some(&hwnd) = self.hwnd_by_sticker.get(&sticker.id) {
            let new_content = build_render_content(sticker);
            unsafe {
                // Kill any existing multimedia timers before replacing content.
                let _ = KillTimer(Some(hwnd), ANIM_FRAME_TIMER_ID);
                let _ = KillTimer(Some(hwnd), VIDEO_FRAME_TIMER_ID);

                // Start new timers if the new content is animated/video.
                match &new_content {
                    RenderContent::AnimatedImage { frames, .. } => {
                        let tick_ms = frames.first()
                            .map(|f| f.duration.as_millis() as u32)
                            .unwrap_or(100)
                            .max(10);
                        let _ = SetTimer(Some(hwnd), ANIM_FRAME_TIMER_ID, tick_ms, None);
                    }
                    RenderContent::Video { .. } => {
                        let _ = SetTimer(Some(hwnd), VIDEO_FRAME_TIMER_ID, 33, None);
                    }
                    _ => {}
                }
            }
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    meta.content = new_content;
                    meta.prepared_w = 0; // Force re-render.
                    meta.prepared_h = 0;
                }
            }
        }
    }

    /// Show or hide a sticker's HWND directly (e.g., during text editing).
    pub fn set_sticker_visible_hwnd(&self, id: StickerId, visible: bool) {
        if let Some(&hwnd) = self.hwnd_by_sticker.get(&id) {
            unsafe {
                if visible {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                } else {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
        }
    }

    pub fn ensure_windows_for_manager(&mut self, manager: &StickerManager) -> io::Result<()> {
        for sticker in manager.stickers.values() {
            if !self.hwnd_by_sticker.contains_key(&sticker.id) {
                let hwnd = create_sticker_window(sticker)?;
                self.hwnd_by_sticker.insert(sticker.id, hwnd);
            }
        }
        Ok(())
    }

    pub fn ensure_windows_for_ids(
        &mut self,
        manager: &StickerManager,
        ids: &[StickerId],
    ) -> io::Result<()> {
        for id in ids {
            if self.hwnd_by_sticker.contains_key(id) {
                continue;
            }
            let Some(sticker) = manager.stickers.get(id) else {
                continue;
            };
            let hwnd = create_sticker_window(sticker)?;
            self.hwnd_by_sticker.insert(*id, hwnd);
        }
        Ok(())
    }

    pub fn sync_with_manager(&mut self, manager: &mut StickerManager) -> io::Result<()> {
        // Remove windows for deleted stickers
        let to_remove: Vec<StickerId> = self
            .hwnd_by_sticker
            .keys()
            .filter(|id| !manager.stickers.contains_key(id))
            .copied()
            .collect();

        for id in to_remove {
            if let Some(hwnd) = self.hwnd_by_sticker.remove(&id) {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }

        // Create windows for new stickers
        self.ensure_windows_for_manager(manager)?;

        let mut group_clip_rects: HashMap<crate::sticker_core::GroupId, (i32, i32, i32, i32)> = HashMap::new();
        // Update group frame HWND map for edge forwarding.
        if let Ok(mut bf_map) = group_frame_hwnds().lock() {
            bf_map.clear();
            for (bid, group) in &manager.groups {
                if let Some(frame_id) = group.frame_sticker_id {
                    if let Some(frame_hwnd) = self.hwnd_by_sticker.get(&frame_id) {
                        bf_map.insert(*bid, frame_hwnd.0 as isize);
                    }
                }
            }
        }
        for (bid, group) in &manager.groups {
            let Some(frame_id) = group.frame_sticker_id else {
                continue;
            };
            let Some(frame) = manager.stickers.get(&frame_id) else {
                continue;
            };
            if !frame.visible {
                continue;
            }
            let (fw, fh) = frame.display_size();
            let l = frame.transform.x.round() as i32;
            let t = frame.transform.y.round() as i32;
            let r = l + fw.round() as i32;
            let b = t + fh.round() as i32;
            group_clip_rects.insert(*bid, (l, t, r, b));
        }

        // Update visibility, position, and metadata
        // Partial sync: when specific dirty IDs are known (and dirty_all is false),
        // skip stickers that haven't changed to avoid O(n) per-frame overhead.
        let partial_sync = !manager.dirty_all && !manager.dirty_ids.is_empty();
        // Collect position changes for batched DeferWindowPos (single DWM transaction).
        let mut deferred_moves: Vec<(HWND, i32, i32, i32, i32)> = Vec::new();
        // Collect windows that need content repaint (size/opacity/filter change).
        let mut to_invalidate: Vec<HWND> = Vec::new();
        // Collect show/hide changes for a single batched DWM transaction.
        let mut to_show: Vec<HWND> = Vec::new();
        let mut to_hide: Vec<HWND> = Vec::new();
        for (id, sticker) in &manager.stickers {
            if partial_sync && !manager.dirty_ids.contains(id) {
                continue;
            }
            if let Some(hwnd) = self.hwnd_by_sticker.get(id) {
                let mut needs_invalidate = false;
                let mut needs_move = false;
                let mut visibility_changed = false;
                let mut topmost_changed_to: Option<bool> = None;
                let mut opacity_rgn: Option<HRGN> = None;
                let (dw, dh) = sticker.display_size();
                let target_x = sticker.transform.x as i32;
                let target_y = sticker.transform.y as i32;
                let mut target_w = dw as i32;
                let mut target_h = dh as i32;

                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        if meta.middle_rotating {
                            let (base_w, base_h) = sticker_base_scaled_size(sticker);
                            // Keep rotate_ref updated so scale changes show in real-time preview
                            let new_ref_w = base_w.round() as i32;
                            let new_ref_h = base_h.round() as i32;
                            if meta.rotate_ref_w != new_ref_w || meta.rotate_ref_h != new_ref_h {
                                meta.rotate_ref_w = new_ref_w;
                                meta.rotate_ref_h = new_ref_h;
                                meta.prepared_w = 0;
                                needs_invalidate = true;
                            }
                            let max_side = (base_w.mul_add(base_w, base_h * base_h)).sqrt()
                                .min(8192.0);
                            target_w = max_side.ceil() as i32;
                            target_h = max_side.ceil() as i32;
                        }

                        let new_opacity = (sticker.opacity * 255.0) as u8;
                        let filters_changed = meta.filters != sticker.filters;
                        let mirror_changed = meta.mirrored != sticker.mirrored;
                        let mirror_vertical_changed =
                            meta.mirrored_vertical != sticker.mirrored_vertical;
                        let rotation_changed = meta.rotation_deg != sticker.transform.rotation_deg;
                        let view_rotation_changed = meta.view_rotation_deg != sticker.view_rotation_deg;
                        let selected = manager.selection.contains(id);
                        let selection_changed = meta.selected_highlight != selected;
                        visibility_changed = meta.last_visible != sticker.visible;
                        // Sync crop from model
                        let crop_changed = meta.crop != sticker.crop;
                        if crop_changed {
                            meta.crop = sticker.crop.clone();
                            meta.prepared_w = 0;
                            needs_invalidate = true;
                        }
                        // Sync font_scale from model
                        if (meta.font_scale - sticker.font_scale).abs() > f32::EPSILON {
                            meta.font_scale = sticker.font_scale;
                            meta.prepared_w = 0;
                            needs_invalidate = true;
                        }
                        let size_changed = meta.last_w != target_w
                            || meta.last_h != target_h;
                        let position_changed = meta.last_x != target_x
                            || meta.last_y != target_y;

                        if new_opacity != meta.opacity
                            || filters_changed
                            || mirror_changed
                            || mirror_vertical_changed
                            || rotation_changed
                            || view_rotation_changed
                            || selection_changed
                        {
                            meta.opacity = new_opacity;
                            meta.filters = sticker.filters.clone();
                            meta.mirrored = sticker.mirrored;
                            meta.mirrored_vertical = sticker.mirrored_vertical;
                            meta.rotation_deg = sticker.transform.rotation_deg;
                            meta.view_rotation_deg = sticker.view_rotation_deg;
                            meta.selected_highlight = selected;
                            meta.group_id = sticker.group_id;
                            meta.group_frame_for = match sticker.source {
                                StickerSource::Group(bid) => Some(bid),
                                _ => None,
                            };
                            meta.theme_color = sticker.theme_color;
                            meta.prepared_w = 0; // Force repaint
                            needs_invalidate = true;
                        }

                        if visibility_changed {
                            meta.last_visible = sticker.visible;
                        }

                        if position_changed || size_changed {
                            meta.last_x = target_x;
                            meta.last_y = target_y;
                            meta.last_w = target_w;
                            meta.last_h = target_h;
                            if size_changed {
                                // Size changed → content must be re-rendered.
                                needs_invalidate = true;
                            }
                        }

                        // Track whether the HWND needs repositioning (any geometry change).
                        needs_move = position_changed || size_changed || needs_invalidate;

                        if meta.group_id != sticker.group_id {
                            meta.group_id = sticker.group_id;
                        }
                        let frame_for = match sticker.source {
                            StickerSource::Group(bid) => Some(bid),
                            _ => None,
                        };
                        if meta.group_frame_for != frame_for {
                            meta.group_frame_for = frame_for;
                        }
                        if meta.theme_color != sticker.theme_color {
                            meta.theme_color = sticker.theme_color;
                            meta.prepared_w = 0;
                            needs_invalidate = true;
                        }
                        if meta.z_order != sticker.z_order {
                            meta.z_order = sticker.z_order;
                        }
                        if meta.always_on_top != sticker.always_on_top {
                            meta.always_on_top = sticker.always_on_top;
                            topmost_changed_to = Some(sticker.always_on_top);
                        }
                        if meta.ignore_transparent_click != sticker.ignore_transparent_click {
                            meta.ignore_transparent_click = sticker.ignore_transparent_click;
                        }

                        // Cache group clip rect & compute opacity region for SetWindowRgn.
                        meta.group_clip_rect = sticker.group_id
                            .and_then(|gid| group_clip_rects.get(&gid).copied());
                        if meta.ignore_transparent_click
                            && !meta.prepared_alpha.is_empty()
                            && meta.prepared_w > 0
                            && meta.prepared_h > 0
                        {
                            opacity_rgn = unsafe {
                                compute_opaque_region(
                                    &meta.prepared_alpha,
                                    meta.prepared_w,
                                    meta.prepared_h,
                                )
                            };
                        }
                        meta.rgn_needs_update = false;
                    }
                }

                unsafe {
                    if let Some(always_on_top) = topmost_changed_to {
                        let insert_after = if always_on_top {
                            Some(HWND_TOPMOST)
                        } else {
                            Some(HWND_NOTOPMOST)
                        };
                        let _ = SetWindowPos(
                            *hwnd,
                            insert_after,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }

                    if visibility_changed {
                        if sticker.visible {
                            to_show.push(*hwnd);
                        } else {
                            to_hide.push(*hwnd);
                        }
                    }

                    // Collect windows that need repositioning for batched DeferWindowPos.
                    if needs_move || needs_invalidate {
                        deferred_moves.push((*hwnd, target_x, target_y, target_w, target_h));
                    }
                    if needs_invalidate {
                        to_invalidate.push(*hwnd);
                    }

                    apply_group_clip_region(
                        *hwnd,
                        sticker,
                        target_x,
                        target_y,
                        target_w,
                        target_h,
                        &group_clip_rects,
                        opacity_rgn,
                    );
                }
            }
        }

        // ── Batched window repositioning ──────────────────────────────
        // Use BeginDeferWindowPos/DeferWindowPos/EndDeferWindowPos to
        // apply all position changes in a single DWM transaction instead
        // of N individual SetWindowPos calls.
        if !deferred_moves.is_empty() {
            unsafe {
                if let Ok(mut hdwp) = BeginDeferWindowPos(deferred_moves.len() as i32) {
                    for &(hwnd, x, y, w, h) in &deferred_moves {
                        if let Ok(new_hdwp) = DeferWindowPos(
                            hdwp,
                            hwnd,
                            None,
                            x,
                            y,
                            w,
                            h,
                            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
                        ) {
                            hdwp = new_hdwp;
                        }
                    }
                    let _ = EndDeferWindowPos(hdwp);
                }
            }
        }
        // Only invalidate windows that need content repaint (size/filter/opacity change).
        // Position-only moves do NOT need repaint — DComp surfaces are cached.
        for hwnd in &to_invalidate {
            unsafe {
                let _ = InvalidateRect(Some(*hwnd), None, false);
            }
        }

        // Sync group headers (creates/updates/destroys header windows,
        // positions them, but does NOT change z-order – SWP_NOZORDER).
        crate::sticker::sticker_group::group_header::sync_with_manager(manager, &self.hwnd_by_sticker)?;

        // Consume the header-z-dirty flag so it doesn't accumulate
        // (header positioning is now handled locally in group_header.rs).
        let _ = crate::sticker::sticker_group::group_header::take_z_dirty();

        // Only run the z-order pass when z-order actually changed (z_dirty).
        // Skipping this during plain drag/resize avoids O(n) SetWindowPos
        // calls per frame.  Header visibility changes are handled locally
        // by group_header, so they no longer trigger this pass.
        if manager.z_dirty {
            apply_hierarchical_z_order(self, manager);
        }

        // ── Batched window show/hide ───────────────────────────────────
        // Show all newly visible windows in one DWM transaction instead of
        // N individual ShowWindow calls, which would cause other application
        // windows to flicker each time a sticker window is shown.
        unsafe {
            if to_show.len() == 1 {
                let _ = ShowWindow(to_show[0], SW_SHOWNOACTIVATE);
            } else if to_show.len() > 1 {
                if let Ok(mut hdwp) = BeginDeferWindowPos(to_show.len() as i32) {
                    for hwnd in &to_show {
                        if let Ok(new_hdwp) = DeferWindowPos(
                            hdwp,
                            *hwnd,
                            None,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        ) {
                            hdwp = new_hdwp;
                        }
                    }
                    let _ = EndDeferWindowPos(hdwp);
                }
            }
            for hwnd in &to_hide {
                let _ = ShowWindow(*hwnd, SW_HIDE);
            }
        }

        manager.clear_dirty();
        Ok(())
    }

    /// Re-run the z-order pass without a full sync.  Call from the main loop
    /// when a group header became visible (hover timer) between syncs.
    pub fn reapply_z_order(&self, manager: &StickerManager) {
        apply_hierarchical_z_order(self, manager);
    }

    pub fn sync_opacity(&self, manager: &StickerManager) -> io::Result<()> {
        for (id, sticker) in &manager.stickers {
            if let Some(hwnd) = self.hwnd_by_sticker.get(id) {
                let mut changed = false;
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        let new_opacity = (sticker.opacity * 255.0) as u8;
                        if meta.opacity != new_opacity {
                            meta.opacity = new_opacity;
                            meta.prepared_w = 0; // Force repaint
                            changed = true;
                        }
                    }
                }
                if changed {
                    unsafe {
                        let _ = InvalidateRect(Some(*hwnd), None, false);
                    }
                }
            }
        }
        Ok(())
    }

    pub fn update_selection_highlights(&self, manager: &StickerManager) -> io::Result<()> {
        let mut changed_hwnds = Vec::new();
        if let Ok(mut map) = window_meta().lock() {
            for (id, hwnd) in &self.hwnd_by_sticker {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    let is_selected = manager.selection.contains(id);
                    if meta.selected_highlight != is_selected {
                        meta.selected_highlight = is_selected;
                        meta.prepared_w = 0; // Force repaint
                        changed_hwnds.push(*hwnd);
                    }
                }
            }
        }

        for hwnd in changed_hwnds {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }

        Ok(())
    }

    pub fn toggle_shadow(&self, id: StickerId) {
        if let Some(hwnd) = self.hwnd_by_sticker.get(&id) {
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    meta.shadow_enabled = !meta.shadow_enabled;
                    meta.prepared_w = 0;
                }
            }
            unsafe {
                let _ = InvalidateRect(Some(*hwnd), None, false);
            }
        }
    }

    pub fn pump_messages(&self) {
        unsafe {
            // Pump ALL thread messages in one pass (hwnd filter = None).
            // This is essential for OLE drag-drop: OleInitialize creates
            // hidden windows for COM marshalling, and the browser's
            // DoDragDrop sends cross-process COM messages to those windows.
            // Filtering by specific HWNDs would starve those messages and
            // cause the drag source (browser) to freeze.
            // ── Apply pending opacity regions before dispatching ──
            // When ensure_prepared produces new alpha data (e.g. after
            // the first WM_PAINT), the rgn_needs_update flag is set.
            // We apply the SetWindowRgn here so transparent areas are
            // excluded from DWM's hit-test before the message pump.
            self.apply_pending_opacity_regions();

            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }

        crate::sticker::sticker_group::group_header::pump_messages();
        context_menu::pump_messages();
    }

    /// For each sticker window whose opacity region is dirty
    /// (`rgn_needs_update`), recompute the opaque HRGN from the alpha
    /// buffer and apply it via `SetWindowRgn`.  This makes DWM skip
    /// transparent areas for hit-testing, enabling cross-process
    /// click-through.
    fn apply_pending_opacity_regions(&self) {
        unsafe {
            // Skip while any sticker has mouse capture.
            let captured = GetCapture();
            if captured.0 != std::ptr::null_mut() {
                let captured_key = captured.0 as isize;
                if let Ok(map) = window_meta().lock() {
                    if map.contains_key(&captured_key) {
                        return;
                    }
                }
            }

            if context_menu::is_any_open() {
                return;
            }

            if OLE_DRAG_OVER_COUNT.load(Ordering::Relaxed) > 0 {
                return;
            }

            for hwnd in self.hwnd_by_sticker.values() {
                let key = hwnd.0 as isize;

                // Lock meta, check dirty flag, compute HRGN if needed.
                let rgn_update: Option<Option<HRGN>> = {
                    let mut map = match window_meta().lock() {
                        Ok(g) => g,
                        Err(_) => continue,
                    };
                    let Some(meta) = map.get_mut(&key) else { continue };
                    if !meta.rgn_needs_update {
                        continue;
                    }
                    meta.rgn_needs_update = false;

                    if !meta.ignore_transparent_click
                        || meta.prepared_alpha.is_empty()
                        || meta.prepared_w <= 0
                        || meta.prepared_h <= 0
                    {
                        // No opacity region needed — will clear to full window
                        // (but only if not in a group, to avoid clobbering
                        // the group clip set by sync_stickers).
                        if meta.group_id.is_some() {
                            None // skip — let sync handle it
                        } else {
                            Some(None)
                        }
                    } else {
                        let mut rgn = compute_opaque_region(
                            &meta.prepared_alpha,
                            meta.prepared_w,
                            meta.prepared_h,
                        );

                        // Intersect with cached group clip if present.
                        if let (Some(opacity), Some((bl, bt, br, bb))) =
                            (&rgn, meta.group_clip_rect)
                        {
                            let il = bl.max(meta.last_x);
                            let it = bt.max(meta.last_y);
                            let ir = br.min(meta.last_x + meta.last_w);
                            let ib = bb.min(meta.last_y + meta.last_h);
                            if il < ir && it < ib {
                                let ll = (il - meta.last_x).max(0);
                                let lt = (it - meta.last_y).max(0);
                                let lr = (ir - meta.last_x).min(meta.last_w);
                                let lb = (ib - meta.last_y).min(meta.last_h);
                                if !(ll <= 0 && lt <= 0 && lr >= meta.last_w && lb >= meta.last_h) {
                                    let clip = CreateRectRgn(ll, lt, lr, lb);
                                    if !clip.0.is_null() {
                                        CombineRgn(Some(*opacity), Some(*opacity), Some(clip), RGN_AND);
                                        let _ = DeleteObject(HGDIOBJ(clip.0));
                                    }
                                }
                            }
                        }

                        Some(rgn)
                    }
                }; // meta lock released

                // Apply region outside lock.
                if let Some(rgn) = rgn_update {
                    let _ = SetWindowRgn(*hwnd, rgn, false);
                }
            }
        }
    }

    /// Check whether the cursor (in screen coordinates) is over a transparent
    /// pixel of the given sticker window.  Returns `false` when the cursor is
    /// outside the window or on an opaque region.
    unsafe fn is_pixel_transparent_at(hwnd: HWND, key: isize, cursor: POINT) -> bool {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let local_x = cursor.x - rect.left;
        let local_y = cursor.y - rect.top;
        // Outside the window bounds → not our concern.
        if local_x < 0 || local_y < 0
            || local_x >= (rect.right - rect.left)
            || local_y >= (rect.bottom - rect.top)
        {
            return false;
        }

        // Don't mark as transparent when cursor is on a resize edge.
        if detect_edge(hwnd, cursor).is_some() {
            return false;
        }

        if let Ok(map) = window_meta().lock() {
            if let Some(meta) = map.get(&key) {
                if !meta.ignore_transparent_click {
                    return false;
                }
                if meta.prepared_w <= 0 || meta.prepared_h <= 0 {
                    return false;
                }
                if local_x >= meta.prepared_w || local_y >= meta.prepared_h {
                    return true;
                }
                let idx = (local_y as usize) * (meta.prepared_w as usize) + (local_x as usize);
                if let Some(a) = meta.prepared_alpha.get(idx) {
                    return *a <= HIT_ALPHA_THRESHOLD;
                }
            }
        }
        false
    }

    pub fn pump_messages_with_events(&self) -> Vec<ViewEvent> {
        self.pump_messages();

        let mut events = if let Ok(mut q) = event_queue().lock() {
            q.drain(..).collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        for (id, action) in context_menu::drain_actions() {
            events.push(ViewEvent::ContextMenuAction { id, action });
        }

        for ev in crate::sticker::sticker_group::group_header::drain_events() {
            match ev {
                crate::sticker::sticker_group::group_header::GroupHeaderEvent::Select { group_id } => {
                    events.push(ViewEvent::GroupHeaderSelect { group_id });
                }
                crate::sticker::sticker_group::group_header::GroupHeaderEvent::TogglePin { group_id } => {
                    events.push(ViewEvent::GroupHeaderTogglePin { group_id });
                }
                crate::sticker::sticker_group::group_header::GroupHeaderEvent::ToggleSizeMode { group_id } => {
                    events.push(ViewEvent::GroupHeaderToggleSizeMode { group_id });
                }
                crate::sticker::sticker_group::group_header::GroupHeaderEvent::ToggleAlwaysOnTop {
                    group_id,
                    always_on_top,
                } => {
                    events.push(ViewEvent::GroupHeaderToggleAlwaysOnTop {
                        group_id,
                        always_on_top,
                    });
                }
                crate::sticker::sticker_group::group_header::GroupHeaderEvent::ToggleMinimize { group_id } => {
                    events.push(ViewEvent::GroupHeaderToggleMinimize { group_id });
                }
                crate::sticker::sticker_group::group_header::GroupHeaderEvent::ToggleMaximize { group_id } => {
                    events.push(ViewEvent::GroupHeaderToggleMaximize { group_id });
                }
                crate::sticker::sticker_group::group_header::GroupHeaderEvent::Rename { group_id, name } => {
                    events.push(ViewEvent::GroupHeaderRename { group_id, name });
                }
                crate::sticker::sticker_group::group_header::GroupHeaderEvent::DragMove { group_id, dx, dy } => {
                    events.push(ViewEvent::GroupHeaderDragMove { group_id, dx, dy });
                }
                crate::sticker::sticker_group::group_header::GroupHeaderEvent::Ungroup { group_id } => {
                    events.push(ViewEvent::GroupHeaderUngroup { group_id });
                }
                crate::sticker::sticker_group::group_header::GroupHeaderEvent::Close { group_id } => {
                    events.push(ViewEvent::GroupHeaderClose { group_id });
                }
            }
        }

        events
    }
}

impl Drop for StickerViewManager {
    fn drop(&mut self) {
        for hwnd in self.hwnd_by_sticker.values() {
            unsafe {
                let _ = DestroyWindow(*hwnd);
            }
        }
    }
}

// ─── Window registration ─────────────────────────────────────────────

fn register_sticker_class() -> io::Result<()> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    if REGISTERED.get().copied().unwrap_or(false) {
        return Ok(());
    }

    unsafe {
        let class_name = to_wide(CLASS_NAME);
        let class = WNDCLASSW {
            lpszClassName: PCWSTR(class_name.as_ptr()),
            lpfnWndProc: Some(sticker_wndproc),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(io::Error::other("RegisterClassW for sticker window failed"));
        }

        context_menu::register_class()?;
        crate::components::mouse_hint::register_class()?; // 注册鼠标Hint组件
        crate::sticker::sticker_group::group_header::register_class()?;

        let ghost_class_name = to_wide(DRAG_GHOST_CLASS_NAME);
        let ghost_class = WNDCLASSW {
            lpszClassName: PCWSTR(ghost_class_name.as_ptr()),
            lpfnWndProc: Some(drag_ghost_wndproc),
            ..Default::default()
        };
        if RegisterClassW(&ghost_class) == 0 {
            return Err(io::Error::other("RegisterClassW for drag ghost window failed"));
        }

        let overlay_class_name = to_wide(preview_overlay::PREVIEW_OVERLAY_CLASS);
        let overlay_class = WNDCLASSW {
            lpszClassName: PCWSTR(overlay_class_name.as_ptr()),
            lpfnWndProc: Some(preview_overlay_wndproc),
            ..Default::default()
        };
        if RegisterClassW(&overlay_class) == 0 {
            return Err(io::Error::other("RegisterClassW for preview overlay failed"));
        }
    }
    let _ = REGISTERED.set(true);


    Ok(())
}

fn create_sticker_window(sticker: &Sticker) -> io::Result<HWND> {
    let class_name = to_wide(CLASS_NAME);
    let title = to_wide(&format!("Sticker: {}", sticker.name));

    let content = build_render_content(sticker);
    let (natural_w, natural_h) = match &content {
        RenderContent::Image { base, .. } => (base.width() as i32, base.height() as i32),
        RenderContent::AnimatedImage { frames, .. } => {
            if let Some(f) = frames.first() {
                (f.image.width() as i32, f.image.height() as i32)
            } else {
                (220, 120)
            }
        }
        RenderContent::Video { player, .. } => (player.width() as i32, player.height() as i32),
        RenderContent::Label { .. } => (
            (sticker.width * sticker.transform.scale).max(220.0).round() as i32,
            (sticker.height * sticker.transform.scale).max(120.0).round() as i32,
        ),
        RenderContent::GroupFrame => (
            (sticker.width * sticker.transform.scale).max(120.0).round() as i32,
            (sticker.height * sticker.transform.scale).max(100.0).round() as i32,
        ),
    };

    let x = sticker.transform.x.round() as i32;
    let y = sticker.transform.y.round() as i32;

    unsafe {
        let hwnd = CreateWindowExW(
            if crate::sticker::compositor::is_available() {
                WINDOW_EX_STYLE(WS_EX_NOREDIRECTIONBITMAP_RAW | WS_EX_TOOLWINDOW.0 | WS_EX_ACCEPTFILES.0)
            } else {
                WINDOW_EX_STYLE(WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_ACCEPTFILES.0)
            },
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(WS_POPUP.0),
            if x == 0 { CW_USEDEFAULT } else { x },
            if y == 0 { CW_USEDEFAULT } else { y },
            natural_w.max(80),
            natural_h.max(80),
            None,
            None,
            None,
            None,
        )
            .map_err(|err| io::Error::other(format!("CreateWindowExW sticker failed: {err}")))?;

        // register_ole_drop_target(hwnd, sticker.id);

        // Initialise DirectComposition target + visual for this window.
        if crate::sticker::compositor::is_available() {
            if let Some(mut comp) = crate::sticker::compositor::get() {
                if let Err(e) = comp.create_for_hwnd(hwnd) {
                    eprintln!("[WonderPin] DComp create_for_hwnd failed: {e}");
                }
            }
        }

        if let Ok(mut map) = window_meta().lock() {
            map.insert(
                hwnd.0 as isize,
                WindowMeta {
                    sticker_id: sticker.id,
                    opacity: (sticker.opacity.clamp(0.0, 1.0) * 255.0) as u8,
                    shadow_enabled: false,
                    content,
                    filters: sticker.filters.clone(),
                    mirrored: sticker.mirrored,
                    mirrored_vertical: sticker.mirrored_vertical,
                    rotation_deg: sticker.transform.rotation_deg,
                    view_rotation_deg: sticker.view_rotation_deg,
                    prepared_w: 0,
                    prepared_h: 0,
                    prepared_fast: false,
                    prepared_bgra: Vec::new(),
                    prepared_alpha: Vec::new(),
                    interactive_until: Instant::now(),
                    dragging: false,
                    drag_start: POINT::default(),
                    drag_edge: None,
                    drag_right_button: false,
                    drag_preserve_aspect: false,
                    /// Stretch image to fill window instead of fit-with-letterbox (Ctrl+drag by default)
                    deform_render: false,
                    // Selection highlight
                    selected_highlight: false,
                    // Box select
                    box_selecting: false,
                    box_start: POINT::default(),
                    video_seek_dragging: false,
                    video_volume_dragging: false,
                    video_seek_drag_last: Instant::now(),
                    video_controls_visible: false,
                    video_controls_until: Instant::now(),
                    pending_click: false,
                    pending_click_ctrl: false,
                    pending_click_shift: false,
                    middle_rotating: false,
                    /// True when middle drag should zoom-in-window (Shift+MButton) instead of rotate+scale
                    mid_zoom_fixed_window: false,
                    middle_moved: false,
                    rotate_last_angle: 0.0,
                    rotate_last_radius: 1.0,
                    rotate_ref_w: 0,
                    rotate_ref_h: 0,
                    drag_moved: false,
                    /// True when LButton body drag should pan image inside window (Shift+drag)
                    drag_pan_in_window: false,
                    /// Ctrl+Space+LButton: drag to scale using press point as fixed focus.
                    drag_zooming: false,
                    /// Shift+Space+LButton: zoom image within fixed window while dragging.
                    drag_zoom_in_window: false,
                    /// Ctrl+Shift+LButton: rotate image inside the current window.
                    drag_rotate_in_window: false,
                    drag_zoom_focus: POINT::default(),
                    /// Current crop rect from the sticker model, used by the renderer.
                    crop: sticker.crop.clone(),
                    // Last synced layout state for incremental updates.
                    group_id: sticker.group_id,
                    group_frame_for: match sticker.source {
                        StickerSource::Group(bid) => Some(bid),
                        _ => None,
                    },
                    theme_color: sticker.theme_color,
                    z_order: sticker.z_order,
                    always_on_top: sticker.always_on_top,
                    drag_target_board: None,
                    drag_target_since: None,
                    drag_out_since: None,
                    drag_hover_anchor: None,
                    preview_emphasis_until: Instant::now(),
                    drag_dim_until: Instant::now(),
                    proxy_edge_for: None,
                    rclick_press_time: None,
                    rclick_shift: false,
                    rclick_ctrl: false,
                    rclick_longpress_fired: false,
                    longpress_button: None,
                    phase4_active_button: None,
                    preview_overlay_active: false,
                    detail_inspect_active: false,
                    last_x: x,
                    last_y: y,
                    last_w: natural_w.max(80),
                    last_h: natural_h.max(80),
                    last_visible: false,
                    ignore_transparent_click: sticker.ignore_transparent_click,
                    last_lclick_time: None,
                    last_lclick_id: None,
                    last_mclick_time: None,
                    last_mclick_id: None,
                    last_x1click_time: None,
                    last_x1click_id: None,
                    last_x2click_time: None,
                    last_x2click_id: None,
                    font_scale: sticker.font_scale,
                    rgn_needs_update: true,
                    group_clip_rect: None,
                    touch_state: TouchState::new(),
                },
            );
        }

        if !sticker.visible {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }

        let _ = SetWindowPos(
            hwnd,
            if sticker.always_on_top {
                Some(HWND_TOPMOST)
            } else {
                Some(HWND_NOTOPMOST)
            },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );

        let _ = InvalidateRect(Some(hwnd), None, false);

        // Start animation/video timers for multimedia content.
        // (content was moved into WindowMeta, so read from meta)
        if let Ok(map) = window_meta().lock() {
            if let Some(meta) = map.get(&(hwnd.0 as isize)) {
                match &meta.content {
                    RenderContent::AnimatedImage { frames, .. } => {
                        let tick_ms = frames.first()
                            .map(|f| f.duration.as_millis() as u32)
                            .unwrap_or(100)
                            .max(10);
                        let _ = SetTimer(Some(hwnd), ANIM_FRAME_TIMER_ID, tick_ms, None);
                    }
                    RenderContent::Video { .. } => {
                        let _ = SetTimer(Some(hwnd), VIDEO_FRAME_TIMER_ID, 33, None);
                    }
                    _ => {}
                }
            }
        }

        Ok(hwnd)
    }
}

// ─── WndProc ─────────────────────────────────────────────────────────

unsafe extern "system" fn sticker_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => {
            // Prevent Windows from bringing window to top on click.
            // Z-order is managed entirely by hierarchical_render_order.
            return LRESULT(MA_NOACTIVATE as isize);
        }
        // WM_POINTERACTIVATE — sent before WM_POINTERDOWN when a touch
        // contact starts.  Return PA_NOACTIVATE to prevent the default
        // handler from activating/re-ordering the window.
        msg if msg == 0x024B => {
            // PA_NOACTIVATE = 3
            return LRESULT(3);
        }
        WM_CHAR | WM_SYSCHAR => {
            // Consume Space char messages to avoid the default system warning beep
            // while users hold Space-based pointer combos.
            if wparam.0 as u16 == VK_SPACE.0 {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_LBUTTONDOWN => {
            // Suppress synthetic mouse messages generated by touch input.
            if is_touch_or_pen_generated() {
                return LRESULT(0);
            }
            // Close any open context menu immediately so it doesn't interfere
            // with drag / box-select operations (fixes freeze and auto-close).
            context_menu::close_all();

            // Dismiss any active title edit when clicking a sticker window.
            if crate::components::editable_text::is_editing() {
                crate::components::editable_text::dismiss_with(true);
            }
            // Track sticker interaction for internal-hotkey focus.
            crate::windows_platform::mark_sticker_focused();

            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;

            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            // Video control hit-test: play/pause, seek bar drag, mute, volume.
            // This consumes the click so drag logic does not block playback interactions.
            {
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_ok() {
                    let w = (rect.right - rect.left).max(1);
                    let h = (rect.bottom - rect.top).max(1);
                    let lx = cursor.x - rect.left;
                    let ly = cursor.y - rect.top;
                    if let Some(layout) = calc_video_control_layout(w, h)
                        && ly >= layout.y0
                    {
                        if let Ok(mut map) = window_meta().lock() {
                            if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                                if let RenderContent::Video { player, .. } = &mut meta.content {
                                    meta.video_controls_visible = true;
                                    meta.video_controls_until = Instant::now() + Duration::from_millis(VIDEO_CONTROL_HIDE_DELAY_MS);

                                    if lx >= layout.play_x0 && lx <= layout.play_x1 {
                                        player.toggle_paused();
                                        meta.prepared_bgra.clear();
                                        let _ = InvalidateRect(Some(hwnd), None, false);
                                        return LRESULT(0);
                                    }

                                    if lx >= layout.progress_x0 && lx <= layout.progress_x1 {
                                        let bar_w = (layout.progress_x1 - layout.progress_x0).max(1);
                                        let ratio = ((lx - layout.progress_x0) as f64 / bar_w as f64).clamp(0.0, 1.0);
                                        let total = player.duration();
                                        let target = if total.is_zero() {
                                            Duration::ZERO
                                        } else {
                                            Duration::from_secs_f64(total.as_secs_f64() * ratio)
                                        };
                                        player.seek_drag_preview(target);
                                        meta.video_seek_dragging = true;
                                        meta.video_volume_dragging = false;
                                        meta.video_seek_drag_last = Instant::now();
                                        let _ = SetCapture(hwnd);
                                        meta.prepared_bgra.clear();
                                        let _ = InvalidateRect(Some(hwnd), None, false);
                                        return LRESULT(0);
                                    }

                                    if lx >= layout.mute_x0 && lx <= layout.mute_x1 {
                                        player.toggle_mute();
                                        meta.prepared_bgra.clear();
                                        let _ = InvalidateRect(Some(hwnd), None, false);
                                        return LRESULT(0);
                                    }

                                    if lx >= layout.fs_x0 && lx <= layout.fs_x1 {
                                        // Reserved: fullscreen toggle button visualized in control bar.
                                        // Consume click so it doesn't start window drag unexpectedly.
                                        meta.prepared_bgra.clear();
                                        let _ = InvalidateRect(Some(hwnd), None, false);
                                        return LRESULT(0);
                                    }

                                    if lx >= layout.vol_x0 && lx <= layout.vol_x1 {
                                        let vol_w = (layout.vol_x1 - layout.vol_x0).max(1);
                                        let ratio = ((lx - layout.vol_x0) as f64 / vol_w as f64).clamp(0.0, 1.0);
                                        player.set_volume(ratio as f32);
                                        meta.video_volume_dragging = true;
                                        meta.video_seek_dragging = false;
                                        let _ = SetCapture(hwnd);
                                        meta.prepared_bgra.clear();
                                        let _ = InvalidateRect(Some(hwnd), None, false);
                                        return LRESULT(0);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let edge;
            let mut parent_frame_hwnd: Option<HWND> = None;
            {
                let map = match window_meta().lock() {
                    Ok(m) => m,
                    Err(_) => return LRESULT(0),
                };
                let Some(meta) = map.get(&(hwnd.0 as isize)) else {
                    return LRESULT(0);
                };
                let own_edge = detect_edge(hwnd, cursor);

                if own_edge.is_some() {
                    edge = own_edge;
                } else if let Some(gid) = meta.group_id
                    && meta.group_frame_for.is_none()
                {
                    // Child sticker: check if cursor is at the parent group frame's edge.
                    if let Ok(bf_map) = group_frame_hwnds().lock() {
                        if let Some(frame_key) = bf_map.get(&gid).copied() {
                            let frame_hwnd = HWND(frame_key as *mut _);
                            let frame_edge = detect_edge(frame_hwnd, cursor);
                            if frame_edge.is_some() {
                                edge = frame_edge;
                                parent_frame_hwnd = Some(frame_hwnd);
                            } else {
                                edge = None;
                            }
                        } else {
                            edge = None;
                        }
                    } else {
                        edge = None;
                    }
                } else {
                    edge = None;
                }
            }

            // Phase 4: if rotate_scale or zoom_in_window is bound to
            // LButton+modifiers, dispatch that before any of the LButton
            // drag-style defaults.
            if try_start_button_rotate_scale(hwnd, "LButton", ctrl, shift, cursor) {
                return LRESULT(0);
            }

            if action_combo_matches_btn(ACTION_DRAG_ZOOM, "LButton", ctrl, shift) && edge.is_none() {
                // Drag-zoom mode: keep focus fixed at press origin.
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        meta.dragging = true;
                        meta.drag_start = cursor;
                        meta.drag_edge = None;
                        meta.drag_pan_in_window = false;
                        meta.drag_zooming = true;
                        meta.drag_zoom_in_window = false;
                        meta.drag_rotate_in_window = false;
                        meta.drag_zoom_focus = cursor;
                        meta.pending_click = false;
                        meta.pending_click_ctrl = ctrl;
                        meta.pending_click_shift = shift;
                        meta.drag_moved = false;
                    }
                }
                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }

            if action_combo_matches_btn(ACTION_DRAG_ZOOM_IN_WINDOW, "LButton", ctrl, shift)
                && edge.is_none()
            {
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        meta.dragging = true;
                        meta.drag_start = cursor;
                        meta.drag_edge = None;
                        meta.drag_pan_in_window = false;
                        meta.drag_zooming = false;
                        meta.drag_zoom_in_window = true;
                        meta.drag_rotate_in_window = false;
                        meta.drag_zoom_focus = cursor;
                        meta.pending_click = false;
                        meta.pending_click_ctrl = ctrl;
                        meta.pending_click_shift = shift;
                        meta.drag_moved = false;
                    }
                }
                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }

            if action_combo_matches_btn(ACTION_DRAG_ROTATE_IN_WINDOW, "LButton", ctrl, shift)
                && edge.is_none()
            {
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        meta.dragging = true;
                        meta.drag_start = cursor;
                        meta.drag_edge = None;
                        meta.drag_pan_in_window = false;
                        meta.drag_zooming = false;
                        meta.drag_zoom_in_window = false;
                        meta.drag_rotate_in_window = true;
                        meta.pending_click = false;
                        meta.pending_click_ctrl = ctrl;
                        meta.pending_click_shift = shift;
                        meta.drag_moved = false;
                    }
                }
                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }

            if action_combo_matches(ACTION_BOX_SELECT, ctrl, shift) && edge.is_none() {
                // Ctrl + left drag = box select
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        meta.box_selecting = true;
                        meta.box_start = cursor;
                        meta.dragging = false;
                        meta.pending_click = false;
                        meta.pending_click_ctrl = ctrl;
                        meta.pending_click_shift = shift;
                        meta.drag_moved = false;
                    }
                }
                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }

            if let Some(e) = edge {
                // Start edge drag. If forwarding from a child to the parent
                // group frame, record the frame sticker_id in proxy_edge_for
                // so that edge events target the frame.
                let deform = action_combo_matches_btn(ACTION_EDGE_RESIZE_DEFORM, "LButton", ctrl, shift)
                    && !action_combo_matches_btn(ACTION_EDGE_RESIZE_ASPECT, "LButton", ctrl, shift);
                let proxy_id: Option<StickerId> = if let Some(frame_hwnd) = parent_frame_hwnd {
                    if let Ok(map) = window_meta().lock() {
                        map.get(&(frame_hwnd.0 as isize)).map(|m| m.sticker_id)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        meta.dragging = true;
                        meta.drag_start = cursor;
                        meta.drag_edge = Some(e);
                        meta.drag_right_button = false;
                        meta.drag_preserve_aspect = false;
                        meta.deform_render = deform;
                        meta.pending_click = false;
                        meta.drag_moved = false;
                        meta.proxy_edge_for = proxy_id;
                        meta.drag_zooming = false;
                        meta.drag_zoom_in_window = false;
                        meta.drag_rotate_in_window = false;
                        meta.drag_hover_anchor = Some(cursor);
                    }
                }
                let _ = SetCapture(hwnd);
            } else {
                // Start move drag (or pan-in-window if Shift held).
                let pan = action_combo_matches_btn(ACTION_PAN_IN_WINDOW, "LButton", ctrl, shift);
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        meta.dragging = true;
                        meta.drag_start = cursor;
                        meta.drag_edge = None;
                        meta.drag_right_button = false;
                        meta.drag_preserve_aspect = false;
                        meta.drag_pan_in_window = pan;
                        meta.drag_zooming = false;
                        meta.drag_zoom_in_window = false;
                        meta.drag_rotate_in_window = false;
                        // Only propagate click for plain move (not pan)
                        meta.pending_click = !pan;
                        meta.pending_click_ctrl = ctrl;
                        meta.pending_click_shift = shift;
                        meta.drag_moved = false;
                        meta.drag_hover_anchor = Some(cursor);
                    }
                }
                let _ = SetCapture(hwnd);
                let _ = SetTimer(Some(hwnd), DRAG_PREVIEW_TIMER_ID, DRAG_PREVIEW_TICK_MS, None);
            }

            // Phase 4: arm generic long-press if any long-press-eligible action
            // is bound to LButtonLong with the current modifiers. Long-press
            // fires only if the pointer hasn't moved (drag_moved == false) by
            // the time the threshold elapses.
            if any_longpress_action_matches("LButton", ctrl, shift) {
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        meta.rclick_press_time = Some(Instant::now());
                        meta.rclick_shift = shift;
                        meta.rclick_ctrl = ctrl;
                        meta.rclick_longpress_fired = false;
                        meta.longpress_button = Some("LButton");
                    }
                }
                let _ = SetTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID, RCLICK_LONGPRESS_TICK_MS, None);
            }

            LRESULT(0)
        }

        WM_MBUTTONDOWN => {
            // Suppress synthetic mouse messages generated by touch input.
            if is_touch_or_pen_generated() {
                return LRESULT(0);
            }
            // Track sticker interaction for internal-hotkey focus.
            crate::windows_platform::mark_sticker_focused();

            let ctrl  = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;

            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            // Phase 4: if any drag-style action is bound to MButton+modifiers,
            // start that drag instead of the default rotate+scale behavior.
            let edge_present = detect_edge(hwnd, cursor).is_some();
            if try_start_button_drag(hwnd, "MButton", ctrl, shift, cursor, edge_present) {
                return LRESULT(0);
            }

            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return LRESULT(0);
            }

            let cx = (rect.left + rect.right) as f32 * 0.5;
            let cy = (rect.top + rect.bottom) as f32 * 0.5;
            let angle = (cursor.y as f32 - cy).atan2(cursor.x as f32 - cx);
            let radius = ((cursor.x as f32 - cx).powi(2) + (cursor.y as f32 - cy).powi(2))
                .sqrt()
                .max(1.0);

            // Shift+MButton = zoom-in-window mode; otherwise rotate+scale mode
            let is_zoom_fixed = action_combo_matches_btn(ACTION_ZOOM_IN_WINDOW, "MButton", ctrl, shift);

            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    meta.middle_rotating = true;
                    meta.mid_zoom_fixed_window = is_zoom_fixed;
                    meta.middle_moved = false;
                    meta.rotate_last_angle = angle;
                    meta.rotate_last_radius = radius;
                    meta.rotate_ref_w = (rect.right - rect.left).max(1);
                    meta.rotate_ref_h = (rect.bottom - rect.top).max(1);
                    meta.pending_click = false;
                    meta.dragging = false;
                    meta.drag_edge = None;
                }
            }

            let _ = SetCapture(hwnd);

            // Phase 4: arm generic long-press if any long-press-eligible action
            // is bound to MButtonLong with the current modifiers.
            if any_longpress_action_matches("MButton", ctrl, shift) {
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        meta.rclick_press_time = Some(Instant::now());
                        meta.rclick_shift = shift;
                        meta.rclick_ctrl = ctrl;
                        meta.rclick_longpress_fired = false;
                        meta.longpress_button = Some("MButton");
                    }
                }
                let _ = SetTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID, RCLICK_LONGPRESS_TICK_MS, None);
            }

            LRESULT(0)
        }

        WM_MOUSEMOVE => {
            // Suppress synthetic mouse messages generated by touch input.
            if is_touch_or_pen_generated() {
                return LRESULT(0);
            }
            let mut screen_cursor = POINT::default();
            let _ = GetCursorPos(&mut screen_cursor);

            let mut video_ui_repaint = false;
            let mut video_ui_consumed = false;
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    if let RenderContent::Video { player, .. } = &mut meta.content {
                        let mut wr = RECT::default();
                        if GetWindowRect(hwnd, &mut wr).is_ok() {
                            let w = (wr.right - wr.left).max(1);
                            let h = (wr.bottom - wr.top).max(1);
                            let lx = screen_cursor.x - wr.left;
                            let ly = screen_cursor.y - wr.top;
                            let in_window = lx >= 0 && ly >= 0 && lx < w && ly < h;
                            if in_window {
                                if !meta.video_controls_visible {
                                    meta.video_controls_visible = true;
                                    video_ui_repaint = true;
                                }
                                meta.video_controls_until = Instant::now() + Duration::from_millis(VIDEO_CONTROL_HIDE_DELAY_MS);
                            }

                            if let Some(layout) = calc_video_control_layout(w, h) {
                                if meta.video_seek_dragging {
                                    let bar_w = (layout.progress_x1 - layout.progress_x0).max(1);
                                    let ratio = ((lx - layout.progress_x0) as f64 / bar_w as f64).clamp(0.0, 1.0);
                                    let total = player.duration();
                                    let target = if total.is_zero() {
                                        Duration::ZERO
                                    } else {
                                        Duration::from_secs_f64(total.as_secs_f64() * ratio)
                                    };
                                    if Instant::now().duration_since(meta.video_seek_drag_last)
                                        >= Duration::from_millis(VIDEO_SEEK_DRAG_DEBOUNCE_MS)
                                    {
                                        player.seek_drag_preview(target);
                                        meta.video_seek_drag_last = Instant::now();
                                    }
                                    meta.prepared_bgra.clear();
                                    video_ui_repaint = true;
                                    video_ui_consumed = true;
                                } else if meta.video_volume_dragging {
                                    let vol_w = (layout.vol_x1 - layout.vol_x0).max(1);
                                    let ratio = ((lx - layout.vol_x0) as f64 / vol_w as f64).clamp(0.0, 1.0);
                                    player.set_volume_no_sync(ratio as f32);
                                    meta.prepared_bgra.clear();
                                    video_ui_repaint = true;
                                    video_ui_consumed = true;
                                }
                            }
                        }
                    }
                }
            }

            if video_ui_repaint {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            if video_ui_consumed {
                return LRESULT(0);
            }

            let mut drag_probe: Option<(StickerId, bool, Option<crate::sticker_core::GroupId>)> = None;

            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    if meta.dragging {
                        if let Some(edge) = meta.drag_edge {
                            let dx = (screen_cursor.x - meta.drag_start.x) as f32;
                            let dy = (screen_cursor.y - meta.drag_start.y) as f32;
                            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                            let preserve_aspect = action_combo_matches_btn(ACTION_EDGE_RESIZE_ASPECT, "LButton", ctrl, shift)
                                && !action_combo_matches_btn(ACTION_EDGE_RESIZE_DEFORM, "LButton", ctrl, shift);
                            // Update deform flag live so rendering tracks modifier changes
                            if !meta.drag_right_button {
                                let deform_by_binding = action_combo_matches_btn(ACTION_EDGE_RESIZE_DEFORM, "LButton", ctrl, shift)
                                    && !action_combo_matches_btn(ACTION_EDGE_RESIZE_ASPECT, "LButton", ctrl, shift);
                                meta.deform_render = deform_by_binding;
                            }

                            if dx.abs() > 0.5 || dy.abs() > 0.5 {
                                meta.drag_moved = true;
                                meta.pending_click = false;
                                meta.interactive_until =
                                    Instant::now() + Duration::from_millis(ZOOM_SETTLE_MS);
                            }

                            let event_id = meta.proxy_edge_for.unwrap_or(meta.sticker_id);

                            if meta.drag_right_button {
                                push_event(ViewEvent::EdgeCrop {
                                    id: event_id,
                                    edge,
                                    dx,
                                    dy,
                                });
                            } else if action_combo_matches_btn(ACTION_EDGE_CROP, "LButton", ctrl, shift) {
                                // Shift+edge: crop the border (change window range,
                                // keep image visual size).
                                push_event(ViewEvent::EdgeCrop {
                                    id: event_id,
                                    edge,
                                    dx,
                                    dy,
                                });
                            } else {
                                push_event(ViewEvent::EdgeResize {
                                    id: event_id,
                                    edge,
                                    dx,
                                    dy,
                                    preserve_aspect,
                                });
                            }

                            meta.drag_start = screen_cursor;
                        } else {
                            let dx = (screen_cursor.x - meta.drag_start.x) as f32;
                            let dy = (screen_cursor.y - meta.drag_start.y) as f32;
                            if meta.drag_zooming {
                                if dx.abs() > f32::EPSILON || dy.abs() > f32::EPSILON {
                                    if dx.abs() > 0.5 || dy.abs() > 0.5 {
                                        meta.drag_moved = true;
                                        meta.pending_click = false;
                                        meta.interactive_until =
                                            Instant::now() + Duration::from_millis(ZOOM_SETTLE_MS);
                                    }
                                    // Vertical drag controls zoom; keep initial press point as focus.
                                    let factor = (1.0 - dy * 0.01).clamp(0.2, 5.0);
                                    if (factor - 1.0).abs() > 0.001 {
                                        push_event(ViewEvent::StickerScaled {
                                            id: meta.sticker_id,
                                            factor,
                                            focus: Vec2 {
                                                x: meta.drag_zoom_focus.x as f32,
                                                y: meta.drag_zoom_focus.y as f32,
                                            },
                                        });
                                    }
                                    meta.drag_start = screen_cursor;
                                }
                            } else if meta.drag_zoom_in_window {
                                if dx.abs() > f32::EPSILON || dy.abs() > f32::EPSILON {
                                    if dx.abs() > 0.5 || dy.abs() > 0.5 {
                                        meta.drag_moved = true;
                                        meta.pending_click = false;
                                        meta.interactive_until =
                                            Instant::now() + Duration::from_millis(ZOOM_SETTLE_MS);
                                    }
                                    let factor = (1.0 - dy * 0.01).clamp(0.2, 5.0);
                                    if (factor - 1.0).abs() > 0.001 {
                                        push_event(ViewEvent::StickerZoomInWindow {
                                            id: meta.sticker_id,
                                            factor,
                                            focus: Vec2 {
                                                x: meta.drag_zoom_focus.x as f32,
                                                y: meta.drag_zoom_focus.y as f32,
                                            },
                                        });
                                    }
                                    meta.drag_start = screen_cursor;
                                }
                            } else if meta.drag_rotate_in_window {
                                if dx.abs() > f32::EPSILON || dy.abs() > f32::EPSILON {
                                    if dx.abs() > 0.5 || dy.abs() > 0.5 {
                                        meta.drag_moved = true;
                                        meta.pending_click = false;
                                        meta.interactive_until =
                                            Instant::now() + Duration::from_millis(ZOOM_SETTLE_MS);
                                    }

                                    let mut wr = RECT::default();
                                    if GetWindowRect(hwnd, &mut wr).is_ok() {
                                        let cx = (wr.left + wr.right) as f32 * 0.5;
                                        let cy = (wr.top + wr.bottom) as f32 * 0.5;

                                        let prev_angle = (meta.drag_start.y as f32 - cy)
                                            .atan2(meta.drag_start.x as f32 - cx);
                                        let next_angle = (screen_cursor.y as f32 - cy)
                                            .atan2(screen_cursor.x as f32 - cx);

                                        let mut delta = next_angle - prev_angle;
                                        while delta > std::f32::consts::PI {
                                            delta -= std::f32::consts::TAU;
                                        }
                                        while delta < -std::f32::consts::PI {
                                            delta += std::f32::consts::TAU;
                                        }

                                        let delta_deg = delta.to_degrees().round() as i32;
                                        if delta_deg != 0 {
                                            push_event(ViewEvent::StickerRotatedInWindow {
                                                id: meta.sticker_id,
                                                delta_deg,
                                            });
                                        }
                                    }

                                    meta.drag_start = screen_cursor;
                                }
                            } else if dx.abs() > f32::EPSILON || dy.abs() > f32::EPSILON {
                                if dx.abs() > 0.5 || dy.abs() > 0.5 {
                                    meta.drag_moved = true;
                                    meta.pending_click = false;
                                    meta.interactive_until =
                                        Instant::now() + Duration::from_millis(ZOOM_SETTLE_MS);
                                }
                                if meta.drag_pan_in_window {
                                    push_event(ViewEvent::StickerPanInWindow {
                                        id: meta.sticker_id,
                                        dx,
                                        dy,
                                    });
                                } else {
                                    push_event(ViewEvent::StickerMoved {
                                        id: meta.sticker_id,
                                        dx,
                                        dy,
                                    });
                                }
                                meta.drag_start = screen_cursor;
                            }

                            if !meta.drag_zooming && !meta.drag_zoom_in_window && !meta.drag_rotate_in_window {
                                drag_probe = Some((
                                    meta.sticker_id,
                                    meta.drag_moved,
                                    meta.group_id,
                                ));
                            }
                        }
                    } else if meta.middle_rotating {
                        let mut rect = RECT::default();
                        if GetWindowRect(hwnd, &mut rect).is_ok() {
                            let cx = (rect.left + rect.right) as f32 * 0.5;
                            let cy = (rect.top + rect.bottom) as f32 * 0.5;
                            let radius = ((screen_cursor.x as f32 - cx).powi(2)
                                + (screen_cursor.y as f32 - cy).powi(2))
                            .sqrt()
                            .max(1.0);

                            if meta.mid_zoom_fixed_window {
                                // Shift+MButton: zoom image inside fixed window using radius change
                                let ratio = (radius / meta.rotate_last_radius).clamp(0.5, 2.0);
                                if (ratio - 1.0).abs() > 0.02 {
                                    push_event(ViewEvent::StickerZoomInWindow {
                                        id: meta.sticker_id,
                                        factor: ratio,
                                        focus: Vec2 { x: screen_cursor.x as f32, y: screen_cursor.y as f32 },
                                    });
                                    meta.middle_moved = true;
                                    meta.rotate_last_radius = radius;
                                    meta.interactive_until =
                                        Instant::now() + Duration::from_millis(ZOOM_SETTLE_MS);
                                }
                            } else {
                                // Normal MButton: rotate + scale
                                let next_angle = (screen_cursor.y as f32 - cy)
                                    .atan2(screen_cursor.x as f32 - cx);
                                let mut delta = next_angle - meta.rotate_last_angle;
                                while delta > std::f32::consts::PI  { delta -= std::f32::consts::TAU; }
                                while delta < -std::f32::consts::PI { delta += std::f32::consts::TAU; }
                                let delta_deg = delta.to_degrees().round() as i32;
                                if delta_deg != 0 {
                                    push_event(ViewEvent::StickerRotated {
                                        id: meta.sticker_id,
                                        delta_deg,
                                    });
                                    meta.middle_moved = true;
                                    meta.rotate_last_angle = next_angle;
                                    meta.interactive_until =
                                        Instant::now() + Duration::from_millis(ZOOM_SETTLE_MS);
                                }
                                let ratio = (radius / meta.rotate_last_radius).clamp(0.5, 2.0);
                                if (ratio - 1.0).abs() > 0.02 {
                                    push_event(ViewEvent::StickerScaled {
                                        id: meta.sticker_id,
                                        factor: ratio,
                                        focus: Vec2 { x: cx, y: cy },
                                    });
                                    meta.middle_moved = true;
                                    meta.rotate_last_radius = radius;
                                    meta.interactive_until =
                                        Instant::now() + Duration::from_millis(ZOOM_SETTLE_MS);
                                }
                            }
                        }
                    } else if meta.box_selecting {
                        // Track movement to distinguish click from drag.
                        let bx = (screen_cursor.x - meta.box_start.x).abs();
                        let by = (screen_cursor.y - meta.box_start.y).abs();
                        if bx > 2 || by > 2 {
                            meta.drag_moved = true;
                            // Render the box selection overlay while dragging.
                            show_box_select_overlay(meta.box_start, screen_cursor);
                            // Real-time selection update.
                            let rect = Rect {
                                x: meta.box_start.x.min(screen_cursor.x) as f32,
                                y: meta.box_start.y.min(screen_cursor.y) as f32,
                                w: (meta.box_start.x - screen_cursor.x).unsigned_abs() as f32,
                                h: (meta.box_start.y - screen_cursor.y).unsigned_abs() as f32,
                            };
                            push_event(ViewEvent::BoxSelectUpdated {
                                rect,
                                source_id: meta.sticker_id,
                                additive: meta.pending_click_ctrl,
                            });
                        }
                    }
                }
            }

            if let Some((sticker_id, drag_moved, group_id)) = drag_probe {
                if drag_moved {
                    update_drag_hold_preview(sticker_id, screen_cursor, group_id);
                }
            }

            LRESULT(0)
        }

        WM_LBUTTONUP => {
            // Suppress synthetic mouse messages generated by touch input.
            if is_touch_or_pen_generated() {
                return LRESULT(0);
            }
            // Phase 4: if a non-default action (rotate_scale / drag_zoom_*
            // bound to LButton) was the source of the active state, release
            // it cleanly here.
            if try_release_phase4_button(hwnd, "LButton") {
                return LRESULT(0);
            }
            // Phase 4: handle generic long-press for LButton.
            let mut consume_for_longpress = false;
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    if meta.longpress_button == Some("LButton") {
                        let _ = KillTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID);
                        if meta.rclick_longpress_fired {
                            consume_for_longpress = true;
                            meta.pending_click = false;
                        }
                        meta.rclick_press_time = None;
                        meta.rclick_longpress_fired = false;
                        meta.longpress_button = None;
                    }
                }
            }
            if consume_for_longpress {
                let _ = ReleaseCapture();
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        meta.dragging = false;
                        meta.drag_edge = None;
                    }
                }
                return LRESULT(0);
            }
            // Video seek/volume drag release: collect state inside the lock,
            // then perform ReleaseCapture / audio sync OUTSIDE the lock.
            // ReleaseCapture() sends WM_CAPTURECHANGED synchronously to the
            // same wndproc, and that handler also locks window_meta() — calling
            // ReleaseCapture while holding window_meta causes a self-deadlock
            // because std::sync::Mutex (SRWLock) is not reentrant.
            // Collect drag-end info inside the lock, compute the final seek
            // target from the cursor position so we can issue a definitive
            // seek *outside* the lock (avoids the self-deadlock via
            // ReleaseCapture → WM_CAPTURECHANGED → window_meta).
            let drag_end_action: Option<(bool, Option<super::media::video_player::VideoPlayer>, Option<Duration>)> = {
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        if meta.video_seek_dragging || meta.video_volume_dragging {
                            let was_seek = meta.video_seek_dragging;
                            let mut final_seek_target: Option<Duration> = None;
                            let player_clone = if let RenderContent::Video { player, .. } = &meta.content {
                                // Compute the final seek position from the
                                // current cursor so the worker decodes at the
                                // exact position the user released the slider.
                                if was_seek {
                                    let mut wr = RECT::default();
                                    if GetWindowRect(hwnd, &mut wr).is_ok() {
                                        let w = (wr.right - wr.left).max(1);
                                        let h = (wr.bottom - wr.top).max(1);
                                        let mut cursor = POINT::default();
                                        let _ = GetCursorPos(&mut cursor);
                                        let lx = cursor.x - wr.left;
                                        if let Some(layout) = calc_video_control_layout(w, h) {
                                            let bar_w = (layout.progress_x1 - layout.progress_x0).max(1);
                                            let ratio = ((lx - layout.progress_x0) as f64 / bar_w as f64).clamp(0.0, 1.0);
                                            let total = player.duration();
                                            final_seek_target = Some(if total.is_zero() {
                                                Duration::ZERO
                                            } else {
                                                Duration::from_secs_f64(total.as_secs_f64() * ratio)
                                            });
                                        }
                                    }
                                }
                                Some(player.clone())
                            } else {
                                None
                            };
                            meta.video_seek_dragging = false;
                            meta.video_volume_dragging = false;
                            meta.prepared_bgra.clear();
                            Some((was_seek, player_clone, final_seek_target))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            }; // window_meta lock dropped here

            if let Some((was_seek, player_opt, final_target)) = drag_end_action {
                let _ = ReleaseCapture();
                let _ = InvalidateRect(Some(hwnd), None, false);
                if let Some(player) = player_opt {
                    if was_seek {
                        if let Some(target) = final_target {
                            // Issue a definitive seek to the exact slider
                            // position where the user released the mouse.
                            // This restarts ffmpeg so the worker decodes
                            // a frame at the correct position.
                            player.seek_drag_end(target);
                        } else {
                            // Layout too small to compute target — just
                            // clear the dragging flag and resync audio.
                            player.finish_drag();
                        }
                    } else {
                        // Volume drag finished — restart audio with the final volume.
                        // During drag we used set_volume_no_sync to avoid spawning
                        // ffplay on every mouse move; now trigger the full sync once.
                        let vol = player.volume();
                        player.set_volume(vol);
                    }
                }
                return LRESULT(0);
            }

            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    if meta.box_selecting {
                        // Box select release — only handle box select, skip all other drag logic.
                        let was_dragged = meta.drag_moved;
                        let sid = meta.sticker_id;
                        let ctrl = meta.pending_click_ctrl;
                        let shift = meta.pending_click_shift;
                        meta.box_selecting = false;
                        meta.drag_moved = false;
                        meta.pending_click = false;

                        if was_dragged {
                            let mut end = POINT::default();
                            let _ = GetCursorPos(&mut end);
                            let rect = Rect {
                                x: meta.box_start.x.min(end.x) as f32,
                                y: meta.box_start.y.min(end.y) as f32,
                                w: (meta.box_start.x - end.x).unsigned_abs() as f32,
                                h: (meta.box_start.y - end.y).unsigned_abs() as f32,
                            };
                            push_event(ViewEvent::BoxSelectCompleted {
                                rect,
                                source_id: sid,
                                additive: ctrl,
                            });
                        } else {
                            // Ctrl+click without drag: toggle selection
                            push_event(ViewEvent::StickerClicked {
                                id: sid,
                                ctrl,
                                shift,
                            });
                        }
                    } else {
                        // Normal (non box-select) release.
                        // Save edge/pan state before clearing so we can identify the drag type.
                        let was_edge_drag = meta.drag_edge.is_some();
                        let was_pan_in_window = meta.drag_pan_in_window;
                        let was_drag_zoom = meta.drag_zooming;
                        let was_drag_zoom_in_window = meta.drag_zoom_in_window;
                        let was_drag_rotate_in_window = meta.drag_rotate_in_window;

                        meta.dragging = false;
                        meta.drag_edge = None;
                        meta.drag_preserve_aspect = false;
                        meta.deform_render = false;
                        meta.drag_pan_in_window = false;
                        meta.drag_zooming = false;
                        meta.drag_zoom_in_window = false;
                        meta.drag_rotate_in_window = false;
                        meta.proxy_edge_for = None;

                        if meta.pending_click && !meta.drag_moved {
                            let sid = meta.sticker_id;
                            let click_ctrl = meta.pending_click_ctrl;
                            let click_shift = meta.pending_click_shift;
                            let now = Instant::now();
                            let is_double_click = meta.last_lclick_time
                                .map(|t| now.duration_since(t) < Duration::from_millis(400))
                                .unwrap_or(false)
                                && meta.last_lclick_id == Some(sid);

                            if is_double_click {
                                // Check if this is a text sticker — emit DoubleClickText.
                                let is_text = matches!(&meta.content, RenderContent::Label { text } if !text.is_empty());
                                let mut handled = false;
                                if is_text {
                                    let text_content = match &meta.content {
                                        RenderContent::Label { text } => text.clone(),
                                        _ => String::new(),
                                    };
                                    let mut wr = RECT::default();
                                    let _ = GetWindowRect(hwnd, &mut wr);
                                    push_event(ViewEvent::DoubleClickText {
                                        id: sid,
                                        screen_rect: crate::sticker_core::Rect {
                                            x: wr.left as f32,
                                            y: wr.top as f32,
                                            w: (wr.right - wr.left) as f32,
                                            h: (wr.bottom - wr.top) as f32,
                                        },
                                        current_text: text_content,
                                    });
                                    handled = true;
                                } else {
                                    if thumbnail_toggle_click_matches(
                                        "LButton",
                                        click_ctrl,
                                        click_shift,
                                        true,
                                    ) {
                                        let thumb_size = thumbnail_capture_size() as f32;
                                        let mut screen_cursor = POINT::default();
                                        let _ = GetCursorPos(&mut screen_cursor);
                                        let mut wr = RECT::default();
                                        let _ = GetWindowRect(hwnd, &mut wr);
                                        // Cursor position relative to the sticker window.
                                        let rel_x = screen_cursor.x as f32 - wr.left as f32;
                                        let rel_y = screen_cursor.y as f32 - wr.top as f32;
                                        // Clamp so the rect stays within the sticker bounds.
                                        let half = thumb_size / 2.0;
                                        let cx = rel_x.clamp(half, (wr.right - wr.left) as f32 - half);
                                        let cy = rel_y.clamp(half, (wr.bottom - wr.top) as f32 - half);
                                        push_event(ViewEvent::DoubleClickThumbnail {
                                            id: sid,
                                            rect: crate::sticker_core::Rect {
                                                x: cx - half,
                                                y: cy - half,
                                                w: thumb_size,
                                                h: thumb_size,
                                            },
                                        });
                                        handled = true;
                                    }
                                }

                                if !handled {
                                    handled = dispatch_pointer_click_actions(
                                        sid,
                                        "LButton",
                                        click_ctrl,
                                        click_shift,
                                        true,
                                    );
                                }

                                if !handled {
                                    push_event(ViewEvent::StickerClicked {
                                        id: sid,
                                        ctrl: click_ctrl,
                                        shift: click_shift,
                                    });
                                }
                                meta.last_lclick_time = None;
                                meta.last_lclick_id = None;
                            } else {
                                meta.last_lclick_time = Some(now);
                                meta.last_lclick_id = Some(sid);

                                let mut handled = false;
                                if !matches!(&meta.content, RenderContent::Label { text } if !text.is_empty())
                                    && thumbnail_toggle_click_matches(
                                        "LButton",
                                        click_ctrl,
                                        click_shift,
                                        false,
                                    )
                                {
                                    let thumb_size = thumbnail_capture_size() as f32;
                                    let mut screen_cursor = POINT::default();
                                    let _ = GetCursorPos(&mut screen_cursor);
                                    let mut wr = RECT::default();
                                    let _ = GetWindowRect(hwnd, &mut wr);
                                    let rel_x = screen_cursor.x as f32 - wr.left as f32;
                                    let rel_y = screen_cursor.y as f32 - wr.top as f32;
                                    let half = thumb_size / 2.0;
                                    let cx = rel_x.clamp(half, (wr.right - wr.left) as f32 - half);
                                    let cy = rel_y.clamp(half, (wr.bottom - wr.top) as f32 - half);
                                    push_event(ViewEvent::DoubleClickThumbnail {
                                        id: sid,
                                        rect: crate::sticker_core::Rect {
                                            x: cx - half,
                                            y: cy - half,
                                            w: thumb_size,
                                            h: thumb_size,
                                        },
                                    });
                                    handled = true;
                                }

                                if !handled {
                                    handled = dispatch_pointer_click_actions(
                                        sid,
                                        "LButton",
                                        click_ctrl,
                                        click_shift,
                                        false,
                                    );
                                }

                                if !handled {
                                    push_event(ViewEvent::StickerClicked {
                                        id: sid,
                                        ctrl: click_ctrl,
                                        shift: click_shift,
                                    });
                                }
                            }
                        }

                        if meta.drag_moved {
                            let was_body_drag = !was_edge_drag
                                && !was_pan_in_window
                                && !was_drag_zoom
                                && !was_drag_zoom_in_window
                                && !was_drag_rotate_in_window;

                            if was_edge_drag {
                                // Edge drag ended — commit undo without refresh.
                                push_event(ViewEvent::DragEnded {
                                    id: meta.sticker_id,
                                });
                            } else if let (Some(target), Some(since)) = (meta.drag_target_board, meta.drag_target_since)
                                && since.elapsed() >= Duration::from_millis(DRAG_HOLD_TO_GROUP_MS)
                            {
                                push_event(ViewEvent::DragToBoard {
                                    sticker_id: meta.sticker_id,
                                    group_id: target,
                                });
                            } else if let Some(since) = meta.drag_out_since
                                && since.elapsed() >= Duration::from_millis(DRAG_HOLD_TO_GROUP_MS)
                            {
                                push_event(ViewEvent::DragOutOfBoard {
                                    sticker_id: meta.sticker_id,
                                });
                            } else if was_body_drag {
                                push_event(ViewEvent::StickerMoveEnded {
                                    id: meta.sticker_id,
                                });
                            }
                        }

                        if was_drag_rotate_in_window {
                            push_event(ViewEvent::StickerRotationEnded {
                                id: meta.sticker_id,
                            });
                        }

                        meta.drag_target_board = None;
                        meta.drag_target_since = None;
                        meta.drag_out_since = None;
                        meta.drag_hover_anchor = None;
                        meta.pending_click = false;
                        meta.drag_moved = false;
                    }
                }
            }
            dismiss_drag_ghost();
            crate::components::mouse_hint::dismiss();
            dismiss_box_select_overlay();
            clear_board_preview_emphasis();
            clear_board_dim();
            let _ = KillTimer(Some(hwnd), DRAG_PREVIEW_TIMER_ID);
            let _ = ReleaseCapture();
            // Re-mark sticker focus so internal hotkeys remain active after
            // box-select / drag interactions (overlay window destruction may
            // have shifted the foreground away from our process).
            crate::windows_platform::mark_sticker_focused();
            LRESULT(0)
        }

        WM_RBUTTONDOWN => {
            // Suppress synthetic mouse messages generated by touch input.
            if is_touch_or_pen_generated() {
                return LRESULT(0);
            }
            // Close any open context menu before starting a new interaction.
            context_menu::close_all();

            // Track sticker interaction for internal-hotkey focus.
            crate::windows_platform::mark_sticker_focused();

            // Check if edge click for crop
            let ctrl  = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            let is_crop = action_combo_matches_btn(ACTION_EDGE_CROP, "RButton", ctrl, shift);

            if is_crop {
                if let Some(edge) = detect_edge(hwnd, cursor) {
                    if let Ok(mut map) = window_meta().lock() {
                        if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                            meta.dragging = true;
                            meta.drag_start = cursor;
                            meta.drag_edge = Some(edge);
                            meta.drag_right_button = true;
                            meta.drag_preserve_aspect = false;
                            meta.deform_render = false;
                            meta.pending_click = false;
                            meta.rclick_press_time = None; // consumed by edge
                        }
                    }
                    let _ = SetCapture(hwnd);
                    return LRESULT(0);
                }
            }

            // Phase 4: if any drag-style or rotate/scale action is bound to
            // RButton+modifiers, dispatch that and return. Long-press preview
            // is the fallback.
            let edge_present = detect_edge(hwnd, cursor).is_some();
            if try_start_button_drag(hwnd, "RButton", ctrl, shift, cursor, edge_present) {
                return LRESULT(0);
            }
            if try_start_button_rotate_scale(hwnd, "RButton", ctrl, shift, cursor) {
                return LRESULT(0);
            }

            // No edge hit — start long-press detection for preview / detail inspect.
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    meta.rclick_press_time = Some(Instant::now());
                    meta.rclick_shift = shift;
                    meta.rclick_ctrl = ctrl;
                    meta.rclick_longpress_fired = false;
                    meta.longpress_button = Some("RButton");
                }
            }
            let _ = SetCapture(hwnd);
            let _ = SetTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID, RCLICK_LONGPRESS_TICK_MS, None);
            LRESULT(0)
        }

        WM_XBUTTONDOWN => {
            // Side mouse buttons (XButton1 / XButton2).
            let ctrl   = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift  = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let xbtn   = (wparam.0 >> 16) & 0xFFFF; // 1 = XButton1, 2 = XButton2
            let btn_str = if xbtn == 1 { "XButton1" } else { "XButton2" };

            // Pointer action: close sticker (same behavior as Delete command path).
            if action_combo_matches_btn(ACTION_CLOSE_STICKER, btn_str, ctrl, shift) {
                let sticker_id = if let Ok(map) = window_meta().lock() {
                    map.get(&(hwnd.0 as isize)).map(|meta| meta.sticker_id)
                } else {
                    None
                };
                if let Some(id) = sticker_id {
                    push_event(ViewEvent::ContextMenuAction {
                        id,
                        action: ContextAction::Delete,
                    });
                    return LRESULT(0);
                }
            }

            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let edge = detect_edge(hwnd, cursor);

            if let Some(e) = edge {
                let deform = action_combo_matches_btn(ACTION_EDGE_RESIZE_DEFORM, btn_str, ctrl, shift)
                    && !action_combo_matches_btn(ACTION_EDGE_RESIZE_ASPECT, btn_str, ctrl, shift);
                if action_combo_matches_btn(ACTION_EDGE_CROP, btn_str, ctrl, shift) {
                    if let Ok(mut map) = window_meta().lock() {
                        if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                            meta.dragging = true;
                            meta.drag_start = cursor;
                            meta.drag_edge = Some(e);
                            meta.drag_right_button = true;
                            meta.deform_render = false;
                            meta.pending_click = false;
                        }
                    }
                    let _ = SetCapture(hwnd);
                    return LRESULT(0);
                } else {
                    if let Ok(mut map) = window_meta().lock() {
                        if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                            meta.dragging = true;
                            meta.drag_start = cursor;
                            meta.drag_edge = Some(e);
                            meta.drag_right_button = false;
                            meta.drag_preserve_aspect = false;
                            meta.deform_render = deform;
                            meta.pending_click = false;
                        }
                    }
                    let _ = SetCapture(hwnd);
                    return LRESULT(0);
                }
            }
            // Phase 4: try drag / rotate-scale dispatch for XButton bindings.
            if try_start_button_drag(hwnd, btn_str, ctrl, shift, cursor, false) {
                return LRESULT(0);
            }
            if try_start_button_rotate_scale(hwnd, btn_str, ctrl, shift, cursor) {
                return LRESULT(0);
            }
            // Phase 4: arm generic long-press for XButton if any binding matches.
            if any_longpress_action_matches(btn_str, ctrl, shift) {
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        meta.rclick_press_time = Some(Instant::now());
                        meta.rclick_shift = shift;
                        meta.rclick_ctrl = ctrl;
                        meta.rclick_longpress_fired = false;
                        meta.longpress_button = Some(if xbtn == 1 { "XButton1" } else { "XButton2" });
                    }
                }
                let _ = SetCapture(hwnd);
                let _ = SetTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID, RCLICK_LONGPRESS_TICK_MS, None);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_XBUTTONUP => {
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let xbtn = (wparam.0 >> 16) & 0xFFFF; // 1 = XButton1, 2 = XButton2
            let btn_str = if xbtn == 1 { "XButton1" } else { "XButton2" };
            // Phase 4: release any state started by this XButton via the
            // generalized down-dispatch.
            if try_release_phase4_button(hwnd, btn_str) {
                return LRESULT(0);
            }
            // Phase 4: handle generic long-press for XButton.
            let mut consume_for_longpress = false;
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    let want = if xbtn == 1 { "XButton1" } else { "XButton2" };
                    if meta.longpress_button == Some(want) {
                        let _ = KillTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID);
                        if meta.rclick_longpress_fired {
                            consume_for_longpress = true;
                        }
                        meta.rclick_press_time = None;
                        meta.rclick_longpress_fired = false;
                        meta.longpress_button = None;
                    }
                }
            }
            if consume_for_longpress {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            let mut xbtn_drag_ended = false;
            let mut click_action: Option<(StickerId, bool)> = None;
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    if meta.dragging {
                        let sid = meta.sticker_id;
                        meta.dragging = false;
                        meta.drag_edge = None;
                        meta.drag_right_button = false;
                        meta.deform_render = false;
                        let _ = KillTimer(Some(hwnd), DRAG_PREVIEW_TIMER_ID);
                        push_event(ViewEvent::DragEnded { id: sid });
                        xbtn_drag_ended = true;
                    } else {
                        let sid = meta.sticker_id;
                        let now = Instant::now();
                        let is_double_click = if xbtn == 1 {
                            meta.last_x1click_time
                                .map(|t| now.duration_since(t) < Duration::from_millis(400))
                                .unwrap_or(false)
                                && meta.last_x1click_id == Some(sid)
                        } else {
                            meta.last_x2click_time
                                .map(|t| now.duration_since(t) < Duration::from_millis(400))
                                .unwrap_or(false)
                                && meta.last_x2click_id == Some(sid)
                        };

                        if xbtn == 1 {
                            if is_double_click {
                                meta.last_x1click_time = None;
                                meta.last_x1click_id = None;
                            } else {
                                meta.last_x1click_time = Some(now);
                                meta.last_x1click_id = Some(sid);
                            }
                        } else if is_double_click {
                            meta.last_x2click_time = None;
                            meta.last_x2click_id = None;
                        } else {
                            meta.last_x2click_time = Some(now);
                            meta.last_x2click_id = Some(sid);
                        }

                        click_action = Some((sid, is_double_click));
                    }
                }
            }
            if xbtn_drag_ended {
                // Clear emphasis OUTSIDE the lock to avoid self-deadlock
                // (clear_board_preview_emphasis also acquires window_meta).
                clear_board_preview_emphasis();
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            if let Some((sid, is_double_click)) = click_action {
                let _ = dispatch_pointer_click_actions(
                    sid,
                    btn_str,
                    ctrl,
                    shift,
                    is_double_click,
                );
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_COMMAND => {
            let cmd_id = wparam.0 & 0xffff;
            let (sticker_id, is_board_frame, in_group) = {
                let map = match window_meta().lock() {
                    Ok(m) => m,
                    Err(_) => return LRESULT(0),
                };
                match map.get(&(hwnd.0 as isize)) {
                    Some(meta) => (meta.sticker_id, meta.group_frame_for.is_some(), meta.group_id.is_some()),
                    None => return LRESULT(0),
                }
            };

            let action = if let Ok(pal) = group_theme_palette().lock() {
                menu_command_to_action(cmd_id, is_board_frame, in_group, &pal)
            } else {
                None
            };

            if let Some(act) = action {
                push_event(ViewEvent::ContextMenuAction {
                    id: sticker_id,
                    action: act,
                });
            }

            LRESULT(0)
        }

        WM_ERASEBKGND => LRESULT(1),

        WM_NCHITTEST => {
            let screen_pt = POINT {
                x: (lparam.0 as i16) as i32,
                y: ((lparam.0 >> 16) as i16) as i32,
            };
            if group_has_child_hit(hwnd, screen_pt) {
                return LRESULT(HTTRANSPARENT as isize);
            }
            if detect_edge(hwnd, screen_pt).is_some() {
                return LRESULT(HTCLIENT as isize);
            }
            if hit_transparent_pixel(hwnd, lparam) {
                return LRESULT(HTTRANSPARENT as isize);
            }
            LRESULT(HTCLIENT as isize)
        }

        WM_MOUSEWHEEL => {
            let delta      = ((wparam.0 >> 16) as i16) as i32;
            let ctrl_down  = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift_down = GetKeyState(VK_SHIFT.0 as i32) < 0;

            if action_combo_matches(ACTION_SCROLL_OPACITY, ctrl_down, shift_down) {
                // Ctrl+scroll (default): opacity
                let change = if delta > 0 { 0.05f32 } else { -0.05 };
                if let Ok(map) = window_meta().lock() {
                    if let Some(meta) = map.get(&(hwnd.0 as isize)) {
                        push_event(ViewEvent::OpacityChanged {
                            id: meta.sticker_id,
                            delta: change,
                        });
                    }
                }
            } else if action_combo_matches(ACTION_SCROLL_ZOOM_IN_WINDOW, ctrl_down, shift_down) {
                // Shift+scroll (default): zoom image inside fixed window
                let factor = if delta > 0 { 1.08f32 } else { 1.0 / 1.08 };
                let mut cursor = POINT::default();
                let _ = GetCursorPos(&mut cursor);
                if let Ok(map) = window_meta().lock() {
                    if let Some(meta) = map.get(&(hwnd.0 as isize)) {
                        if matches!(meta.content, RenderContent::Label { .. }) {
                            // Text stickers: Shift+wheel scales font size, not the sticker.
                            push_event(ViewEvent::TextFontScaled {
                                id: meta.sticker_id,
                                factor,
                            });
                        } else {
                            push_event(ViewEvent::StickerZoomInWindow {
                                id: meta.sticker_id,
                                factor,
                                focus: Vec2 { x: cursor.x as f32, y: cursor.y as f32 },
                            });
                        }
                        // Mark interactive so refine_tick fires high-quality repaint
                    }
                }
            } else if action_combo_matches(ACTION_SCROLL_ZOOM, ctrl_down, shift_down) {
                // Wheel zoom follows ACTION_SCROLL_ZOOM binding (default: None)
                zoom_at_cursor(hwnd, delta);
            }
            LRESULT(0)
        }

        WM_RBUTTONUP => {
            // Suppress synthetic mouse messages generated by touch input.
            if is_touch_or_pen_generated() {
                return LRESULT(0);
            }
            // Phase 4: release any state started by RButton via the
            // generalized down-dispatch.
            if try_release_phase4_button(hwnd, "RButton") {
                return LRESULT(0);
            }
            let _ = KillTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID);

            // First, check if we were doing an edge drag (crop / free resize).
            let mut rbtn_drag_ended = false;
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    if meta.dragging && meta.drag_right_button {
                        let sid = meta.sticker_id;
                        meta.dragging = false;
                        meta.drag_edge = None;
                        meta.drag_right_button = false;
                        meta.drag_preserve_aspect = false;
                        meta.rclick_press_time = None;
                        let _ = KillTimer(Some(hwnd), DRAG_PREVIEW_TIMER_ID);
                        push_event(ViewEvent::DragEnded { id: sid });
                        rbtn_drag_ended = true;
                    }
                }
            }
            if rbtn_drag_ended {
                // Clear emphasis OUTSIDE the lock to avoid self-deadlock
                // (clear_board_preview_emphasis also acquires window_meta).
                clear_board_preview_emphasis();
                let _ = ReleaseCapture();
                return LRESULT(0);
            }

            // Determine whether this was a long press or short click.
            let (sid, longpress_fired, preview_active) = if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    let fired = meta.rclick_longpress_fired;
                    let pa = meta.preview_overlay_active;
                    let sid = meta.sticker_id;
                    meta.rclick_press_time = None;
                    (sid, fired, pa)
                } else {
                    (StickerId(0), false, false)
                }
            } else {
                (StickerId(0), false, false)
            };

            let _ = ReleaseCapture();

            if longpress_fired {
                // Long press was already handled by the timer.
                // Do not auto-dismiss preview here; dismissal is handled by the
                // overlay window's own right-click handler.
                let _ = preview_active;
                return LRESULT(0);
            }

            // Short click → show context menu via system default.
            // We need to synthesize WM_CONTEXTMENU since we captured the mouse.
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let lparam_pos = ((cursor.y as u32) << 16) | (cursor.x as u16 as u32);
            return sticker_wndproc(hwnd, WM_CONTEXTMENU, WPARAM(hwnd.0 as usize), LPARAM(lparam_pos as isize));
        }

        WM_CONTEXTMENU => {
            let (sticker_id, is_board_frame, in_group, always_on_top, current_filters) = if let Ok(map) = window_meta().lock() {
                if let Some(meta) = map.get(&(hwnd.0 as isize)) {
                    (
                        meta.sticker_id,
                        meta.group_frame_for.is_some(),
                        meta.group_id.is_some(),
                        meta.always_on_top,
                        meta.filters.clone(),
                    )
                } else {
                    return LRESULT(0);
                }
            } else {
                return LRESULT(0);
            };

            let palette = if let Ok(pal) = group_theme_palette().lock() {
                pal.clone()
            } else {
                Vec::new()
            };

            let _ = context_menu::show_context_menu(
                sticker_id,
                is_board_frame,
                in_group,
                always_on_top,
                &palette,
                    &current_filters,
            );
            LRESULT(0)
        }

        WM_SETCURSOR => {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            if let Some(edge) = detect_edge(hwnd, cursor)
                && let Some(cursor_id) = edge_cursor_id(edge)
            {
                let cur = LoadCursorW(None, cursor_id).unwrap_or_default();
                let _ = SetCursor(Some(cur));
                return LRESULT(1);
            }
            // Check parent group frame edge for child stickers.
            let parent_frame_key: Option<isize> = (|| {
                let map = window_meta().lock().ok()?;
                let meta = map.get(&(hwnd.0 as isize))?;
                let gid = meta.group_id?;
                if meta.group_frame_for.is_some() { return None; }
                drop(map);
                let bf = group_frame_hwnds().lock().ok()?;
                bf.get(&gid).copied()
            })();
            if let Some(frame_key) = parent_frame_key {
                let frame_hwnd = HWND(frame_key as *mut _);
                if let Some(edge) = detect_edge(frame_hwnd, cursor)
                    && let Some(cursor_id) = edge_cursor_id(edge)
                {
                    let cur = LoadCursorW(None, cursor_id).unwrap_or_default();
                    let _ = SetCursor(Some(cur));
                    return LRESULT(1);
                }
            }
            if !is_transparent_at_screen(hwnd, cursor) {
                let cur = LoadCursorW(None, IDC_SIZEALL).unwrap_or_default();
                let _ = SetCursor(Some(cur));
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_MBUTTONUP => {
            // Suppress synthetic mouse messages generated by touch input.
            if is_touch_or_pen_generated() {
                return LRESULT(0);
            }
            // Phase 4: if MButton initiated a non-default drag-style action,
            // release the state via the generalized helper.
            if try_release_phase4_button(hwnd, "MButton") {
                return LRESULT(0);
            }
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            // Phase 4: handle generic long-press for MButton.
            let mut consume_for_longpress = false;
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    if meta.longpress_button == Some("MButton") {
                        let _ = KillTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID);
                        if meta.rclick_longpress_fired {
                            consume_for_longpress = true;
                            meta.middle_rotating = false;
                        }
                        meta.rclick_press_time = None;
                        meta.rclick_longpress_fired = false;
                        meta.longpress_button = None;
                    }
                }
            }
            if consume_for_longpress {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            let mut ended_id = None;
            let mut click_action: Option<(StickerId, bool)> = None;
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    ended_id = Some(meta.sticker_id);
                    if meta.middle_rotating && !meta.middle_moved {
                        let sid = meta.sticker_id;
                        let now = Instant::now();
                        let is_double_click = meta.last_mclick_time
                            .map(|t| now.duration_since(t) < Duration::from_millis(400))
                            .unwrap_or(false)
                            && meta.last_mclick_id == Some(sid);

                        if is_double_click {
                            meta.last_mclick_time = None;
                            meta.last_mclick_id = None;
                        } else {
                            meta.last_mclick_time = Some(now);
                            meta.last_mclick_id = Some(sid);
                        }
                        click_action = Some((sid, is_double_click));
                    }
                    meta.middle_rotating = false;
                    meta.mid_zoom_fixed_window = false;
                    meta.middle_moved = false;
                    meta.rotate_ref_w = 0;
                    meta.rotate_ref_h = 0;
                    meta.drag_pan_in_window = false;
                    meta.drag_zooming = false;
                    meta.drag_zoom_in_window = false;
                    meta.drag_rotate_in_window = false;
                }
            }
            if let Some(id) = ended_id {
                push_event(ViewEvent::StickerRotationEnded { id });
            }
            if let Some((sid, is_double_click)) = click_action {
                let _ = dispatch_pointer_click_actions(
                    sid,
                    "MButton",
                    ctrl,
                    shift,
                    is_double_click,
                );
            }
            let _ = ReleaseCapture();
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == REFINE_TIMER_ID {
                refine_tick(hwnd);
                return LRESULT(0);
            }
            if wparam.0 == DRAG_PREVIEW_TIMER_ID {
                let mut drag_probe: Option<(StickerId, bool, Option<crate::sticker_core::GroupId>)> = None;
                if let Ok(map) = window_meta().lock()
                    && let Some(meta) = map.get(&(hwnd.0 as isize))
                    && meta.dragging
                    && meta.drag_edge.is_none()
                    && !meta.drag_zooming
                    && !meta.drag_zoom_in_window
                    && !meta.drag_rotate_in_window
                {
                    drag_probe = Some((meta.sticker_id, meta.drag_moved, meta.group_id));
                }

                if let Some((sticker_id, drag_moved, group_id)) = drag_probe
                    && drag_moved
                {
                    let mut cursor = POINT::default();
                    let _ = GetCursorPos(&mut cursor);
                    update_drag_hold_preview(sticker_id, cursor, group_id);
                }
                return LRESULT(0);
            }
            if wparam.0 == RCLICK_LONGPRESS_TIMER_ID {
                // Check whether the button has been held long enough.
                // (id, shift, ctrl, button)
                let mut fire_event: Option<(StickerId, bool, bool, &'static str)> = None;
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        if let Some(press_time) = meta.rclick_press_time {
                            // If the user is actively dragging, suppress long-press.
                            // (Mouse button held down + significant movement = drag,
                            // not a long-press intent.) For MButton, the rotate
                            // gesture sets `middle_moved` instead of `drag_moved`.
                            let moved = meta.drag_moved || meta.middle_moved;
                            if !meta.rclick_longpress_fired
                                && !moved
                                && press_time.elapsed() >= Duration::from_millis(cfg_rclick_longpress_ms())
                            {
                                meta.rclick_longpress_fired = true;
                                let btn = meta.longpress_button.unwrap_or("RButton");
                                fire_event = Some((meta.sticker_id, meta.rclick_shift, meta.rclick_ctrl, btn));
                            }
                        } else {
                            // Button already released; stop polling.
                            let _ = KillTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID);
                        }
                    }
                }
                if let Some((sid, shift, ctrl, btn)) = fire_event {
                    let _ = KillTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID);
                    // Look up which long-press action is bound to this button.
                    if action_combo_matches_btn_long(ACTION_GROUP_ENLARGE, btn, ctrl, shift) {
                        push_event(ViewEvent::GroupEnlargeToggle { id: sid });
                    } else if action_combo_matches_btn_long(ACTION_DETAIL_INSPECT, btn, ctrl, shift) {
                        let mut cursor = POINT::default();
                        let _ = GetCursorPos(&mut cursor);
                        push_event(ViewEvent::DetailInspectToggle {
                            id: sid,
                            focus: Vec2 { x: cursor.x as f32, y: cursor.y as f32 },
                        });
                    } else if action_combo_matches_btn_long(ACTION_PREVIEW_OVERLAY, btn, ctrl, shift) {
                        let mut cursor = POINT::default();
                        let _ = GetCursorPos(&mut cursor);
                        if let Ok(mut map) = window_meta().lock() {
                            if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                                meta.preview_overlay_active = true;
                            }
                        }
                        push_event(ViewEvent::PreviewOverlayShow {
                            id: sid,
                            focus: Vec2 { x: cursor.x as f32, y: cursor.y as f32 },
                        });
                    }
                }
                return LRESULT(0);
            }
            // ── Animated image frame advance ──
            if wparam.0 == ANIM_FRAME_TIMER_ID {
                let mut next_tick_ms: Option<u32> = None;
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        if let RenderContent::AnimatedImage {
                            ref frames,
                            ref mut current_frame_idx,
                            loop_count,
                            ref mut loops_done,
                        } = meta.content
                        {
                            let next = *current_frame_idx + 1;
                            if next < frames.len() {
                                *current_frame_idx = next;
                            } else {
                                // Loop or stop
                                *loops_done += 1;
                                if loop_count == 0 || *loops_done < loop_count {
                                    *current_frame_idx = 0;
                                } else {
                                    // Stop at last frame
                                    let _ = KillTimer(Some(hwnd), ANIM_FRAME_TIMER_ID);
                                    return LRESULT(0);
                                }
                            }
                            // Schedule next tick based on the new frame's duration
                            let dur_ms = frames[*current_frame_idx].duration.as_millis() as u32;
                            next_tick_ms = Some(dur_ms.max(10));
                            // Force re-render
                            meta.prepared_bgra.clear();
                        }
                    }
                }
                if let Some(ms) = next_tick_ms {
                    let _ = KillTimer(Some(hwnd), ANIM_FRAME_TIMER_ID);
                    let _ = SetTimer(Some(hwnd), ANIM_FRAME_TIMER_ID, ms, None);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            // ── Video frame advance ──
            if wparam.0 == VIDEO_FRAME_TIMER_ID {
                let mut should_repaint = false;
                if let Ok(mut map) = window_meta().lock() {
                    if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                        if let RenderContent::Video {
                            ref player,
                            ref mut cached_frame,
                            ref mut frame_version,
                        } = meta.content
                        {
                            if let Some((next_ver, frame)) = player.take_latest_frame_after(*frame_version) {
                                *cached_frame = Some(frame);
                                *frame_version = next_ver;
                                meta.prepared_bgra.clear();
                                should_repaint = true;
                            }

                            if meta.video_controls_visible
                                && !meta.video_seek_dragging
                                && !meta.video_volume_dragging
                                && Instant::now() > meta.video_controls_until
                            {
                                meta.video_controls_visible = false;
                                meta.prepared_bgra.clear();
                                should_repaint = true;
                            }
                        }
                    }
                }
                if should_repaint {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            // ── Touch inertia tick ──
            if wparam.0 == touch::TOUCH_INERTIA_TIMER_ID {
                touch::tick_inertia(hwnd);
                return LRESULT(0);
            }
            // ── Touch long-tap polling ──
            if wparam.0 == touch::TOUCH_LONGPRESS_TIMER_ID {
                touch::tick_long_tap(hwnd);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            repaint_current(hwnd);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }

        WM_DROPFILES => {
            handle_drop_files(hwnd, wparam);
            LRESULT(0)
        }

        WM_CAPTURECHANGED => {
            // Capture was taken away (e.g. Alt+Tab, ShowWindow(SW_HIDE), etc.).
            // Reset all drag/box-select state so stale flags never bleed into
            // the next interaction on this window.
            let mut video_player_to_fix: Option<super::media::video_player::VideoPlayer> = None;
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(hwnd.0 as isize)) {
                    // If a video seek/volume drag was in progress, clear it
                    // and schedule a finish_drag so the worker resumes
                    // normally (dragging flag cleared, audio re-synced).
                    if meta.video_seek_dragging || meta.video_volume_dragging {
                        if let RenderContent::Video { player, .. } = &meta.content {
                            video_player_to_fix = Some(player.clone());
                        }
                        meta.video_seek_dragging = false;
                        meta.video_volume_dragging = false;
                        meta.prepared_bgra.clear();
                    }
                    meta.dragging = false;
                    meta.box_selecting = false;
                    meta.drag_edge = None;
                    meta.drag_preserve_aspect = false;
                    meta.deform_render = false;
                    meta.drag_pan_in_window = false;
                    meta.drag_zooming = false;
                    meta.drag_zoom_in_window = false;
                    meta.drag_rotate_in_window = false;
                    meta.middle_rotating = false;
                    meta.mid_zoom_fixed_window = false;
                    meta.middle_moved = false;
                    meta.drag_target_board = None;
                    meta.drag_target_since = None;
                    meta.drag_out_since = None;
                    meta.drag_hover_anchor = None;
                    meta.pending_click = false;
                    meta.drag_moved = false;
                    meta.proxy_edge_for = None;
                    meta.rclick_press_time = None;
                    meta.rclick_longpress_fired = false;
                    meta.touch_state = TouchState::new();
                }
            }
            // Clean up video drag state outside the lock to avoid deadlock.
            if let Some(player) = video_player_to_fix {
                player.finish_drag();
            }
            dismiss_drag_ghost();
            crate::components::mouse_hint::dismiss();
            dismiss_box_select_overlay();
            clear_board_preview_emphasis();
            clear_board_dim();
            let _ = KillTimer(Some(hwnd), DRAG_PREVIEW_TIMER_ID);
            let _ = KillTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID);
            LRESULT(0)
        }

        WM_DESTROY => {
            unregister_ole_drop_target(hwnd);
            let _ = KillTimer(Some(hwnd), REFINE_TIMER_ID);
            let _ = KillTimer(Some(hwnd), DRAG_PREVIEW_TIMER_ID);
            let _ = KillTimer(Some(hwnd), RCLICK_LONGPRESS_TIMER_ID);
            let _ = KillTimer(Some(hwnd), ANIM_FRAME_TIMER_ID);
            let _ = KillTimer(Some(hwnd), VIDEO_FRAME_TIMER_ID);
            // Release DComp resources for this window.
            if crate::sticker::compositor::is_available() {
                if let Some(mut comp) = crate::sticker::compositor::get() {
                    comp.destroy_for_hwnd(hwnd);
                }
            }
            if let Ok(mut map) = window_meta().lock() {
                let _ = map.remove(&(hwnd.0 as isize));
            }
            LRESULT(0)
        }

        // ── Two-finger touch gestures (WM_POINTER*) ──
        msg if msg == touch::WM_POINTERDOWN
            || msg == touch::WM_POINTERUP
            || msg == touch::WM_POINTERUPDATE =>
        {
            if let Some(result) = touch::handle_pointer_message(hwnd, msg, wparam, lparam) {
                return result;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ─── Zoom ────────────────────────────────────────────────────────────

unsafe fn zoom_at_cursor(hwnd: HWND, wheel_delta: i32) {
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return;
    }
    let cur_w = (rect.right - rect.left).max(1);
    let cur_h = (rect.bottom - rect.top).max(1);

    let factor: f64 = if wheel_delta > 0 { 1.08 } else { 1.0 / 1.08 };
    let new_w = (cur_w as f64 * factor).round().clamp(48.0, 8192.0) as i32;
    let new_h = (cur_h as f64 * factor).round().clamp(48.0, 8192.0) as i32;
    if new_w == cur_w && new_h == cur_h {
        return;
    }

    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    let rel_x = (cursor.x - rect.left) as f64 / cur_w as f64;
    let rel_y = (cursor.y - rect.top) as f64 / cur_h as f64;
    let new_x = cursor.x - (rel_x * new_w as f64).round() as i32;
    let new_y = cursor.y - (rel_y * new_h as f64).round() as i32;

    let sticker_id;
    let render_result = {
        let mut map_guard = match window_meta().lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(meta) = map_guard.get_mut(&(hwnd.0 as isize)) else {
            return;
        };
        sticker_id = meta.sticker_id;
        meta.interactive_until = Instant::now() + Duration::from_millis(ZOOM_SETTLE_MS);
        meta.prepared_w = 0;
        ensure_prepared(meta, new_w, new_h);
        PresentParams {
            bgra: meta.prepared_bgra.clone(),
            opacity: meta.opacity,
        }
    };

    // Push scale event
    let factor_f = if wheel_delta > 0 { 1.08f32 } else { 1.0 / 1.08 };
    push_event(ViewEvent::StickerScaled {
        id: sticker_id,
        factor: factor_f,
        focus: Vec2 {
            x: cursor.x as f32,
            y: cursor.y as f32,
        },
    });

    // Move the HWND (for hit-testing) and upload content via DComp.
    let _ = SetWindowPos(
        hwnd,
        None,
        new_x,
        new_y,
        new_w,
        new_h,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    dcomp_present_commit(hwnd, new_w, new_h, &render_result.bgra, render_result.opacity);

    let _ = SetTimer(Some(hwnd), REFINE_TIMER_ID, REFINE_TICK_MS, None);
}

struct PresentParams {
    bgra: Vec<u8>,
    opacity: u8,
}

unsafe fn refine_tick(hwnd: HWND) {
    let mut settled = false;
    let render_result = {
        let mut map_guard = match window_meta().lock() {
            Ok(g) => g,
            Err(_) => {
                let _ = KillTimer(Some(hwnd), REFINE_TIMER_ID);
                return;
            }
        };
        let Some(meta) = map_guard.get_mut(&(hwnd.0 as isize)) else {
            let _ = KillTimer(Some(hwnd), REFINE_TIMER_ID);
            return;
        };

        if Instant::now() < meta.interactive_until {
            return;
        }
        settled = true;

        if !meta.prepared_fast {
            None
        } else {
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            let w = (r.right - r.left).max(1);
            let h = (r.bottom - r.top).max(1);
            meta.prepared_w = 0;
            ensure_prepared(meta, w, h);
            Some((
                PresentParams {
                    bgra: meta.prepared_bgra.clone(),
                    opacity: meta.opacity,
                },
                r,
            ))
        }
    };

    if let Some((mut params, r)) = render_result {
        let w = r.right - r.left;
        let h = r.bottom - r.top;

        // Debug z-order overlay (settle path)
        if DEBUG_Z_VIEW.load(Ordering::Relaxed) {
            let raw = debug_z_map().lock().ok()
                .and_then(|m| m.get(&(hwnd.0 as isize)).copied())
                .unwrap_or(-1);
            let is_topmost_flag = raw & 0x4000_0000 != 0;
            let z_idx = raw & 0x3FFF_FFFF;
            let band = if is_topmost_flag { "T" } else { "N" };
            let label = format!("S:{z_idx} {band}");
            draw_debug_z_badge(&mut params.bgra, w as usize, h as usize, &label, [40, 140, 40]);
        }

        dcomp_present(hwnd, w, h, &params.bgra, params.opacity);
    }

    if settled {
        let _ = KillTimer(Some(hwnd), REFINE_TIMER_ID);
    }
}

unsafe fn repaint_current(hwnd: HWND) {
    let render_result = {
        let mut map_guard = match window_meta().lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(meta) = map_guard.get_mut(&(hwnd.0 as isize)) else {
            return;
        };
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return;
        }
        let w = (r.right - r.left).max(1);
        let h = (r.bottom - r.top).max(1);
        ensure_prepared(meta, w, h);
        let is_group_frame = meta.group_frame_for.is_some();
        let z_order_val = meta.z_order;
        (
            PresentParams {
                bgra: meta.prepared_bgra.clone(),
                opacity: meta.opacity,
            },
            r,
            is_group_frame,
            z_order_val,
        )
    };

    let (mut params, r, is_group_frame, z_order_val) = render_result;
    let w = r.right - r.left;
    let h = r.bottom - r.top;

    // Debug z-order overlay
    if DEBUG_Z_VIEW.load(Ordering::Relaxed) {
        let raw = debug_z_map().lock().ok()
            .and_then(|m| m.get(&(hwnd.0 as isize)).copied())
            .unwrap_or(-1);
        let is_topmost_flag = raw & 0x4000_0000 != 0;
        let z_idx = raw & 0x3FFF_FFFF;
        let band = if is_topmost_flag { "T" } else { "N" };
        let prefix = if is_group_frame { "GF" } else { "S" };
        let label = format!("{prefix}:{z_idx} z{z_order_val} {band}");
        let color = if is_group_frame { [40, 80, 180] } else { [40, 140, 40] };
        draw_debug_z_badge(&mut params.bgra, w as usize, h as usize, &label, color);
    }

    dcomp_present(hwnd, w, h, &params.bgra, params.opacity);
}

/// Build an HRGN covering opaque pixels (alpha > HIT_ALPHA_THRESHOLD) plus
/// a border margin (`EDGE_DETECT_PX`) so resize edges stay clickable.
/// Uses 4×4 pixel blocks to keep the region manageable.
/// Returns `None` if no transparent blocks were found (the whole image is
/// opaque and no custom region is needed).
unsafe fn compute_opaque_region(alpha: &[u8], w: i32, h: i32) -> Option<HRGN> {
    if alpha.is_empty() || w <= 0 || h <= 0 {
        return None;
    }

    const BLOCK: i32 = 4;
    let bw = (w + BLOCK - 1) / BLOCK;
    let bh = (h + BLOCK - 1) / BLOCK;
    let m = EDGE_DETECT_PX;
    let threshold = HIT_ALPHA_THRESHOLD;

    // Accumulator region (starts empty).
    let region = CreateRectRgn(0, 0, 0, 0);
    if region.0.is_null() {
        return None;
    }

    let mut has_transparent = false;

    for by in 0..bh {
        let y0 = by * BLOCK;
        let y1 = (y0 + BLOCK).min(h);
        let in_y_margin = y0 < m || y1 > h - m;
        let mut span_start: Option<i32> = None;

        for bx in 0..bw {
            let x0 = bx * BLOCK;
            let x1 = (x0 + BLOCK).min(w);

            // A block is "opaque" if it overlaps the resize-edge margin
            // or if any pixel exceeds the alpha threshold.
            let in_margin = in_y_margin || x0 < m || x1 > w - m;
            let mut block_opaque = in_margin;
            if !block_opaque {
                'scan: for y in y0..y1 {
                    let row = (y * w) as usize;
                    for x in x0..x1 {
                        if alpha[row + x as usize] > threshold {
                            block_opaque = true;
                            break 'scan;
                        }
                    }
                }
            }

            if block_opaque {
                if span_start.is_none() {
                    span_start = Some(x0);
                }
            } else {
                has_transparent = true;
                if let Some(xs) = span_start.take() {
                    let r = CreateRectRgn(xs, y0, x0, y1);
                    if !r.0.is_null() {
                        CombineRgn(Some(region), Some(region), Some(r), RGN_OR);
                        let _ = DeleteObject(HGDIOBJ(r.0));
                    }
                }
            }
        }

        if let Some(xs) = span_start.take() {
            let r = CreateRectRgn(xs, y0, w, y1);
            if !r.0.is_null() {
                CombineRgn(Some(region), Some(region), Some(r), RGN_OR);
                let _ = DeleteObject(HGDIOBJ(r.0));
            }
        }
    }

    if !has_transparent {
        let _ = DeleteObject(HGDIOBJ(region.0));
        return None;
    }

    Some(region)
}

unsafe fn apply_group_clip_region(
    hwnd: HWND,
    sticker: &Sticker,
    target_x: i32,
    target_y: i32,
    target_w: i32,
    target_h: i32,
    group_clip_rects: &HashMap<crate::sticker_core::GroupId, (i32, i32, i32, i32)>,
    opacity_rgn: Option<HRGN>,
) {
    if target_w <= 0 || target_h <= 0 {
        let _ = SetWindowRgn(hwnd, opacity_rgn, true);
        return;
    }

    // Group frame itself should not be clipped by parent group here.
    if matches!(sticker.source, StickerSource::Group(_)) {
        let _ = SetWindowRgn(hwnd, opacity_rgn, true);
        return;
    }

    let Some(group_id) = sticker.group_id else {
        let _ = SetWindowRgn(hwnd, opacity_rgn, true);
        // Restore visibility when a sticker leaves a group — the clip path
        // may have previously hidden it with ShowWindow(SW_HIDE).
        if sticker.visible {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        return;
    };
    let Some((bl, bt, br, bb)) = group_clip_rects.get(&group_id).copied() else {
        let _ = SetWindowRgn(hwnd, opacity_rgn, true);
        return;
    };

    let il = bl.max(target_x);
    let it = bt.max(target_y);
    let ir = br.min(target_x + target_w);
    let ib = bb.min(target_y + target_h);

    if il >= ir || it >= ib {
        // Delete opacity_rgn — it won't be used on this path.
        if let Some(rgn) = opacity_rgn {
            let _ = DeleteObject(HGDIOBJ(rgn.0));
        }
        // If this window currently owns the mouse capture (active drag),
        // avoid SW_HIDE because Windows automatically releases capture
        // when a window is hidden, which would break drag-out-of-group.
        if GetCapture() == hwnd {
            let region = CreateRectRgn(0, 0, 1, 1);
            if !region.0.is_null() {
                let _ = SetWindowRgn(hwnd, Some(region), true);
            }
            return;
        }
        let _ = ShowWindow(hwnd, SW_HIDE);
        return;
    }

    if sticker.visible {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }

    let local_l = (il - target_x).max(0);
    let local_t = (it - target_y).max(0);
    let local_r = (ir - target_x).min(target_w);
    let local_b = (ib - target_y).min(target_h);

    if local_l <= 0 && local_t <= 0 && local_r >= target_w && local_b >= target_h {
        // Group clip covers entire window — just use opacity_rgn (or None).
        let _ = SetWindowRgn(hwnd, opacity_rgn, true);
        return;
    }

    let group_rgn = CreateRectRgn(local_l, local_t, local_r, local_b);
    if group_rgn.0.is_null() {
        if let Some(rgn) = opacity_rgn {
            let _ = DeleteObject(HGDIOBJ(rgn.0));
        }
        return;
    }

    // Intersect group clip with opacity region if both exist.
    if let Some(opacity) = opacity_rgn {
        CombineRgn(Some(group_rgn), Some(group_rgn), Some(opacity), RGN_AND);
        let _ = DeleteObject(HGDIOBJ(opacity.0));
    }

    let _ = SetWindowRgn(hwnd, Some(group_rgn), true);
}

pub(crate) fn to_wide(value: &str) -> Vec<u16> {
    let mut v: Vec<u16> = value.encode_utf16().collect();
    v.push(0);
    v
}

// ─── 外部拖曳 ────────────────────────────────────────────────────────

pub(crate) fn sticker_base_scaled_size(sticker: &Sticker) -> (f32, f32) {
    let (cw, ch) = if let Some(crop) = &sticker.crop {
        (crop.w, crop.h)
    } else {
        (sticker.width, sticker.height)
    };
    (
        (cw * sticker.transform.scale).max(1.0),
        (ch * sticker.transform.scale).max(1.0),
    )
}

pub(crate) fn edge_cursor_id(edge: Edge) -> Option<PCWSTR> {
    match edge {
        Edge::Left | Edge::Right => Some(IDC_SIZEWE),
        Edge::Top | Edge::Bottom => Some(IDC_SIZENS),
        Edge::TopLeft | Edge::BottomRight => Some(IDC_SIZENWSE),
        Edge::TopRight | Edge::BottomLeft => Some(IDC_SIZENESW),
    }
}

pub fn set_group_theme_palette(colors: Vec<u32>) {
    if colors.is_empty() {
        return;
    }
    if let Ok(mut pal) = group_theme_palette().lock() {
        *pal = colors.into_iter().map(|c| c & 0x00FF_FFFF).collect();
    }
}

/// Helper to find a WindowMeta reference by StickerId.
fn find_meta_by_sticker(map: &HashMap<isize, WindowMeta>, id: StickerId) -> Option<&WindowMeta> {
    map.values().find(|m| m.sticker_id == id)
}

/// Get the screen position of a sticker's window.
fn sticker_window_pos(id: StickerId) -> (i32, i32) {
    if let Ok(map) = window_meta().lock() {
        if let Some(meta) = map.values().find(|m| m.sticker_id == id) {
            return (meta.last_x, meta.last_y);
        }
    }
    (0, 0)
}

/// Get the monitor rectangle containing the given screen point.
pub fn monitor_rect_at(x: i32, y: i32) -> (i32, i32, i32, i32) {
    use windows::Win32::Graphics::Gdi::{
        MonitorFromPoint, GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    unsafe {
        let pt = POINT { x, y };
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let r = mi.rcMonitor;
            (r.left, r.top, r.right - r.left, r.bottom - r.top)
        } else {
            // Fallback: assume primary monitor.
            (0, 0, 1920, 1080)
        }
    }
}

// ─── Detail inspect helpers ──────────────────────────────────────────

/// Reset the detail_inspect_active flag on the view side for a given sticker.
pub fn set_detail_inspect_active(sticker_id: StickerId, active: bool) {
    if let Ok(mut map) = window_meta().lock() {
        for meta in map.values_mut() {
            if meta.sticker_id == sticker_id {
                meta.detail_inspect_active = active;
            }
        }
    }
}

