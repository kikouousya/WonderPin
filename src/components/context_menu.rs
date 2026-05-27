#![allow(unsafe_op_in_unsafe_fn)]

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use strum::IntoEnumIterator;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, CombineRgn, CreateFontW,
    CreateRectRgn, CreateSolidBrush, DEFAULT_CHARSET, DeleteObject, EndPaint, FF_SWISS,
    FW_BOLD, FillRect, GetMonitorInfoW, InvalidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MonitorFromPoint, OUT_TT_PRECIS, PAINTSTRUCT, RGN_OR,
    SelectObject, SetBkMode, SetTextColor, SetWindowRgn, TRANSPARENT, TextOutW,
    VARIABLE_PITCH,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY, VK_CONTROL,
    VK_ESCAPE, VK_F1, VK_F10, VK_F11, VK_F12, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6,
    VK_F7, VK_F8, VK_F9, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetSystemMetrics, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SetForegroundWindow,
    SM_CXSCREEN, SM_CYSCREEN, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_ACTIVATE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use crate::components::icon_font;
use crate::sticker::sticker_core::{LayoutMode, StickerFilter, StickerId};
use crate::t;

const MENU_CLASS_NAME: &str = "WonderPinContextMenuWindow";
const ROOT_WIDTH: i32 = 188;
const SUBMENU_WIDTH: i32 = 330;
const MENU_WIDTH: i32 = ROOT_WIDTH + SUBMENU_WIDTH;
const MENU_ROW_H: i32 = 28;
const FILTER_ROW_H: i32 = 36;
const SEPARATOR_H: i32 = 10;
const SWATCH_SIZE: i32 = 14;
const SWATCH_GAP: i32 = 8;
const SWATCH_AREA_H: i32 = 30;

const COLOR_BG_LEFT: u32 = 0x00252525;
const COLOR_BG_RIGHT: u32 = 0x001F1F1F;
const COLOR_ROW_HOVER: u32 = 0x003D3D3D;
const COLOR_ROW_ACTIVE: u32 = 0x00464646;
const COLOR_TEXT: u32 = 0x00EAEAEA;
const COLOR_TEXT_MUTED: u32 = 0x009B9B9B;
const COLOR_SEPARATOR: u32 = 0x00363636;
const COLOR_TRACK: u32 = 0x00484848;
const COLOR_TRACK_FILL: u32 = 0x0098C1FF;
const COLOR_KNOB: u32 = 0x00F2F2F2;

#[derive(Debug, Clone)]
pub enum ContextAction {
    NewTextSticker,
    Hide,
    Solo,
    Delete,
    Mirror,
    MirrorVertical,
    Rotate90,
    RotateCCW90,
    Rotate180,
    ResetRotateFlip,
    ResetTransform,
    ResetInnerTransform,
    ShowAllHidden,
    ShowHiddenInBoard,
    MoveToFolder(PathBuf),
    Filter(StickerFilter),
    ToggleShadow,
    IgnoreTransparentClick(bool),
    CopyAsFile,
    GroupSelected,
    UngroupSelected,
    RemoveFromGroup,
    BringToFront,
    SendToBack,
    ToggleAlwaysOnTop(bool),
    Lock,
    Unlock,
    CycleGroupTheme(i32),
    SetGroupTheme(u32),
    PickGroupThemeColor,
    SelectAll,

    // 关键改动：合并所有 ArrangeLayout 变体
    ArrangeLayout(Option<LayoutMode>), // Some(mode) 表示特定模式, None 表示默认模式

    PickMoveFolder,
    PickMoveFolderAndSwitch,
    PickCopyFolder,
    CopyPathsToClipboard,
    ExportTo,
    OpenInWanderer,
    OpenLayoutFolderInWanderer,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilterKey {
    Grayscale,
    Invert,
    Brightness,
    Saturation,
    Hue,
}

#[derive(Debug, Clone)]
struct FilterSliderSpec {
    key: FilterKey,
    label: &'static str,
    min: i32,
    max: i32,
}

#[derive(Debug, Clone)]
enum MenuItemKind {
    Action(ContextAction),
    Submenu(Vec<MenuItem>),
    FilterSlider(FilterSliderSpec),
    Separator,
}

#[derive(Debug, Clone)]
struct MenuItem {
    label: String,
    kind: MenuItemKind,
}

struct ContextMenuMeta {
    sticker_id: StickerId,
    items: Vec<MenuItem>,
    palette: Vec<u32>,
    current_filters: Vec<StickerFilter>,
    show_theme_swatches: bool,
    hover_index: Option<usize>,
    submenu_hover_index: Option<usize>,
    swatch_hover_index: Option<usize>,
    expanded_submenu: Option<usize>,
    slider_drag: Option<FilterKey>,
    delete_shortcut: String,
}

static CONTEXT_MENU_META: OnceLock<Mutex<HashMap<isize, ContextMenuMeta>>> = OnceLock::new();
static CONTEXT_MENU_ACTIONS: OnceLock<Mutex<Vec<(StickerId, ContextAction)>>> = OnceLock::new();
static DELETE_SHORTCUT_LABEL: OnceLock<Mutex<String>> = OnceLock::new();
/// Unified shortcut label map: hotkey action name → display shortcut text.
/// Populated from the hotkey registry so menu items can dynamically show
/// the user's current key bindings.
static MENU_SHORTCUT_MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn context_menu_meta() -> &'static Mutex<HashMap<isize, ContextMenuMeta>> {
    CONTEXT_MENU_META.get_or_init(|| Mutex::new(HashMap::new()))
}

fn context_menu_actions() -> &'static Mutex<Vec<(StickerId, ContextAction)>> {
    CONTEXT_MENU_ACTIONS.get_or_init(|| Mutex::new(Vec::new()))
}

fn menu_shortcut_map() -> &'static Mutex<HashMap<String, String>> {
    MENU_SHORTCUT_MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn delete_shortcut_label_store() -> &'static Mutex<String> {
    DELETE_SHORTCUT_LABEL.get_or_init(|| Mutex::new(String::from(t!("Delete"))))
}

pub fn set_delete_shortcut(shortcut: &str) {
    if let Ok(mut value) = delete_shortcut_label_store().lock() {
        *value = shortcut.trim().to_string();
    }
}

/// Update the unified shortcut map used for dynamic menu label rendering.
/// `map` keys are hotkey action names (e.g. "rotate_selected"), values are
/// the first binding text (e.g. "R").  Call this whenever hotkeys change.
pub fn set_menu_shortcuts(map: HashMap<String, String>) {
    if let Ok(mut store) = menu_shortcut_map().lock() {
        *store = map;
    }
}

/// Map a context-menu action to its hotkey action name (for shortcut lookup).
fn action_hotkey_name(action: &ContextAction) -> Option<&'static str> {
    match action {
        ContextAction::Delete => Some("delete_selected"),
        ContextAction::Mirror => Some("mirror_selected"),
        ContextAction::Rotate90 => Some("rotate_selected"),
        ContextAction::RotateCCW90 => Some("rotate_ccw_selected"),
        ContextAction::ResetRotateFlip => Some("reset_rotate_flip_selected"),
        ContextAction::ResetTransform => Some("reset_transform_selected"),
        ContextAction::ResetInnerTransform => Some("reset_inner_transform_selected"),
        ContextAction::GroupSelected => Some("group_selected"),
        ContextAction::UngroupSelected => Some("ungroup_selected"),
        ContextAction::ArrangeLayout(None) => Some("arrange_layout"),
        ContextAction::SelectAll => Some("select_all"),
        ContextAction::Hide => Some("hide_selected"),
        ContextAction::Solo => Some("toggle_solo"),
        ContextAction::ShowAllHidden => Some("show_all_hidden"),
        ContextAction::CopyAsFile => Some("copy_to_clipboard"),
        _ => None,
    }
}

/// Look up the shortcut label for an action from the unified map.
fn shortcut_label_for(action: &ContextAction) -> Option<String> {
    let name = action_hotkey_name(action)?;
    if let Ok(store) = menu_shortcut_map().lock() {
        store.get(name).cloned()
    } else {
        None
    }
}

/// Build a menu label with optional shortcut suffix, e.g. "旋转 90° (R)".
fn label_with_shortcut(base: &str, action: &ContextAction) -> String {
    if let Some(shortcut) = shortcut_label_for(action) {
        if !shortcut.is_empty() {
            return format!("{base} ({shortcut})");
        }
    }
    base.to_string()
}

/// Reverse map: hotkey action name → ContextAction for WM_KEYDOWN dispatch.
fn hotkey_name_to_menu_action(name: &str) -> Option<ContextAction> {
    match name {
        "delete_selected" => Some(ContextAction::Delete),
        "mirror_selected" => Some(ContextAction::Mirror),
        "rotate_selected" => Some(ContextAction::Rotate90),
        "rotate_ccw_selected" => Some(ContextAction::RotateCCW90),
        "reset_rotate_flip_selected" => Some(ContextAction::ResetRotateFlip),
        "reset_transform_selected" => Some(ContextAction::ResetTransform),
        "reset_inner_transform_selected" => Some(ContextAction::ResetInnerTransform),
        "group_selected" => Some(ContextAction::GroupSelected),
        "ungroup_selected" => Some(ContextAction::UngroupSelected),
        "arrange_layout" => Some(ContextAction::ArrangeLayout(None)),
        "select_all" => Some(ContextAction::SelectAll),
        "hide_selected" => Some(ContextAction::Hide),
        "toggle_solo" => Some(ContextAction::Solo),
        "show_all_hidden" => Some(ContextAction::ShowAllHidden),
        "copy_to_clipboard" => Some(ContextAction::CopyAsFile),
        _ => None,
    }
}

fn current_delete_shortcut() -> String {
    delete_shortcut_label_store()
        .lock()
        .map(|value| value.clone())
        .unwrap_or_else(|_| String::from("Delete"))
}

fn to_wide(value: &str) -> Vec<u16> {
    let mut v: Vec<u16> = value.encode_utf16().collect();
    v.push(0);
    v
}

fn fill_rect_color(hdc: windows::Win32::Graphics::Gdi::HDC, rect: &RECT, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(color));
        let _ = FillRect(hdc, rect, brush);
        let _ = DeleteObject(brush.into());
    }
}

fn draw_text(hdc: windows::Win32::Graphics::Gdi::HDC, x: i32, y: i32, text: &str, color: u32) {
    unsafe {
        let _ = SetTextColor(hdc, COLORREF(color));
        let wide = to_wide(text);
        let _ = TextOutW(hdc, x, y, &wide[..wide.len().saturating_sub(1)]);
    }
}

fn create_menu_text_font() -> windows::Win32::Graphics::Gdi::HFONT {
    unsafe {
        let family = to_wide("Microsoft YaHei UI");
        CreateFontW(
            20,
            0,
            0,
            0,
            FW_BOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (VARIABLE_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(family.as_ptr()),
        )
    }
}

fn draw_icon_text(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    x: i32,
    y: i32,
    text: &str,
    color: u32,
) {
    unsafe {
        let family = to_wide(icon_font::FONT_FAMILY);
        let font = CreateFontW(
            14,
            0,
            0,
            0,
            FW_BOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (VARIABLE_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(family.as_ptr()),
        );
        let old_font = SelectObject(hdc, font.into());
        let _ = SetTextColor(hdc, COLORREF(color));
        let wide = to_wide(text);
        let _ = TextOutW(hdc, x, y, &wide[..wide.len().saturating_sub(1)]);
        let _ = SelectObject(hdc, old_font);
        let _ = DeleteObject(font.into());
    }
}

fn item_height(item: &MenuItem) -> i32 {
    match item.kind {
        MenuItemKind::FilterSlider(_) => FILTER_ROW_H,
        MenuItemKind::Separator => SEPARATOR_H,
        _ => MENU_ROW_H,
    }
}

fn submenu_top(index: usize) -> i32 {
    index as i32 * MENU_ROW_H
}

fn submenu_height(children: &[MenuItem]) -> i32 {
    children.iter().map(item_height).sum()
}

fn max_submenu_bottom(items: &[MenuItem]) -> i32 {
    items.iter()
        .enumerate()
        .filter_map(|(index, item)| match &item.kind {
            MenuItemKind::Submenu(children) => Some(submenu_top(index) + submenu_height(children)),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

fn menu_height(meta: &ContextMenuMeta) -> i32 {
    let swatch_h = if meta.show_theme_swatches { SWATCH_AREA_H } else { 0 };
    (meta.items.len() as i32 * MENU_ROW_H + swatch_h)
        .max(max_submenu_bottom(&meta.items))
        .max(40)
}

fn root_panel_height(meta: &ContextMenuMeta) -> i32 {
    let swatch_h = if meta.show_theme_swatches { SWATCH_AREA_H } else { 0 };
    meta.items.len() as i32 * MENU_ROW_H + swatch_h
}

/// Update the window region so only the root panel and the active submenu are
/// visible.  Areas outside the region are fully transparent and do not receive
/// mouse input — this removes the "extra background" artefact.
fn update_menu_region(hwnd: HWND, meta: &ContextMenuMeta) {
    unsafe {
        let root_h = root_panel_height(meta);
        let root_rgn = CreateRectRgn(0, 0, ROOT_WIDTH, root_h);

        if let Some(submenu_index) = meta.expanded_submenu {
            if let MenuItemKind::Submenu(children) = &meta.items[submenu_index].kind {
                let sub_top = submenu_top(submenu_index);
                let sub_h = submenu_height(children);
                let sub_rgn = CreateRectRgn(
                    ROOT_WIDTH,
                    sub_top,
                    MENU_WIDTH,
                    sub_top + sub_h,
                );
                let _ = CombineRgn(Some(root_rgn), Some(root_rgn), Some(sub_rgn), RGN_OR);
                let _ = DeleteObject(sub_rgn.into());
            }
        }

        // SetWindowRgn takes ownership of root_rgn; do NOT delete it.
        let _ = SetWindowRgn(hwnd, Some(root_rgn), true);
    }
}

fn clamp_menu_origin(mut pt: POINT, width: i32, height: i32) -> POINT {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let (left, top, right, bottom) = unsafe {
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            (mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom)
        } else {
            (0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
        }
    };

    let max_x = (right - width).max(left);
    let max_y = (bottom - height).max(top);
    pt.x = pt.x.clamp(left, max_x);
    pt.y = pt.y.clamp(top, max_y);
    pt
}

fn push_action(sticker_id: StickerId, action: ContextAction) {
    if let Ok(mut queue) = context_menu_actions().lock() {
        queue.push((sticker_id, action));
    }
}

pub fn drain_actions() -> Vec<(StickerId, ContextAction)> {
    if let Ok(mut queue) = context_menu_actions().lock() {
        queue.drain(..).collect()
    } else {
        Vec::new()
    }
}

/// Returns `true` if any context menu window is currently open.
pub fn is_any_open() -> bool {
    if let Ok(mm) = context_menu_meta().lock() {
        !mm.is_empty()
    } else {
        false
    }
}

/// Close (destroy) all open context menu windows.
pub fn close_all() {
    let hwnds: Vec<isize> = if let Ok(mm) = context_menu_meta().lock() {
        mm.keys().copied().collect()
    } else {
        Vec::new()
    };
    for key in hwnds {
        unsafe {
            let _ = DestroyWindow(HWND(key as *mut _));
        }
    }
}

/// Re-raise all open context-menu windows to the top of the topmost z-band.
/// Called after a sticker z-order pass to prevent sticker windows from
/// occluding the menu.
pub fn raise_all_menus() {
    let hwnds: Vec<isize> = if let Ok(mm) = context_menu_meta().lock() {
        mm.keys().copied().collect()
    } else {
        Vec::new()
    };
    for key in hwnds {
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{
                SetWindowPos, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_NOACTIVATE,
            };
            let _ = SetWindowPos(
                HWND(key as *mut _),
                Some(HWND_TOPMOST),
                0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

pub fn pump_messages() {
    unsafe {
        let menu_hwnds: Vec<isize> = if let Ok(mm) = context_menu_meta().lock() {
            mm.keys().copied().collect()
        } else {
            Vec::new()
        };

        let mut msg = MSG::default();
        for key in menu_hwnds {
            let mhwnd = HWND(key as *mut _);
            while PeekMessageW(&mut msg, Some(mhwnd), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ParsedHotkey {
    ctrl: bool,
    shift: bool,
    alt: bool,
    win: bool,
    key: VIRTUAL_KEY,
}

fn parse_hotkey_parts(input: &str) -> Option<ParsedHotkey> {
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
            "ESC" | "ESCAPE" => key = Some(VK_ESCAPE),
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
            "=" => key = Some(VIRTUAL_KEY(0xBB)),
            "-" => key = Some(VIRTUAL_KEY(0xBD)),
            "." => key = Some(VIRTUAL_KEY(0xBE)),
            "," => key = Some(VIRTUAL_KEY(0xBC)),
            "`" => key = Some(VIRTUAL_KEY(0xC0)),
            _ => {
                let chars: Vec<char> = token.chars().collect();
                if chars.len() == 1 {
                    let ch = chars[0];
                    if ch.is_ascii_alphanumeric() {
                        key = Some(VIRTUAL_KEY(ch as u16));
                        continue;
                    }
                }
                return None;
            }
        }
    }

    Some(ParsedHotkey {
        ctrl,
        shift,
        alt,
        win,
        key: key?,
    })
}

fn key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn shortcut_matches_wparam(shortcut: &str, wparam: WPARAM) -> bool {
    let Some(parsed) = parse_hotkey_parts(shortcut) else {
        return false;
    };
    let pressed_key = VIRTUAL_KEY(wparam.0 as u16);
    if pressed_key != parsed.key {
        return false;
    }

    let ctrl_down = key_down(VK_CONTROL.0);
    let shift_down = key_down(VK_SHIFT.0);
    let alt_down = key_down(VK_MENU.0);
    let win_down = key_down(VK_LWIN.0) || key_down(VK_RWIN.0);

    parsed.ctrl == ctrl_down
        && parsed.shift == shift_down
        && parsed.alt == alt_down
        && parsed.win == win_down
}

fn filter_value(filters: &[StickerFilter], key: FilterKey) -> i32 {
    filters
        .iter()
        .find_map(|filter| match (key, filter) {
            (FilterKey::Grayscale, StickerFilter::Grayscale(value)) => Some(*value),
            (FilterKey::Invert, StickerFilter::Invert(value)) => Some(*value),
            (FilterKey::Brightness, StickerFilter::Brightness(value)) => Some(*value),
            (FilterKey::Saturation, StickerFilter::Saturation(value)) => Some(*value),
            (FilterKey::Hue, StickerFilter::Hue(value)) => Some(*value),
            _ => None,
        })
        .unwrap_or(0)
}

fn make_filter(key: FilterKey, value: i32) -> StickerFilter {
    match key {
        FilterKey::Grayscale => StickerFilter::Grayscale(value),
        FilterKey::Invert => StickerFilter::Invert(value),
        FilterKey::Brightness => StickerFilter::Brightness(value),
        FilterKey::Saturation => StickerFilter::Saturation(value),
        FilterKey::Hue => StickerFilter::Hue(value),
    }
}

fn remove_filter(filters: &mut Vec<StickerFilter>, key: FilterKey) {
    filters.retain(|filter| {
        !matches!(
            (key, filter),
            (FilterKey::Grayscale, StickerFilter::Grayscale(_))
                | (FilterKey::Invert, StickerFilter::Invert(_))
                | (FilterKey::Brightness, StickerFilter::Brightness(_))
                | (FilterKey::Saturation, StickerFilter::Saturation(_))
                | (FilterKey::Hue, StickerFilter::Hue(_))
        )
    });
}

fn set_local_filter(meta: &mut ContextMenuMeta, key: FilterKey, value: i32) -> Option<ContextAction> {
    let clamped = match key {
        FilterKey::Grayscale | FilterKey::Invert => value.clamp(0, 100),
        FilterKey::Brightness | FilterKey::Saturation => value.clamp(-100, 200),
        FilterKey::Hue => value.clamp(-180, 180),
    };
    if filter_value(&meta.current_filters, key) == clamped {
        return None;
    }

    remove_filter(&mut meta.current_filters, key);
    if clamped != 0 {
        meta.current_filters.push(make_filter(key, clamped));
    }

    Some(ContextAction::Filter(make_filter(key, clamped)))
}

fn filter_slider_items() -> Vec<MenuItem> {
    vec![
        MenuItem { label: String::from(t!("灰度")), kind: MenuItemKind::FilterSlider(FilterSliderSpec { key: FilterKey::Grayscale, label: "灰度", min: 0, max: 100 }) },
        MenuItem { label: String::from(t!("反色")), kind: MenuItemKind::FilterSlider(FilterSliderSpec { key: FilterKey::Invert, label: "反色", min: 0, max: 100 }) },
        MenuItem { label: String::from(t!("亮度")), kind: MenuItemKind::FilterSlider(FilterSliderSpec { key: FilterKey::Brightness, label: "亮度", min: -100, max: 200 }) },
        MenuItem { label: String::from(t!("饱和度")), kind: MenuItemKind::FilterSlider(FilterSliderSpec { key: FilterKey::Saturation, label: "饱和度", min: -100, max: 200 }) },
        MenuItem { label: String::from(t!("色相")), kind: MenuItemKind::FilterSlider(FilterSliderSpec { key: FilterKey::Hue, label: "色相", min: -180, max: 180 }) },
    ]
}

fn build_context_menu_items(
    is_board_frame: bool,
    in_group: bool,
    always_on_top: bool,
) -> Vec<MenuItem> {
    let delete_action = ContextAction::Delete;
    let delete_label = label_with_shortcut(&t!("删除"), &delete_action);

    let group_action = ContextAction::GroupSelected;
    let ungroup_action = ContextAction::UngroupSelected;
    let mut group_sub_menu = vec![
        MenuItem { label: label_with_shortcut(&t!("编组"), &group_action), kind: MenuItemKind::Action(group_action) },
    ];
    if in_group {
        group_sub_menu.push(MenuItem { label: String::from(t!("移出组")), kind: MenuItemKind::Action(ContextAction::RemoveFromGroup) });
    }
    if is_board_frame {
        group_sub_menu.push(MenuItem { label: label_with_shortcut(&t!("解组"), &ungroup_action), kind: MenuItemKind::Action(ungroup_action) });
    }

    let arrange_layout_action = ContextAction::ArrangeLayout(None);
    let mut arrange_menu = vec![
        MenuItem { label: String::from(t!("置于顶层")), kind: MenuItemKind::Action(ContextAction::BringToFront) },
        MenuItem { label: String::from(t!("置于底层")), kind: MenuItemKind::Action(ContextAction::SendToBack) },
        MenuItem {
            label: format!("始终在最前: {}", if always_on_top { "开" } else { "关" }),
            kind: MenuItemKind::Action(ContextAction::ToggleAlwaysOnTop(!always_on_top)),
        },
        MenuItem { label: String::new(), kind: MenuItemKind::Separator },
        MenuItem {
            label: label_with_shortcut(&t!("自动布局(默认模式)"), &arrange_layout_action),
            kind: MenuItemKind::Action(arrange_layout_action),
        },
    ];

    // 使用 strum 自动遍历 LayoutMode！
    for mode in LayoutMode::iter() {
        arrange_menu.push(MenuItem {
            label: t!(mode.as_ref()),
            kind: MenuItemKind::Action(ContextAction::ArrangeLayout(Some(mode))),
        });
    }

    let hide_action = ContextAction::Hide;
    let solo_action = ContextAction::Solo;
    let show_all_action = ContextAction::ShowAllHidden;
    let mirror_action = ContextAction::Mirror;
    let rotate90_action = ContextAction::Rotate90;
    let rotate_ccw90_action = ContextAction::RotateCCW90;
    let reset_rf_action = ContextAction::ResetRotateFlip;
    let reset_transform_action = ContextAction::ResetTransform;
    let reset_inner_action = ContextAction::ResetInnerTransform;
    let copy_action = ContextAction::CopyAsFile;

    vec![

        MenuItem { label: label_with_shortcut(&t!("隐藏"), &hide_action), kind: MenuItemKind::Action(hide_action) },
        MenuItem { label: label_with_shortcut(&t!("隐藏其他"), &solo_action), kind: MenuItemKind::Action(solo_action) },
        MenuItem { label: label_with_shortcut(&t!("显示所有隐藏"), &show_all_action), kind: MenuItemKind::Action(show_all_action) },
        MenuItem { label: String::new(), kind: MenuItemKind::Separator },
        MenuItem { label: label_with_shortcut(&t!("复制到剪贴板"), &copy_action), kind: MenuItemKind::Action(ContextAction::CopyPathsToClipboard) },
        MenuItem { label: delete_label, kind: MenuItemKind::Action(ContextAction::Delete) },

        MenuItem {
            label: String::from(t!("变换")),
            kind: MenuItemKind::Submenu(vec![
                MenuItem { label: label_with_shortcut(&t!("镜像翻转"), &mirror_action), kind: MenuItemKind::Action(mirror_action) },
                MenuItem { label: String::from(t!("垂直翻转")), kind: MenuItemKind::Action(ContextAction::MirrorVertical) },
                MenuItem { label: label_with_shortcut(&t!("旋转 90°"), &rotate90_action), kind: MenuItemKind::Action(rotate90_action) },
                MenuItem { label: label_with_shortcut(&t!("逆时针旋转 90°"), &rotate_ccw90_action), kind: MenuItemKind::Action(rotate_ccw90_action) },
                MenuItem { label: String::from(t!("旋转 180°")), kind: MenuItemKind::Action(ContextAction::Rotate180) },
                MenuItem { label: label_with_shortcut(&t!("重置旋转/翻转"), &reset_rf_action), kind: MenuItemKind::Action(reset_rf_action) },
                MenuItem { label: label_with_shortcut(&t!("重置变换"), &reset_transform_action), kind: MenuItemKind::Action(reset_transform_action) },
                MenuItem { label: label_with_shortcut(&t!("重置内部变换"), &reset_inner_action), kind: MenuItemKind::Action(reset_inner_action) },
            ]),
        },
        MenuItem {
            label: String::from(t!("排列")),
            kind: MenuItemKind::Submenu(arrange_menu),
        },
        MenuItem {
            label: String::from(t!("分组")),
            kind: MenuItemKind::Submenu(group_sub_menu),
        },
        MenuItem {
            label: String::from(t!("外观")),
            kind: MenuItemKind::Submenu(vec![
                MenuItem { label: String::from(t!("切换阴影")), kind: MenuItemKind::Action(ContextAction::ToggleShadow) },
                MenuItem { label: String::from(t!("忽略透明像素点击")), kind: MenuItemKind::Action(ContextAction::IgnoreTransparentClick(true)) },
                MenuItem { label: String::from(t!("锁定")), kind: MenuItemKind::Action(ContextAction::Lock) },
                MenuItem { label: String::from(t!("解锁")), kind: MenuItemKind::Action(ContextAction::Unlock) },
            ]),
        },
        MenuItem {
            label: String::from(t!("滤镜")),
            kind: MenuItemKind::Submenu(filter_slider_items()),
        },
           MenuItem {
               label: String::from(t!("新建")),
               kind: MenuItemKind::Submenu(vec![
                   MenuItem { label: String::from(t!("新建文字贴图")), kind: MenuItemKind::Action(ContextAction::NewTextSticker) },
               ]),
           },
        MenuItem {
            label: String::from(t!("移动到...")),
            kind: MenuItemKind::Submenu(vec![
                MenuItem { label: String::from(t!("移动到文件夹...")), kind: MenuItemKind::Action(ContextAction::PickMoveFolder) },
                MenuItem { label: String::from(t!("移动到文件夹并切换...")), kind: MenuItemKind::Action(ContextAction::PickMoveFolderAndSwitch) },
                MenuItem { label: String::from(t!("复制到文件夹...")), kind: MenuItemKind::Action(ContextAction::PickCopyFolder) },
                MenuItem { label: String::new(), kind: MenuItemKind::Separator },
                MenuItem { label: String::from(t!("导出到...")), kind: MenuItemKind::Action(ContextAction::ExportTo) },
                MenuItem { label: String::new(), kind: MenuItemKind::Separator },
                MenuItem { label: String::from(t!("以Wanderer打开")), kind: MenuItemKind::Action(ContextAction::OpenInWanderer) },
                MenuItem { label: String::from(t!("以Wanderer打开当前布局文件夹")), kind: MenuItemKind::Action(ContextAction::OpenLayoutFolderInWanderer) },
            ]),
        },
]
}

fn swatch_hit_test(meta: &ContextMenuMeta, x: i32, y: i32) -> Option<usize> {
    if !meta.show_theme_swatches || meta.palette.is_empty() || x >= ROOT_WIDTH {
        return None;
    }
    let top = meta.items.len() as i32 * MENU_ROW_H + 8;
    let bottom = top + SWATCH_SIZE;
    if y < top || y >= bottom {
        return None;
    }

    let count = meta.palette.len() as i32;
    let total_w = count * SWATCH_SIZE + (count - 1) * SWATCH_GAP;
    let start_x = ((ROOT_WIDTH - total_w) / 2).max(8);
    for index in 0..meta.palette.len() {
        let left = start_x + index as i32 * (SWATCH_SIZE + SWATCH_GAP);
        let right = left + SWATCH_SIZE;
        if x >= left && x < right {
            return Some(index);
        }
    }
    None
}

fn submenu_item_at(meta: &ContextMenuMeta, x: i32, y: i32) -> Option<(usize, RECT)> {
    let submenu_index = meta.expanded_submenu?;
    let MenuItemKind::Submenu(children) = &meta.items[submenu_index].kind else {
        return None;
    };
    if x < ROOT_WIDTH || x >= MENU_WIDTH {
        return None;
    }

    let mut top = submenu_top(submenu_index);
    for (index, child) in children.iter().enumerate() {
        let height = item_height(child);
        let rect = RECT { left: ROOT_WIDTH, top, right: MENU_WIDTH, bottom: top + height };
        if y >= rect.top && y < rect.bottom {
            return Some((index, rect));
        }
        top += height;
    }
    None
}

fn slider_track_rect(rect: &RECT) -> RECT {
    RECT { left: rect.left + 112, top: rect.top + 20, right: rect.right - 44, bottom: rect.top + 24 }
}

fn slider_reset_rect(rect: &RECT) -> RECT {
    RECT { left: rect.right - 28, top: rect.top + 8, right: rect.right - 8, bottom: rect.top + 28 }
}

fn slider_value_from_x(track: &RECT, min: i32, max: i32, x: i32) -> i32 {
    let width = (track.right - track.left).max(1) as f32;
    let t = ((x - track.left) as f32 / width).clamp(0.0, 1.0);
    (min as f32 + t * (max - min) as f32).round() as i32
}

fn update_slider_from_point(meta: &mut ContextMenuMeta, x: i32, y: i32) -> Option<ContextAction> {
    let (child_index, rect) = submenu_item_at(meta, x, y)?;
    let submenu_index = meta.expanded_submenu?;
    let MenuItemKind::Submenu(children) = &meta.items[submenu_index].kind else {
        return None;
    };
    let MenuItemKind::FilterSlider(spec) = &children[child_index].kind else {
        return None;
    };
    let track = slider_track_rect(&rect);
    let value = slider_value_from_x(&track, spec.min, spec.max, x);
    set_local_filter(meta, spec.key, value)
}

fn draw_slider_row(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    rect: &RECT,
    spec: &FilterSliderSpec,
    value: i32,
    hovered: bool,
) {
    fill_rect_color(hdc, rect, if hovered { COLOR_ROW_HOVER } else { COLOR_BG_RIGHT });
    draw_text(hdc, rect.left + 12, rect.top + 8, spec.label, COLOR_TEXT);

    let value_label = if value == 0 {
        String::from(t!("0"))
    } else if matches!(spec.key, FilterKey::Hue) {
        format!("{value}°")
    } else {
        format!("{value:+}")
    };
    draw_text(hdc, rect.right - 76, rect.top + 8, &value_label, COLOR_TEXT_MUTED);

    let track = slider_track_rect(rect);
    fill_rect_color(hdc, &track, COLOR_TRACK);

    let zero_t = ((0 - spec.min) as f32 / (spec.max - spec.min) as f32).clamp(0.0, 1.0);
    let value_t = ((value - spec.min) as f32 / (spec.max - spec.min) as f32).clamp(0.0, 1.0);
    let zero_x = track.left + ((track.right - track.left) as f32 * zero_t).round() as i32;
    let knob_x = track.left + ((track.right - track.left) as f32 * value_t).round() as i32;

    if value != 0 {
        let fill = RECT {
            left: zero_x.min(knob_x),
            top: track.top,
            right: zero_x.max(knob_x).max(zero_x.min(knob_x) + 2),
            bottom: track.bottom,
        };
        fill_rect_color(hdc, &fill, COLOR_TRACK_FILL);
    }

    let zero_marker = RECT { left: zero_x, top: rect.top + 16, right: zero_x + 1, bottom: rect.top + 28 };
    fill_rect_color(hdc, &zero_marker, COLOR_SEPARATOR);

    let knob = RECT { left: knob_x - 4, top: rect.top + 16, right: knob_x + 5, bottom: rect.top + 28 };
    fill_rect_color(hdc, &knob, COLOR_KNOB);

    let reset_rect = slider_reset_rect(rect);
    if value != 0 {
        fill_rect_color(hdc, &reset_rect, 0x00323232);
    }
    draw_icon_text(
        hdc,
        reset_rect.left + 3,
        reset_rect.top + 2,
        icon_font::icons::RESET,
        if value == 0 { COLOR_TEXT_MUTED } else { COLOR_TEXT },
    );
}

pub fn register_class() -> io::Result<()> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    if REGISTERED.get().copied().unwrap_or(false) {
        return Ok(());
    }

    unsafe {
        let menu_class_name = to_wide(MENU_CLASS_NAME);
        let menu_class = WNDCLASSW {
            lpszClassName: PCWSTR(menu_class_name.as_ptr()),
            lpfnWndProc: Some(context_menu_wndproc),
            ..Default::default()
        };
        if RegisterClassW(&menu_class) == 0 {
            return Err(io::Error::other("RegisterClassW for context menu window failed"));
        }
    }

    let _ = REGISTERED.set(true);
    Ok(())
}

pub unsafe fn show_context_menu(
    sticker_id: StickerId,
    is_board_frame: bool,
    in_group: bool,
    always_on_top: bool,
    palette: &[u32],
    current_filters: &[StickerFilter],
) -> io::Result<()> {
    // Close any previously open context menu first.
    close_all();

    let delete_shortcut = current_delete_shortcut();
    let items = build_context_menu_items(is_board_frame, in_group, always_on_top);
    if items.is_empty() {
        return Ok(());
    }

    let show_theme_swatches = is_board_frame || in_group;
    let meta = ContextMenuMeta {
        sticker_id,
        items,
        palette: palette.to_vec(),
        current_filters: current_filters.to_vec(),
        show_theme_swatches,
        hover_index: Some(0),
        submenu_hover_index: None,
        swatch_hover_index: None,
        expanded_submenu: Some(0),
        slider_drag: None,
        delete_shortcut: delete_shortcut.clone(),
    };

    let mut pt = POINT::default();
    GetCursorPos(&mut pt).map_err(|err| io::Error::other(err.to_string()))?;
    pt = clamp_menu_origin(pt, MENU_WIDTH, menu_height(&meta));

    let class_name = to_wide(MENU_CLASS_NAME);
    let title = to_wide("WonderPin Context Menu");
    let menu_hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0),
        PCWSTR(class_name.as_ptr()),
        PCWSTR(title.as_ptr()),
        WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
        pt.x,
        pt.y,
        MENU_WIDTH,
        menu_height(&meta),
        None,
        None,
        None,
        None,
    )
    .map_err(|err| io::Error::other(format!("Create context menu window failed: {err}")))?;

    // Apply initial region to clip away empty background areas.
    update_menu_region(menu_hwnd, &meta);

    if let Ok(mut mm) = context_menu_meta().lock() {
        mm.insert(menu_hwnd.0 as isize, meta);
    }

    let _ = SetForegroundWindow(menu_hwnd);
    let _ = SetFocus(Some(menu_hwnd));
    let _ = InvalidateRect(Some(menu_hwnd), None, false);
    Ok(())
}

unsafe extern "system" fn context_menu_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let activate_state = wparam.0 & 0xFFFF;
            if activate_state == 0 {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_RBUTTONDOWN | WM_RBUTTONUP => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }

            // Unified shortcut dispatch: check all menu items that have a
            // mapped hotkey action against the current key press.
            let mut matched: Option<(StickerId, ContextAction)> = None;
            if let Ok(mm) = context_menu_meta().lock()
                && let Some(meta) = mm.get(&(hwnd.0 as isize))
            {
                if let Ok(map) = menu_shortcut_map().lock() {
                    for (name, shortcut) in map.iter() {
                        if shortcut.is_empty() { continue; }
                        // Check each variant separated by |
                        let bindings = shortcut.split('|').map(str::trim);
                        for binding in bindings {
                            if shortcut_matches_wparam(binding, wparam) {
                                if let Some(action) = hotkey_name_to_menu_action(name) {
                                    matched = Some((meta.sticker_id, action));
                                    break;
                                }
                            }
                        }
                        if matched.is_some() { break; }
                    }
                }
                // Fallback: check delete shortcut (legacy path)
                if matched.is_none()
                    && shortcut_matches_wparam(&meta.delete_shortcut, wparam)
                {
                    matched = Some((meta.sticker_id, ContextAction::Delete));
                }
            }

            if let Some((sid, action)) = matched {
                push_action(sid, action);
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 as i16) as i32;
            let y = ((lparam.0 >> 16) as i16) as i32;
            let mut region_changed = false;
            if let Ok(mut mm) = context_menu_meta().lock()
                && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
            {
                let old_hover = meta.hover_index;
                let old_sub_hover = meta.submenu_hover_index;
                let old_swatch_hover = meta.swatch_hover_index;
                let old_expanded = meta.expanded_submenu;
                let mut filter_changed = false;

                if meta.slider_drag.is_some() {
                    if let Some(action) = update_slider_from_point(meta, x, y) {
                        push_action(meta.sticker_id, action);
                        filter_changed = true;
                    }
                } else if x < ROOT_WIDTH {
                    meta.swatch_hover_index = swatch_hit_test(meta, x, y);
                    if meta.swatch_hover_index.is_some() {
                        meta.hover_index = None;
                        meta.submenu_hover_index = None;
                    } else {
                        let idx = (y / MENU_ROW_H).max(0) as usize;
                        if idx < meta.items.len() {
                            meta.submenu_hover_index = None;
                            match &meta.items[idx].kind {
                                MenuItemKind::Separator => {
                                    meta.hover_index = None;
                                    meta.expanded_submenu = None;
                                }
                                MenuItemKind::Submenu(_) => {
                                    meta.hover_index = Some(idx);
                                    meta.expanded_submenu = Some(idx);
                                }
                                _ => {
                                    meta.hover_index = Some(idx);
                                    meta.expanded_submenu = None;
                                }
                            };
                        } else {
                            meta.hover_index = None;
                            meta.submenu_hover_index = None;
                            meta.expanded_submenu = None;
                        }
                    }
                } else {
                    meta.swatch_hover_index = None;
                    meta.submenu_hover_index = submenu_item_at(meta, x, y).map(|(idx, _)| idx);
                }

                region_changed = meta.expanded_submenu != old_expanded;

                if region_changed {
                    update_menu_region(hwnd, meta);
                }

                let state_changed = old_hover != meta.hover_index
                    || old_sub_hover != meta.submenu_hover_index
                    || old_swatch_hover != meta.swatch_hover_index
                    || old_expanded != meta.expanded_submenu;
                if state_changed || filter_changed {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 as i16) as i32;
            let y = ((lparam.0 >> 16) as i16) as i32;
            if let Ok(mut mm) = context_menu_meta().lock()
                && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
                && let Some((child_index, rect)) = submenu_item_at(meta, x, y)
                && let Some(submenu_index) = meta.expanded_submenu
                && let MenuItemKind::Submenu(children) = &meta.items[submenu_index].kind
                && let MenuItemKind::FilterSlider(spec) = &children[child_index].kind
            {
                let reset_rect = slider_reset_rect(&rect);
                if x >= reset_rect.left && x < reset_rect.right && y >= reset_rect.top && y < reset_rect.bottom {
                    if let Some(action) = set_local_filter(meta, spec.key, 0) {
                        push_action(meta.sticker_id, action);
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }

                meta.slider_drag = Some(spec.key);
                let _ = SetCapture(hwnd);
                if let Some(action) = update_slider_from_point(meta, x, y) {
                    push_action(meta.sticker_id, action);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 as i16) as i32;
            let y = ((lparam.0 >> 16) as i16) as i32;
            let mut close_menu = false;
            if let Ok(mut mm) = context_menu_meta().lock()
                && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
            {
                if meta.slider_drag.take().is_some() {
                    let _ = ReleaseCapture();
                    return LRESULT(0);
                }

                if let Some(index) = swatch_hit_test(meta, x, y)
                    && let Some(color) = meta.palette.get(index).copied()
                {
                    push_action(meta.sticker_id, ContextAction::SetGroupTheme(color));
                    close_menu = true;
                }

                if !close_menu && x < ROOT_WIDTH {
                    let root_h = (meta.items.len() as i32) * MENU_ROW_H;
                    if y >= 0 && y < root_h {
                        let idx = (y / MENU_ROW_H) as usize;
                        if let Some(item) = meta.items.get(idx)
                            && let MenuItemKind::Action(action) = &item.kind
                        {
                            push_action(meta.sticker_id, action.clone());
                            close_menu = true;
                        }
                    }
                }

                if !close_menu && x >= ROOT_WIDTH {
                    if let Some((child_index, _)) = submenu_item_at(meta, x, y)
                        && let Some(submenu_index) = meta.expanded_submenu
                        && let MenuItemKind::Submenu(children) = &meta.items[submenu_index].kind
                        && let Some(child) = children.get(child_index)
                        && let MenuItemKind::Action(action) = &child.kind
                    {
                        push_action(meta.sticker_id, action.clone());
                        close_menu = true;
                    }
                }
            }

            if close_menu {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let menu_font = create_menu_text_font();
            let old_menu_font = SelectObject(hdc, menu_font.into());
            if let Ok(mm) = context_menu_meta().lock()
                && let Some(meta) = mm.get(&(hwnd.0 as isize))
            {
                let full_h = menu_height(meta);
                let left_panel = RECT { left: 0, top: 0, right: ROOT_WIDTH, bottom: full_h };
                let right_panel = RECT { left: ROOT_WIDTH, top: 0, right: MENU_WIDTH, bottom: full_h };
                let divider = RECT { left: ROOT_WIDTH - 1, top: 0, right: ROOT_WIDTH, bottom: full_h };

                fill_rect_color(hdc, &left_panel, COLOR_BG_LEFT);
                fill_rect_color(hdc, &right_panel, COLOR_BG_RIGHT);
                fill_rect_color(hdc, &divider, COLOR_SEPARATOR);

                let _ = SetBkMode(hdc, TRANSPARENT);
                let _ = SetTextColor(hdc, COLORREF(COLOR_TEXT));

                for (index, item) in meta.items.iter().enumerate() {
                    let top = index as i32 * MENU_ROW_H;
                    let row = RECT { left: 0, top, right: ROOT_WIDTH, bottom: top + MENU_ROW_H };
                    match &item.kind {
                        MenuItemKind::Separator => {
                            let line = RECT {
                                left: row.left + 12,
                                top: row.top + MENU_ROW_H / 2,
                                right: row.right - 12,
                                bottom: row.top + MENU_ROW_H / 2 + 1,
                            };
                            fill_rect_color(hdc, &line, COLOR_SEPARATOR);
                        }
                        _ => {
                            let hovered = meta.hover_index == Some(index);
                            let expanded = meta.expanded_submenu == Some(index);
                            if hovered || expanded {
                                fill_rect_color(hdc, &row, if expanded { COLOR_ROW_ACTIVE } else { COLOR_ROW_HOVER });
                            }

                            let label = match &item.kind {
                                MenuItemKind::Submenu(_) => format!("{}  >", item.label),
                                _ => item.label.clone(),
                            };
                            draw_text(hdc, 12, top + 7, &label, COLOR_TEXT);
                        }
                    }
                }

                if let Some(submenu_index) = meta.expanded_submenu
                    && let MenuItemKind::Submenu(children) = &meta.items[submenu_index].kind
                {
                    let mut top = submenu_top(submenu_index);
                    for (child_index, child) in children.iter().enumerate() {
                        let height = item_height(child);
                        let rect = RECT { left: ROOT_WIDTH, top, right: MENU_WIDTH, bottom: top + height };
                        match &child.kind {
                            MenuItemKind::Action(_) => {
                                let hovered = meta.submenu_hover_index == Some(child_index);
                                if hovered {
                                    fill_rect_color(hdc, &rect, COLOR_ROW_HOVER);
                                }
                                draw_text(hdc, rect.left + 12, rect.top + 7, &child.label, COLOR_TEXT);
                            }
                            MenuItemKind::Separator => {
                                let line = RECT { left: rect.left + 12, top: rect.top + SEPARATOR_H / 2, right: rect.right - 12, bottom: rect.top + SEPARATOR_H / 2 + 1 };
                                fill_rect_color(hdc, &line, COLOR_SEPARATOR);
                            }
                            MenuItemKind::FilterSlider(spec) => {
                                let hovered = meta.submenu_hover_index == Some(child_index)
                                    || meta.slider_drag == Some(spec.key);
                                draw_slider_row(hdc, &rect, spec, filter_value(&meta.current_filters, spec.key), hovered);
                            }
                            MenuItemKind::Submenu(_) => {}
                        }
                        top += height;
                    }
                }

                if meta.show_theme_swatches && !meta.palette.is_empty() {
                    let top = meta.items.len() as i32 * MENU_ROW_H;
                    let panel = RECT { left: 0, top, right: ROOT_WIDTH, bottom: top + SWATCH_AREA_H };
                    fill_rect_color(hdc, &panel, COLOR_BG_LEFT);

                    let count = meta.palette.len() as i32;
                    let total_w = count * SWATCH_SIZE + (count - 1) * SWATCH_GAP;
                    let start_x = ((ROOT_WIDTH - total_w) / 2).max(8);
                    let swatch_top = top + 8;

                    for index in 0..meta.palette.len() {
                        let c = meta.palette[index] & 0x00FF_FFFF;
                        let b = (c & 0xFF) as u8;
                        let g = ((c >> 8) & 0xFF) as u8;
                        let r = ((c >> 16) & 0xFF) as u8;
                        let left = start_x + index as i32 * (SWATCH_SIZE + SWATCH_GAP);
                        let rect = RECT { left, top: swatch_top, right: left + SWATCH_SIZE, bottom: swatch_top + SWATCH_SIZE };
                        fill_rect_color(hdc, &rect, (r as u32) | ((g as u32) << 8) | ((b as u32) << 16));

                        if meta.swatch_hover_index == Some(index) {
                            let top_line = RECT { left: left - 1, top: swatch_top - 1, right: left + SWATCH_SIZE + 1, bottom: swatch_top };
                            let bottom_line = RECT { left: left - 1, top: swatch_top + SWATCH_SIZE, right: left + SWATCH_SIZE + 1, bottom: swatch_top + SWATCH_SIZE + 1 };
                            let left_line = RECT { left: left - 1, top: swatch_top - 1, right: left, bottom: swatch_top + SWATCH_SIZE + 1 };
                            let right_line = RECT { left: left + SWATCH_SIZE, top: swatch_top - 1, right: left + SWATCH_SIZE + 1, bottom: swatch_top + SWATCH_SIZE + 1 };
                            fill_rect_color(hdc, &top_line, COLOR_TEXT);
                            fill_rect_color(hdc, &bottom_line, COLOR_TEXT);
                            fill_rect_color(hdc, &left_line, COLOR_TEXT);
                            fill_rect_color(hdc, &right_line, COLOR_TEXT);
                        }
                    }
                }
            }
            let _ = SelectObject(hdc, old_menu_font);
            let _ = DeleteObject(menu_font.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = ReleaseCapture();
            if let Ok(mut mm) = context_menu_meta().lock() {
                mm.remove(&(hwnd.0 as isize));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
