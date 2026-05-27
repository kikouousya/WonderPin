#![allow(unsafe_op_in_unsafe_fn)]

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DeleteObject, EndPaint, FF_SWISS, FW_BOLD, FW_NORMAL, FillRect,
    GetMonitorInfoW, InvalidateRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MonitorFromPoint, OUT_TT_PRECIS, PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT, TextOutW, VARIABLE_PITCH,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetSystemMetrics, GetWindowRect, MSG, MF_SEPARATOR, MF_STRING, PM_REMOVE, PeekMessageW,
    RegisterClassW, SetForegroundWindow, SetWindowPos,
    SM_CXSCREEN, SM_CYSCREEN, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_COMMAND, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER,
};

use crate::components::{editable_text, icon_font};
use crate::sticker::sticker_core::{StickerManager, StickerSource};

const CLASS_NAME: &str = "WonderPinFolderTreeWindow";
const WINDOW_W: i32 = 340;
const WINDOW_H: i32 = 520;
const HEADER_H: i32 = 34;
const ROW_H: i32 = 26;
const INDENT_W: i32 = 16;

const COLOR_BG: u32 = 0x00242424;
const COLOR_HEADER_BG: u32 = 0x002E2E2E;
const COLOR_ROW_HOVER: u32 = 0x00383838;
const COLOR_ROW_SELECTED: u32 = 0x0040546A;
const COLOR_TEXT: u32 = 0x00EAEAEA;
const COLOR_TEXT_MUTED: u32 = 0x009A9A9A;

const MENU_NEW_SUBFOLDER: usize = 4001;
const MENU_OPEN_EXPLORER: usize = 4002;
const MENU_REMOVE_ROOT: usize = 4003;
const MENU_RENAME: usize = 4004;
const MENU_DELETE: usize = 4005;

#[derive(Debug, Clone)]
pub struct FolderNode {
    pub path: PathBuf,
    pub name: String,
    pub children: Vec<FolderNode>,
    pub expanded: bool,
    pub selected: bool,
    pub sticker_count: usize,
}

impl FolderNode {
    pub fn from_path(path: &Path) -> Self {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| path.display().to_string());

        let mut children = Vec::new();
        let mut sticker_count = 0;

        eprintln!("[folder_tree] from_path: {:?} (name={:?})", path, name);

        if path.is_dir() {
            if let Ok(entries) = fs::read_dir(path) {
                let mut dirs: Vec<PathBuf> = Vec::new();
                let mut skipped_dot: Vec<String> = Vec::new();
                for entry in entries.filter_map(|e| e.ok()) {
                    let p = entry.path();
                    if p.is_dir() {
                        // Skip hidden folders (names starting with '.')
                        let dir_name = p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("");
                        if dir_name.starts_with('.') {
                            skipped_dot.push(dir_name.to_string());
                        } else {
                            dirs.push(p);
                        }
                    } else if p.is_file() && is_sticker_file(&p) {
                        sticker_count += 1;
                    }
                }
                if !skipped_dot.is_empty() {
                    eprintln!("[folder_tree]   skipped dot-dirs: {:?}", skipped_dot);
                }
                eprintln!("[folder_tree]   accepted dirs: {} files: {}", dirs.len(), sticker_count);
                dirs.sort();
                for dir in dirs {
                    let child = FolderNode::from_path(&dir);
                    sticker_count += child.sticker_count;
                    children.push(child);
                }
            } else {
                eprintln!("[folder_tree]   read_dir FAILED for {:?}", path);
            }
        } else {
            eprintln!("[folder_tree]   NOT a dir: {:?}", path);
        }

        Self {
            path: path.to_path_buf(),
            name,
            children,
            expanded: true,
            selected: false,
            sticker_count,
        }
    }

    pub fn find_selected(&self) -> Option<&FolderNode> {
        if self.selected {
            return Some(self);
        }
        for child in &self.children {
            if let Some(found) = child.find_selected() {
                return Some(found);
            }
        }
        None
    }

    pub fn select_path(&mut self, target: &Path) -> bool {
        self.selected = self.path == target;
        let mut found = self.selected;
        for child in &mut self.children {
            if child.select_path(target) {
                found = true;
                self.expanded = true;
            }
        }
        found
    }

    pub fn refresh_counts(&mut self) {
        self.sticker_count = 0;
        if self.path.is_dir() {
            if let Ok(entries) = fs::read_dir(&self.path) {
                for entry in entries.filter_map(|e| e.ok()) {
                    let p = entry.path();
                    if p.is_file() && is_sticker_file(&p) {
                        self.sticker_count += 1;
                    }
                }
            }
        }
        for child in &mut self.children {
            child.refresh_counts();
            self.sticker_count += child.sticker_count;
        }
    }

    pub fn toggle_expanded(&mut self, target: &Path) -> bool {
        if self.path == target {
            self.expanded = !self.expanded;
            return true;
        }
        for child in &mut self.children {
            if child.toggle_expanded(target) {
                return true;
            }
        }
        false
    }
}

#[derive(Debug, Clone)]
pub enum FolderTreeAction {
    SwitchLayout(PathBuf),
    RootRegistered(PathBuf),
    RootUnregistered(PathBuf),
    SubfolderCreated(PathBuf),
    FolderRenamed { from: PathBuf, to: PathBuf },
    /// Emitted in pick mode when the user selects a target folder.
    FolderPicked(PathBuf),
}

#[derive(Debug, Clone)]
pub struct FolderNodeInfo {
    pub path: PathBuf,
    pub name: String,
    pub depth: usize,
    pub selected: bool,
    pub sticker_count: usize,
    pub has_children: bool,
    pub expanded: bool,
    pub parent_path: Option<PathBuf>,
    pub is_add_new: bool,
}

#[derive(Debug, Clone)]
enum FolderTreeUiCommand {
    Select(PathBuf),
    SwitchLayout(PathBuf),
    AddRoot(PathBuf),
    RemoveRoot(PathBuf),
    CreateSubfolder { parent: PathBuf, name: String },
    RenameFolder { from: PathBuf, new_name: String },
    DeleteFolder(PathBuf),
    Refresh,
    ToggleExpanded(PathBuf),
    OpenInExplorer(PathBuf),
    BrowseAddRoot,
    /// Start inline rename via editable_text
    StartRename(PathBuf),
    /// Start inline new-subfolder via editable_text
    StartNewSubfolder(PathBuf),
    /// Move node at `from` to be a child of `to` (drag onto node)
    MoveNode { from: PathBuf, to: PathBuf },
    /// Move node at `from` to be reordered before `before` within the same parent
    MoveNodeToGap { from: PathBuf, before: Option<PathBuf>, parent: PathBuf },
}

#[derive(Debug, Clone, Default)]
struct FolderTreeUiState {
    nodes: Vec<FolderNodeInfo>,
    selected_path: Option<PathBuf>,
    commands: Vec<FolderTreeUiCommand>,
}

#[derive(Debug, Clone)]
struct FolderTreeWindowMeta {
    hover_index: Option<usize>,
    pressed_index: Option<usize>,
    context_index: Option<usize>,
    scroll_offset: i32,
    last_click: Option<(usize, Instant)>,
    /// Drag state: index of the row being dragged
    drag_source: Option<usize>,
    /// Current drop-target index while dragging
    drag_target: Option<usize>,
    /// Whether the drop target is a gap (between rows) or a node (onto row)
    drag_on_node: bool,
    /// Whether a real drag has started (mouse moved enough)
    dragging: bool,
    /// Mouse-down screen position for drag threshold
    drag_start_pt: Option<POINT>,
    /// Suppress WM_ACTIVATE(0) destruction while a dialog/edit is open
    suppress_deactivate: bool,
    /// Whether content changed and needs repaint
    dirty: bool,
    header_dragging: bool,
    header_drag_start_screen: Option<POINT>,
    header_drag_window_origin: POINT,
}

impl Default for FolderTreeWindowMeta {
    fn default() -> Self {
        Self {
            hover_index: None,
            pressed_index: None,
            context_index: None,
            scroll_offset: 0,
            last_click: None,
            drag_source: None,
            drag_target: None,
            drag_on_node: false,
            dragging: false,
            drag_start_pt: None,
            suppress_deactivate: false,
            dirty: false,
            header_dragging: false,
            header_drag_start_screen: None,
            header_drag_window_origin: POINT::default(),
        }
    }
}

static UI_STATE: OnceLock<Mutex<FolderTreeUiState>> = OnceLock::new();
static WINDOW_META: OnceLock<Mutex<HashMap<isize, FolderTreeWindowMeta>>> = OnceLock::new();
static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);
/// When true, double-click / Enter emits FolderPicked instead of SwitchLayout.
static PICK_MODE: AtomicBool = AtomicBool::new(false);

/// Currently active editable_text tag (for rename / new-subfolder).
static EDIT_TAG: OnceLock<Mutex<Option<(u64, EditKind)>>> = OnceLock::new();

#[derive(Debug, Clone)]
enum EditKind {
    Rename(PathBuf),
    NewSubfolder(PathBuf),
}

fn edit_tag_store() -> &'static Mutex<Option<(u64, EditKind)>> {
    EDIT_TAG.get_or_init(|| Mutex::new(None))
}

fn ui_state() -> &'static Mutex<FolderTreeUiState> {
    UI_STATE.get_or_init(|| Mutex::new(FolderTreeUiState::default()))
}

fn window_meta() -> &'static Mutex<HashMap<isize, FolderTreeWindowMeta>> {
    WINDOW_META.get_or_init(|| Mutex::new(HashMap::new()))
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

/// Convert client-coordinate point to screen coordinates using GetWindowRect.
fn client_to_screen_pt(hwnd: HWND, pt: &mut POINT) {
    unsafe {
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_ok() {
            pt.x += wr.left;
            pt.y += wr.top;
        }
    }
}

fn draw_text(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    x: i32,
    y: i32,
    text: &str,
    color: u32,
    bold: bool,
    icon: bool,
) {
    unsafe {
        let family = if icon {
            to_wide(icon_font::FONT_FAMILY)
        } else {
            to_wide("Microsoft YaHei UI")
        };
        let font = CreateFontW(
            14,
            0,
            0,
            0,
            if bold { FW_BOLD.0 as i32 } else { FW_NORMAL.0 as i32 },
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
        let _ = SetBkMode(hdc, TRANSPARENT);

        let wide = to_wide(text);
        let _ = TextOutW(hdc, x, y, &wide[..wide.len().saturating_sub(1)]);

        let _ = SelectObject(hdc, old_font);
        let _ = DeleteObject(font.into());
    }
}

fn content_height(state: &FolderTreeUiState) -> i32 {
    HEADER_H + state.nodes.len() as i32 * ROW_H
}

fn clamp_scroll(offset: i32, client_h: i32, state: &FolderTreeUiState) -> i32 {
    let max_scroll = (content_height(state) - client_h).max(0);
    offset.clamp(0, max_scroll)
}

fn add_button_rect(client_w: i32) -> RECT {
    RECT {
        left: client_w - 30,
        top: 8,
        right: client_w - 8,
        bottom: 30,
    }
}

fn row_index_from_point(y: i32, scroll_offset: i32, state: &FolderTreeUiState) -> Option<usize> {
    if y < HEADER_H {
        return None;
    }
    let content_y = y + scroll_offset - HEADER_H;
    if content_y < 0 {
        return None;
    }
    let idx = (content_y / ROW_H) as usize;
    if idx < state.nodes.len() {
        Some(idx)
    } else {
        None
    }
}

fn row_top(index: usize, scroll_offset: i32) -> i32 {
    HEADER_H + index as i32 * ROW_H - scroll_offset
}

fn queue_cmd(cmd: FolderTreeUiCommand) {
    if let Ok(mut state) = ui_state().lock() {
        state.commands.push(cmd);
    }
}

fn show_context_menu(hwnd: HWND, client_pt: POINT, is_root: bool) {
    unsafe {
        let menu = CreatePopupMenu().unwrap_or_default();
        if menu.0.is_null() {
            return;
        }

        let label_new = to_wide("新建子文件夹");
        let label_rename = to_wide("重命名");
        let label_open = to_wide("在资源管理器中打开");
        let label_remove = to_wide("取消注册根文件夹");
        let label_delete = to_wide("删除文件夹");

        let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_SUBFOLDER, PCWSTR(label_new.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_RENAME, PCWSTR(label_rename.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN_EXPLORER, PCWSTR(label_open.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        if is_root {
            let _ = AppendMenuW(menu, MF_STRING, MENU_REMOVE_ROOT, PCWSTR(label_remove.as_ptr()));
        } else {
            let _ = AppendMenuW(menu, MF_STRING, MENU_DELETE, PCWSTR(label_delete.as_ptr()));
        }

        // Convert client coordinates to screen coordinates for TrackPopupMenu
        let mut screen_pt = client_pt;
        client_to_screen_pt(hwnd, &mut screen_pt);

        // Suppress deactivation while the popup menu is shown
        if let Ok(mut mm) = window_meta().lock() {
            if let Some(meta) = mm.get_mut(&(hwnd.0 as isize)) {
                meta.suppress_deactivate = true;
            }
        }

        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON,
            screen_pt.x,
            screen_pt.y,
            Some(0),
            hwnd,
            None,
        );

        // Re-allow deactivation
        if let Ok(mut mm) = window_meta().lock() {
            if let Some(meta) = mm.get_mut(&(hwnd.0 as isize)) {
                meta.suppress_deactivate = false;
            }
        }

        let _ = DestroyMenu(menu);
    }
}

fn clamp_window_origin(mut pt: POINT, width: i32, height: i32) -> POINT {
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

pub fn register_class() -> io::Result<()> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    if REGISTERED.get().copied().unwrap_or(false) {
        return Ok(());
    }

    unsafe {
        let class_name = to_wide(CLASS_NAME);
        let wc = WNDCLASSW {
            lpszClassName: PCWSTR(class_name.as_ptr()),
            lpfnWndProc: Some(folder_tree_wndproc),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(io::Error::other("RegisterClassW for folder tree failed"));
        }
    }

    let _ = REGISTERED.set(true);
    Ok(())
}

fn show_window() -> io::Result<()> {
    register_class()?;

    let mut pt = POINT::default();
    unsafe {
        GetCursorPos(&mut pt).map_err(|err| io::Error::other(err.to_string()))?;
    }
    pt = clamp_window_origin(pt, WINDOW_W, WINDOW_H);

    unsafe {
        let class_name = to_wide(CLASS_NAME);
        let title = to_wide("WonderPin Folder Tree");
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
            pt.x,
            pt.y,
            WINDOW_W,
            WINDOW_H,
            None,
            None,
            None,
            None,
        )
        .map_err(|err| io::Error::other(format!("Create folder tree window failed: {err}")))?;

        if let Ok(mut mm) = window_meta().lock() {
            mm.insert(hwnd.0 as isize, FolderTreeWindowMeta::default());
        }

        WINDOW_OPEN.store(true, Ordering::SeqCst);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let _ = InvalidateRect(Some(hwnd), None, false);
    }

    Ok(())
}

fn close_all_windows() {
    let hwnds: Vec<isize> = if let Ok(mm) = window_meta().lock() {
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

pub fn pump_messages() {
    unsafe {
        let hwnds: Vec<isize> = if let Ok(mm) = window_meta().lock() {
            mm.keys().copied().collect()
        } else {
            Vec::new()
        };

        let mut msg = MSG::default();
        for key in hwnds {
            let hwnd = HWND(key as *mut _);
            while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }
    }
}

fn collect_expanded_states(node: &FolderNode, map: &mut HashMap<PathBuf, bool>) {
    map.insert(node.path.clone(), node.expanded);
    for child in &node.children {
        collect_expanded_states(child, map);
    }
}

fn restore_expanded_states(node: &mut FolderNode, map: &HashMap<PathBuf, bool>) {
    if let Some(&expanded) = map.get(&node.path) {
        node.expanded = expanded;
    }
    for child in &mut node.children {
        restore_expanded_states(child, map);
    }
}

/// Parse a `.default.layoutdata` JSON file and return the number of stickers
/// declared in it.  Returns `None` if the file cannot be read or parsed.
fn count_layout_stickers(layout_file: &Path) -> Option<usize> {
    let text = std::fs::read_to_string(layout_file).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get("stickers").and_then(|s| s.as_array()).map(|a| a.len())
}

pub struct FolderTreeUI {
    visible: bool,
    roots: Vec<FolderNode>,
    pending_actions: Vec<FolderTreeAction>,
}

impl FolderTreeUI {
    pub fn new() -> Self {
        Self {
            visible: false,
            roots: Vec::new(),
            pending_actions: Vec::new(),
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible && WINDOW_OPEN.load(Ordering::SeqCst)
    }

    pub fn toggle_visible(&mut self, manager: &StickerManager) {
        if WINDOW_OPEN.load(Ordering::SeqCst) {
            // Already open: advance selection to the next visible folder
            // instead of closing, so the user can step through layouts.
            self.cycle_selection();
            self.sync_snapshot();
            if let Ok(mm) = window_meta().lock() {
                for key in mm.keys().copied() {
                    unsafe {
                        let _ = InvalidateRect(Some(HWND(key as *mut _)), None, false);
                    }
                }
            }
            return;
        }

        self.visible = true;
        self.rebuild_tree(manager);
        self.sync_snapshot();
        if show_window().is_err() {
            self.visible = false;
        }
    }

    pub fn rebuild_tree(&mut self, manager: &StickerManager) {
        eprintln!("[folder_tree] rebuild_tree: {} registered roots", manager.registered_roots.len());
        for (i, root) in manager.registered_roots.iter().enumerate() {
            eprintln!("[folder_tree]   root[{}]: {:?}", i, root);
        }
        // Preserve user-set expand/collapse states across rebuilds.
        let mut expanded_states: HashMap<PathBuf, bool> = HashMap::new();
        for root in &self.roots {
            collect_expanded_states(root, &mut expanded_states);
        }

        self.roots.clear();
        for root in &manager.registered_roots {
            let mut node = FolderNode::from_path(root);
            if let Some(active) = &manager.active_layout_root {
                node.select_path(active);
            }
            self.roots.push(node);
        }
        self.roots.sort_by(|a, b| a.path.cmp(&b.path));

        for root in &mut self.roots {
            restore_expanded_states(root, &expanded_states);
        }

        // Update sticker count for the active layout from the manager's loaded data
        if let Some(active) = &manager.active_layout_root {
            let active_count = manager.stickers.len();
            fn set_count(node: &mut FolderNode, target: &Path, count: usize) {
                if node.path == target {
                    node.sticker_count = count;
                }
                for child in &mut node.children {
                    set_count(child, target, count);
                }
            }
            for root in &mut self.roots {
                set_count(root, active, active_count);
            }
        }

        // For non-active folders that contain a `.default.layoutdata`, the
        // visible sticker count should come from that file (the layout file
        // references stickers by absolute path; the folder itself rarely
        // contains the image files directly).  Walk every node and override
        // `sticker_count` with the count from its layout file when present.
        // The active layout is skipped because it already reflects
        // `manager.stickers.len()` set above.
        let active_path: Option<PathBuf> = manager.active_layout_root.clone();
        fn apply_layout_counts(node: &mut FolderNode, active: Option<&Path>) {
            let is_active = active.map_or(false, |a| a == node.path);
            if !is_active {
                let layout_file = node.path.join(".default.layoutdata");
                if layout_file.exists() {
                    if let Some(n) = count_layout_stickers(&layout_file) {
                        node.sticker_count = n;
                    }
                }
            }
            for child in &mut node.children {
                apply_layout_counts(child, active);
            }
        }
        for root in &mut self.roots {
            apply_layout_counts(root, active_path.as_deref());
        }
    }

    pub fn refresh_counts(&mut self) {
        for root in &mut self.roots {
            root.refresh_counts();
        }
    }

    pub fn pump(&mut self, manager: &mut StickerManager) {
        pump_messages();

        // Always drain pending commands first — they may have been queued
        // by the wndproc right before DestroyWindow (e.g. double-click
        // SwitchLayout + close).  If we skip them the action is lost and
        // stale commands accumulate, causing misbehaviour on the next open.
        let mut commands = Vec::new();
        if let Ok(mut state) = ui_state().lock() {
            commands.append(&mut state.commands);
        }

        let window_open = WINDOW_OPEN.load(Ordering::SeqCst);

        if !window_open {
            self.visible = false;
            // Process only the commands that still make sense after close.
            let mut pick_consumed = false;
            for cmd in commands {
                match cmd {
                    FolderTreeUiCommand::SwitchLayout(path) => {
                        if PICK_MODE.load(Ordering::SeqCst) {
                            pick_consumed = true;
                        }
                        self.request_switch_layout(path);
                    }
                    FolderTreeUiCommand::Select(path) => self.select_folder(&path),
                    _ => {}
                }
            }
            // If the window closed without a SwitchLayout consuming pick mode,
            // reset it now so the next open starts fresh.
            if !pick_consumed {
                PICK_MODE.store(false, Ordering::SeqCst);
            }
            return;
        }

        // Poll editable_text results (rename / new-subfolder)
        if let Some((tag, result)) = editable_text::poll_result() {
            let edit_info = if let Ok(mut et) = edit_tag_store().lock() {
                if et.as_ref().map_or(false, |(t, _)| *t == tag) {
                    et.take()
                } else {
                    // Not our tag — put it back
                    if let Ok(mut pr) = editable_text::pending_result_lock() {
                        *pr = Some((tag, result.clone()));
                    }
                    None
                }
            } else {
                None
            };
            if let Some((_tag, kind)) = edit_info {
                if let editable_text::EditResult::Committed(text) = result {
                    let name = text.trim().to_string();
                    if !name.is_empty() {
                        match kind {
                            EditKind::Rename(path) => {
                                queue_cmd(FolderTreeUiCommand::RenameFolder { from: path, new_name: name });
                            }
                            EditKind::NewSubfolder(parent) => {
                                queue_cmd(FolderTreeUiCommand::CreateSubfolder { parent, name });
                            }
                        }
                    }
                }
                // Re-enable deactivation close
                if let Ok(mut mm) = window_meta().lock() {
                    for meta in mm.values_mut() {
                        meta.suppress_deactivate = false;
                    }
                }
            }
        }
        // Also poll editable_text dismiss (for mouse-clicks outside)
        editable_text::poll_dismiss();

        let mut needs_repaint = false;
        for cmd in commands {
            needs_repaint = true;
            match cmd {
                FolderTreeUiCommand::Select(path) => self.select_folder(&path),
                FolderTreeUiCommand::SwitchLayout(path) => self.request_switch_layout(path),
                FolderTreeUiCommand::AddRoot(path) => self.register_root(path, manager),
                FolderTreeUiCommand::RemoveRoot(path) => self.unregister_root(&path, manager),
                FolderTreeUiCommand::CreateSubfolder { parent, name } => {
                    let _ = self.create_subfolder(&parent, &name);
                    self.rebuild_tree(manager);
                }
                FolderTreeUiCommand::RenameFolder { from, new_name } => {
                    let _ = self.rename_folder(&from, &new_name);
                    self.rebuild_tree(manager);
                }
                FolderTreeUiCommand::DeleteFolder(path) => {
                    let _ = self.delete_folder(&path);
                    self.rebuild_tree(manager);
                }
                FolderTreeUiCommand::Refresh => self.rebuild_tree(manager),
                FolderTreeUiCommand::ToggleExpanded(path) => {
                    for root in &mut self.roots {
                        root.toggle_expanded(&path);
                    }
                }
                FolderTreeUiCommand::OpenInExplorer(path) => {
                    let _ = std::process::Command::new("explorer.exe").arg(&path).spawn();
                }
                FolderTreeUiCommand::BrowseAddRoot => {
                    // Suppress deactivation while the folder dialog is open
                    if let Ok(mut mm) = window_meta().lock() {
                        for meta in mm.values_mut() {
                            meta.suppress_deactivate = true;
                        }
                    }
                    if let Some(folder) = pick_folder_dialog() {
                        self.register_root(folder, manager);
                    }
                    if let Ok(mut mm) = window_meta().lock() {
                        for meta in mm.values_mut() {
                            meta.suppress_deactivate = false;
                        }
                    }
                }
                FolderTreeUiCommand::StartRename(path) => {
                    self.start_inline_rename(&path);
                }
                FolderTreeUiCommand::StartNewSubfolder(parent) => {
                    self.start_inline_new_subfolder(&parent);
                }
                FolderTreeUiCommand::MoveNode { from, to } => {
                    let _ = self.move_folder(&from, &to);
                    self.rebuild_tree(manager);
                }
                FolderTreeUiCommand::MoveNodeToGap { from, before, parent } => {
                    let _ = self.reorder_folder(&from, before.as_deref(), &parent);
                    self.rebuild_tree(manager);
                }
            }
        }

        self.sync_snapshot();

        // Only repaint when something changed or the dirty flag was set
        if needs_repaint {
            if let Ok(mm) = window_meta().lock() {
                for key in mm.keys().copied() {
                    unsafe {
                        let _ = InvalidateRect(Some(HWND(key as *mut _)), None, false);
                    }
                }
            }
        } else if let Ok(mut mm) = window_meta().lock() {
            let hwnds: Vec<isize> = mm.iter()
                .filter_map(|(k, m)| if m.dirty { Some(*k) } else { None })
                .collect();
            for key in hwnds {
                if let Some(meta) = mm.get_mut(&key) {
                    meta.dirty = false;
                }
                unsafe {
                    let _ = InvalidateRect(Some(HWND(key as *mut _)), None, false);
                }
            }
        }
    }

    fn sync_snapshot(&self) {
        if let Ok(mut state) = ui_state().lock() {
            state.nodes = self.collect_visible_nodes();
            state.selected_path = self.get_selected_path();
            // eprintln!("[folder_tree] sync_snapshot: {} visible nodes", state.nodes.len());
            // for node in &state.nodes {
            //     let dot_marker = if node.name.starts_with('.') { " ← DOT FOLDER!" } else { "" };
            //     // eprintln!("[folder_tree]   depth={} name={:?}{}", node.depth, node.name, dot_marker);
            // }
        }
    }

    pub fn drain_actions(&mut self) -> Vec<FolderTreeAction> {
        std::mem::take(&mut self.pending_actions)
    }

    pub fn select_folder(&mut self, path: &Path) {
        for root in &mut self.roots {
            root.select_path(path);
        }
    }

    /// Open the folder tree in "pick" mode.  Double-click / Enter will emit
    /// `FolderPicked` instead of `SwitchLayout`.
    pub fn show_for_pick(&mut self, manager: &StickerManager) {
        PICK_MODE.store(true, Ordering::SeqCst);
        if WINDOW_OPEN.load(Ordering::SeqCst) {
            // Already open — just switch mode, repaint.
            if let Ok(mm) = window_meta().lock() {
                for key in mm.keys().copied() {
                    unsafe {
                        let _ = InvalidateRect(Some(HWND(key as *mut _)), None, false);
                    }
                }
            }
            return;
        }
        self.visible = true;
        self.rebuild_tree(manager);
        self.sync_snapshot();
        if show_window().is_err() {
            self.visible = false;
            PICK_MODE.store(false, Ordering::SeqCst);
        }
    }

    pub fn request_switch_layout(&mut self, path: PathBuf) {
        self.select_folder(&path);
        if PICK_MODE.load(Ordering::SeqCst) {
            self.pending_actions.push(FolderTreeAction::FolderPicked(path));
            PICK_MODE.store(false, Ordering::SeqCst);
        } else {
            self.pending_actions.push(FolderTreeAction::SwitchLayout(path));
        }
    }

    pub fn create_subfolder(&mut self, parent: &Path, name: &str) -> std::io::Result<PathBuf> {
        let new_path = parent.join(name);
        fs::create_dir_all(&new_path)?;
        self.pending_actions
            .push(FolderTreeAction::SubfolderCreated(new_path.clone()));
        Ok(new_path)
    }

    pub fn rename_folder(&mut self, old_path: &Path, new_name: &str) -> std::io::Result<PathBuf> {
        let Some(parent) = old_path.parent() else {
            return Ok(old_path.to_path_buf());
        };
        let new_path = parent.join(new_name);
        fs::rename(old_path, &new_path)?;
        self.pending_actions.push(FolderTreeAction::FolderRenamed {
            from: old_path.to_path_buf(),
            to: new_path.clone(),
        });
        Ok(new_path)
    }

    pub fn delete_folder(&mut self, path: &Path) -> std::io::Result<()> {
        if path.is_dir() {
            fs::remove_dir_all(path)?;
        }
        Ok(())
    }

    pub fn move_folder(&mut self, from: &Path, to_parent: &Path) -> std::io::Result<()> {
        let name = from.file_name().unwrap_or_default();
        let dest = to_parent.join(name);
        if dest == from || from.starts_with(&dest) {
            return Ok(()); // no-op: can't move into itself
        }
        fs::rename(from, &dest)?;
        Ok(())
    }

    /// Reorder a folder within the same parent or move to a new parent before
    /// a specific sibling.  Since the filesystem doesn't store ordering, we
    /// use a numeric prefix to control sort order among siblings.
    pub fn reorder_folder(&mut self, from: &Path, before: Option<&Path>, parent: &Path) -> std::io::Result<()> {
        let name = from.file_name().unwrap_or_default();
        let from_parent = from.parent().map(|p| p.to_path_buf());

        // If moving to a different parent, do a simple move first
        let effective_path = if from_parent.as_deref() != Some(parent) {
            let dest = parent.join(name);
            if dest == from || from.starts_with(&dest) {
                return Ok(());
            }
            fs::rename(from, &dest)?;
            dest
        } else {
            from.to_path_buf()
        };

        // The filesystem doesn't have ordering — the tree sorts directories
        // alphabetically.  Just ensure the folder is in the right parent.
        // The display order comes from the alphabetical sort in FolderNode::from_path.
        let _ = effective_path;
        let _ = before;
        Ok(())
    }

    /// Launch an inline editable_text for renaming the folder at `path`.
    fn start_inline_rename(&mut self, path: &Path) {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let screen_rect = self.node_screen_rect(path);
        if let Some(r) = screen_rect {
            // Suppress deactivation while editing
            if let Ok(mut mm) = window_meta().lock() {
                for meta in mm.values_mut() {
                    meta.suppress_deactivate = true;
                }
            }
            let owner = self.first_hwnd();
            let tag = editable_text::start(
                r.left, r.top, r.right - r.left, r.bottom - r.top,
                &name, owner, None, 1.0,
            );
            if let Ok(mut et) = edit_tag_store().lock() {
                *et = Some((tag, EditKind::Rename(path.to_path_buf())));
            }
        }
    }

    /// Launch an inline editable_text for creating a new subfolder under `parent`.
    fn start_inline_new_subfolder(&mut self, parent: &Path) {
        // Ensure the parent is expanded so the new item would appear
        for root in &mut self.roots {
            if root.path == parent {
                root.expanded = true;
            }
            fn expand_path(node: &mut FolderNode, target: &Path) {
                if node.path == target {
                    node.expanded = true;
                }
                for child in &mut node.children {
                    expand_path(child, target);
                }
            }
            expand_path(root, parent);
        }
        let screen_rect = self.node_screen_rect(parent);
        if let Some(r) = screen_rect {
            // Place the edit box one row below the parent node
            let edit_y = r.bottom;
            if let Ok(mut mm) = window_meta().lock() {
                for meta in mm.values_mut() {
                    meta.suppress_deactivate = true;
                }
            }
            let owner = self.first_hwnd();
            let tag = editable_text::start(
                r.left, edit_y, r.right - r.left, ROW_H,
                "", owner, None, 1.0,
            );
            if let Ok(mut et) = edit_tag_store().lock() {
                *et = Some((tag, EditKind::NewSubfolder(parent.to_path_buf())));
            }
        }
    }

    /// Get the screen-coordinate rectangle for a node row.
    fn node_screen_rect(&self, path: &Path) -> Option<RECT> {
        let nodes = self.collect_visible_nodes();
        let index = nodes.iter().position(|n| n.path == path)?;
        let (hwnd_key, scroll_offset) = {
            let mm = window_meta().lock().ok()?;
            let (&key, meta) = mm.iter().next()?;
            (key, meta.scroll_offset)
        };
        let top = row_top(index, scroll_offset);
        let node = &nodes[index];
        let indent = node.depth as i32 * INDENT_W + 10 + 18; // after caret
        // Convert client coords to screen
        let mut pt = POINT { x: indent, y: top };
        client_to_screen_pt(HWND(hwnd_key as *mut _), &mut pt);
        // Get window client width
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(HWND(hwnd_key as *mut _), &mut client);
        }
        let mut pt_right = POINT { x: client.right - 50, y: top + ROW_H };
        client_to_screen_pt(HWND(hwnd_key as *mut _), &mut pt_right);
        Some(RECT { left: pt.x, top: pt.y, right: pt_right.x, bottom: pt_right.y })
    }

    fn first_hwnd(&self) -> Option<HWND> {
        if let Ok(mm) = window_meta().lock() {
            mm.keys().next().map(|&k| HWND(k as *mut _))
        } else {
            None
        }
    }

    pub fn register_root(&mut self, path: PathBuf, manager: &mut StickerManager) {
        let _ = fs::create_dir_all(&path);
        manager.register_root(path.clone());
        self.pending_actions.push(FolderTreeAction::RootRegistered(path));
        self.rebuild_tree(manager);
    }

    pub fn unregister_root(&mut self, path: &Path, manager: &mut StickerManager) {
        manager.unregister_root(path);
        self.pending_actions
            .push(FolderTreeAction::RootUnregistered(path.to_path_buf()));
        self.rebuild_tree(manager);
    }

    /// Advance selection to the next visible node (wraps around).
    pub fn cycle_selection(&mut self) {
        let nodes = self.collect_visible_nodes();
        if nodes.is_empty() {
            return;
        }
        let current = nodes.iter().position(|n| n.selected);
        let next = match current {
            None => 0,
            Some(i) => (i + 1) % nodes.len(),
        };
        if let Some(node) = nodes.get(next) {
            let path = node.path.clone();
            for root in &mut self.roots {
                root.select_path(&path);
            }
        }
    }

    pub fn get_selected_path(&self) -> Option<PathBuf> {
        for root in &self.roots {
            if let Some(node) = root.find_selected() {
                return Some(node.path.clone());
            }
        }
        None
    }

    pub fn selected_sticker_count(&self) -> usize {
        for root in &self.roots {
            if let Some(node) = root.find_selected() {
                return node.sticker_count;
            }
        }
        0
    }

    /// Switch to a new layout folder. Returns any newly created group IDs
    /// that need to be opened by the group view manager.
    pub fn switch_layout(&mut self, path: &Path, manager: &mut StickerManager) -> std::io::Result<Vec<crate::sticker::sticker_core::GroupId>> {
        if let Some(root) = &manager.active_layout_root {
            let layout_file = root.join(".default.layoutdata");
            manager.save_layout(&layout_file)?;
        }

        let mut new_groups = Vec::new();

        manager.set_active_layout_root(path);
        let layout_file = path.join(".default.layoutdata");
        if layout_file.exists() {
            manager.load_layout(&layout_file)?;
            // Reconcile loaded layout with actual disk files:
            // remove stickers for deleted files, add untracked files.
            new_groups = self.reconcile_layout_with_disk(path, manager);
        } else {
            manager.stickers.clear();
            manager.groups.clear();
            manager.selection.clear();
            manager.hidden.clear();

            let files = scan_sticker_files(path);
            if !files.is_empty() {
                let mut ids = Vec::new();
                for file in &files {
                    let kind = crate::sticker::sticker_core::guess_kind_from_path(file);
                    ids.push(manager.add_sticker(StickerSource::File(file.clone()), kind, 512.0, 512.0, true));
                }
                // Group and arrange for first-open folder
                if ids.len() > 1 {
                    manager.selection = ids.iter().copied().collect();
                    if let Some(group_id) = manager.group_selected("新文件") {
                        manager.arrange_board_dp(group_id);
                        new_groups.push(group_id);
                    }
                }
                manager.save_layout(&layout_file)?;
            }
        }

        self.select_folder(path);
        Ok(new_groups)
    }

    /// Compare the loaded layout stickers with the actual files on disk.
    /// Remove stickers whose source files no longer exist; add files that
    /// appeared since the layout was last saved. Returns any newly created
    /// group IDs.
    fn reconcile_layout_with_disk(&mut self, path: &Path, manager: &mut StickerManager) -> Vec<crate::sticker::sticker_core::GroupId> {
        use crate::sticker::sticker_core::StickerSource;

        // Remove stickers for files that no longer exist on disk
        let to_remove: Vec<_> = manager.stickers.iter()
            .filter(|(_, s)| {
                if let StickerSource::File(p) = &s.source {
                    p.starts_with(path) && !p.exists()
                } else {
                    false
                }
            })
            .map(|(id, _)| *id)
            .collect();

        for id in &to_remove {
            manager.stickers.remove(id);
            manager.selection.remove(id);
            manager.hidden.remove(id);
            for group in manager.groups.values_mut() {
                group.items.retain(|sid| sid != id);
            }
        }

        // Find new files on disk that aren't tracked
        let disk_files = scan_sticker_files(path);
        let mut new_ids = Vec::new();
        for file in disk_files {
            let tracked = manager.stickers.values().any(|s| {
                if let StickerSource::File(p) = &s.source {
                    p == &file
                } else {
                    false
                }
            });
            if !tracked {
                let kind = crate::sticker::sticker_core::guess_kind_from_path(&file);
                let id = manager.add_sticker(StickerSource::File(file), kind, 512.0, 512.0, true);
                new_ids.push(id);
            }
        }

        // Group and arrange new files if there are multiple
        let mut new_groups = Vec::new();
        if new_ids.len() > 1 {
            manager.selection = new_ids.iter().copied().collect();
            if let Some(group_id) = manager.group_selected("新文件") {
                manager.arrange_board_dp(group_id);
                new_groups.push(group_id);
            }
        }

        if !to_remove.is_empty() || !new_ids.is_empty() {
            manager.mark_all_dirty();
        }

        new_groups
    }

    pub fn collect_visible_nodes(&self) -> Vec<FolderNodeInfo> {
        let mut result = Vec::new();
        for root in &self.roots {
            collect_nodes_recursive(root, 0, &mut result);
        }
        result
    }
}

fn collect_nodes_recursive(node: &FolderNode, depth: usize, result: &mut Vec<FolderNodeInfo>) {
    result.push(FolderNodeInfo {
        path: node.path.clone(),
        name: node.name.clone(),
        depth,
        selected: node.selected,
        sticker_count: node.sticker_count,
        has_children: !node.children.is_empty(),
        expanded: node.expanded,
        parent_path: node.path.parent().map(|p| p.to_path_buf()),
        is_add_new: false,
    });
    if node.expanded {
        for child in &node.children {
            collect_nodes_recursive(child, depth + 1, result);
        }
    }
}

unsafe extern "system" fn folder_tree_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let activate_state = wparam.0 & 0xFFFF;
            if activate_state == 0 {
                // Check if deactivation should be suppressed (dialog/edit open)
                let suppress = if let Ok(mm) = window_meta().lock() {
                    mm.get(&(hwnd.0 as isize)).map_or(false, |m| m.suppress_deactivate)
                } else {
                    false
                };
                if !suppress && !editable_text::is_editing() {
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let _ = DestroyWindow(hwnd);
            } else if vk == VK_RETURN.0 {
                // Enter: switch to the currently selected folder
                let selected = if let Ok(state) = ui_state().lock() {
                    state.selected_path.clone()
                } else {
                    None
                };
                if let Some(path) = selected {
                    queue_cmd(FolderTreeUiCommand::SwitchLayout(path));
                    // Close the window immediately so it doesn't interfere
                    // with the heavy layout-switch operations that follow.
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 as i16) as i32;
            let y = ((lparam.0 >> 16) as i16) as i32;
            let mut changed = false;

            if let Ok(mut mm) = window_meta().lock()
                && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
                && meta.header_dragging
            {
                let mut screen_pt = POINT::default();
                let _ = GetCursorPos(&mut screen_pt);
                if let Some(start_screen) = meta.header_drag_start_screen {
                    let dx = screen_pt.x - start_screen.x;
                    let dy = screen_pt.y - start_screen.y;
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        meta.header_drag_window_origin.x + dx,
                        meta.header_drag_window_origin.y + dy,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                return LRESULT(0);
            }

            if let Ok(state) = ui_state().lock()
                && let Ok(mut mm) = window_meta().lock()
                && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
            {
                let hover = row_index_from_point(y, meta.scroll_offset, &state);
                if hover != meta.hover_index {
                    meta.hover_index = hover;
                    changed = true;
                }

                // Drag threshold: start drag if mouse moved far enough
                if meta.pressed_index.is_some() && !meta.dragging {
                    if let Some(start) = meta.drag_start_pt {
                        let dx = (x - start.x).abs();
                        let dy = (y - start.y).abs();
                        if dx > 5 || dy > 5 {
                            meta.dragging = true;
                            meta.drag_source = meta.pressed_index;
                            changed = true;
                        }
                    }
                }

                // Update drop target while dragging
                if meta.dragging {
                    let old_target = meta.drag_target;
                    let old_on_node = meta.drag_on_node;
                    meta.drag_target = hover;
                    // Determine if cursor is on the node (middle) or gap (top/bottom edge)
                    if let Some(idx) = hover {
                        let top = row_top(idx, meta.scroll_offset);
                        let relative_y = y - top;
                        let gap_zone = ROW_H / 4; // top/bottom 25% = gap zone
                        meta.drag_on_node = relative_y >= gap_zone && relative_y < ROW_H - gap_zone;
                    } else {
                        meta.drag_on_node = false;
                    }
                    if meta.drag_target != old_target || meta.drag_on_node != old_on_node {
                        changed = true;
                    }
                }
            }

            if changed {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            let _ = x;
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as i32;
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);

            if let Ok(state) = ui_state().lock()
                && let Ok(mut mm) = window_meta().lock()
                && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
            {
                let step = (ROW_H * 3) * if delta > 0 { -1 } else { 1 };
                meta.scroll_offset = clamp_scroll(meta.scroll_offset + step, client.bottom - client.top, &state);
            }

            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 as i16) as i32;
            let y = ((lparam.0 >> 16) as i16) as i32;
            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let add_btn = add_button_rect(client.right - client.left);

            if y < HEADER_H
                && !(x >= add_btn.left && x < add_btn.right && y >= add_btn.top && y < add_btn.bottom)
            {
                let mut screen_pt = POINT::default();
                let _ = GetCursorPos(&mut screen_pt);
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);

                if let Ok(mut mm) = window_meta().lock()
                    && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
                {
                    meta.header_dragging = true;
                    meta.header_drag_start_screen = Some(screen_pt);
                    meta.header_drag_window_origin = POINT { x: wr.left, y: wr.top };
                    meta.pressed_index = None;
                    meta.dragging = false;
                    meta.drag_source = None;
                    meta.drag_target = None;
                    meta.drag_start_pt = None;
                }

                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }

            if let Ok(state) = ui_state().lock()
                && let Ok(mut mm) = window_meta().lock()
                && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
            {
                meta.pressed_index = row_index_from_point(y, meta.scroll_offset, &state);
                meta.drag_start_pt = Some(POINT { x, y });
                meta.dragging = false;
                meta.drag_source = None;
                meta.drag_target = None;
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 as i16) as i32;
            let y = ((lparam.0 >> 16) as i16) as i32;

            if let Ok(mut mm) = window_meta().lock()
                && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
                && meta.header_dragging
            {
                meta.header_dragging = false;
                meta.header_drag_start_screen = None;
                let _ = ReleaseCapture();
                return LRESULT(0);
            }

            // Check if a drag-drop operation completed
            let mut drag_cmd: Option<FolderTreeUiCommand> = None;
            let was_dragging;
            {
                if let Ok(state) = ui_state().lock()
                    && let Ok(mut mm) = window_meta().lock()
                    && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
                {
                    was_dragging = meta.dragging;
                    if meta.dragging {
                        if let (Some(src_idx), Some(tgt_idx)) = (meta.drag_source, meta.drag_target) {
                            if src_idx != tgt_idx {
                                if let (Some(src_node), Some(tgt_node)) =
                                    (state.nodes.get(src_idx), state.nodes.get(tgt_idx))
                                {
                                    if meta.drag_on_node {
                                        // Drop onto node: move as child of target
                                        drag_cmd = Some(FolderTreeUiCommand::MoveNode {
                                            from: src_node.path.clone(),
                                            to: tgt_node.path.clone(),
                                        });
                                    } else {
                                        // Drop on gap: reorder — place before the target node
                                        // within the target's parent
                                        let parent = tgt_node.parent_path.clone()
                                            .unwrap_or_else(|| tgt_node.path.clone());
                                        drag_cmd = Some(FolderTreeUiCommand::MoveNodeToGap {
                                            from: src_node.path.clone(),
                                            before: Some(tgt_node.path.clone()),
                                            parent,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    // Reset drag state
                    meta.dragging = false;
                    meta.drag_source = None;
                    meta.drag_target = None;
                    meta.drag_on_node = false;
                    meta.drag_start_pt = None;
                } else {
                    was_dragging = false;
                }
            }

            if let Some(cmd) = drag_cmd {
                queue_cmd(cmd);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }

            if was_dragging {
                // Drag ended but no valid drop target — just repaint
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }

            let mut client = RECT::default();
            let _ = GetClientRect(hwnd, &mut client);
            let add_btn = add_button_rect(client.right - client.left);
            if x >= add_btn.left && x < add_btn.right && y >= add_btn.top && y < add_btn.bottom {
                queue_cmd(FolderTreeUiCommand::BrowseAddRoot);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }

            // Collect data under the lock, then queue commands *after* releasing
            // both mutexes to avoid a deadlock (queue_cmd also locks ui_state).
            let mut click_index = None;
            let mut pending: Vec<FolderTreeUiCommand> = Vec::new();
            let mut should_close = false;

            if let Ok(state) = ui_state().lock()
                && let Ok(mut mm) = window_meta().lock()
                && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
            {
                let idx = row_index_from_point(y, meta.scroll_offset, &state);
                if idx.is_some() && idx == meta.pressed_index {
                    click_index = idx;
                }

                if let Some(index) = idx
                    && let Some(node) = state.nodes.get(index)
                {
                    let indent = node.depth as i32 * INDENT_W + 10;
                    let row_y = row_top(index, meta.scroll_offset);
                    let caret_rect = RECT {
                        left: indent,
                        top: row_y + 5,
                        right: indent + 14,
                        bottom: row_y + 20,
                    };

                    let on_caret = node.has_children
                        && x >= caret_rect.left
                        && x < caret_rect.right
                        && y >= caret_rect.top
                        && y < caret_rect.bottom;

                    if on_caret {
                        pending.push(FolderTreeUiCommand::ToggleExpanded(node.path.clone()));
                    } else {
                        pending.push(FolderTreeUiCommand::Select(node.path.clone()));
                        if let Some((last_idx, when)) = meta.last_click {
                            if last_idx == index && when.elapsed() <= Duration::from_millis(420) {
                                pending.push(FolderTreeUiCommand::SwitchLayout(node.path.clone()));
                                should_close = true;
                            }
                        }
                        meta.last_click = Some((index, Instant::now()));
                    }
                }
                meta.pressed_index = None;
                meta.drag_start_pt = None;
            } // locks released here — safe to call queue_cmd below

            for cmd in pending {
                queue_cmd(cmd);
            }

            // Close the window immediately when switching layout, so it
            // doesn't interfere with the heavy operations that follow.
            if should_close {
                let _ = DestroyWindow(hwnd);
            } else if click_index.is_some() {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 as i16) as i32;
            let y = ((lparam.0 >> 16) as i16) as i32;
            let mut show_menu_for_root = None;

            if let Ok(state) = ui_state().lock()
                && let Ok(mut mm) = window_meta().lock()
                && let Some(meta) = mm.get_mut(&(hwnd.0 as isize))
                && let Some(index) = row_index_from_point(y, meta.scroll_offset, &state)
                && let Some(node) = state.nodes.get(index)
            {
                meta.context_index = Some(index);
                show_menu_for_root = Some(node.depth == 0);
            }

            if let Some(is_root) = show_menu_for_root {
                show_context_menu(hwnd, POINT { x, y }, is_root);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd_id = (wparam.0 & 0xFFFF) as usize;
            let mut target: Option<FolderNodeInfo> = None;

            if let Ok(state) = ui_state().lock()
                && let Ok(mm) = window_meta().lock()
                && let Some(meta) = mm.get(&(hwnd.0 as isize))
                && let Some(index) = meta.context_index
            {
                target = state.nodes.get(index).cloned();
            }

            if let Some(node) = target {
                match cmd_id {
                    MENU_NEW_SUBFOLDER => {
                        queue_cmd(FolderTreeUiCommand::StartNewSubfolder(node.path.clone()));
                    }
                    MENU_RENAME => {
                        queue_cmd(FolderTreeUiCommand::StartRename(node.path.clone()));
                    }
                    MENU_DELETE => {
                        queue_cmd(FolderTreeUiCommand::DeleteFolder(node.path.clone()));
                    }
                    MENU_OPEN_EXPLORER => queue_cmd(FolderTreeUiCommand::OpenInExplorer(node.path.clone())),
                    MENU_REMOVE_ROOT => queue_cmd(FolderTreeUiCommand::RemoveRoot(node.path.clone())),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);

            if let Ok(state) = ui_state().lock()
                && let Ok(mm) = window_meta().lock()
                && let Some(meta) = mm.get(&(hwnd.0 as isize))
            {
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let cw = client.right - client.left;
                let ch = client.bottom - client.top;

                let full = RECT { left: 0, top: 0, right: cw, bottom: ch };
                fill_rect_color(hdc, &full, COLOR_BG);

                let header = RECT { left: 0, top: 0, right: cw, bottom: HEADER_H };
                fill_rect_color(hdc, &header, COLOR_HEADER_BG);
                draw_text(hdc, 10, 10, "持久化储存", COLOR_TEXT, true, false);

                let add_btn = add_button_rect(cw);
                fill_rect_color(hdc, &add_btn, 0x003A3A3A);
                draw_text(
                    hdc,
                    add_btn.left + 5,
                    add_btn.top + 3,
                    icon_font::icons::PLUS,
                    COLOR_TEXT,
                    true,
                    true,
                );

                for (index, node) in state.nodes.iter().enumerate() {
                    let top = row_top(index, meta.scroll_offset);
                    let bottom = top + ROW_H;
                    if bottom <= HEADER_H || top >= ch {
                        continue;
                    }

                    let row = RECT { left: 0, top, right: cw, bottom };
                    if Some(index) == state
                        .selected_path
                        .as_ref()
                        .and_then(|p| state.nodes.iter().position(|n| &n.path == p))
                    {
                        fill_rect_color(hdc, &row, COLOR_ROW_SELECTED);
                    } else if meta.hover_index == Some(index) {
                        fill_rect_color(hdc, &row, COLOR_ROW_HOVER);
                    }

                    let indent = node.depth as i32 * INDENT_W + 10;
                    let text_y = top + 6;

                    if node.has_children {
                        let caret = if node.expanded {
                            icon_font::icons::CARET_DOWN
                        } else {
                            icon_font::icons::CARET_RIGHT
                        };
                        draw_text(hdc, indent, text_y, caret, COLOR_TEXT_MUTED, false, true);
                    }

                    draw_text(hdc, indent + 18, text_y, &node.name, COLOR_TEXT, false, false);
                    draw_text(
                        hdc,
                        cw - 38,
                        text_y,
                        &node.sticker_count.to_string(),
                        COLOR_TEXT_MUTED,
                        false,
                        false,
                    );
                }

                // Draw drag-drop indicator
                if meta.dragging {
                    if let Some(tgt) = meta.drag_target {
                        if meta.drag_on_node {
                            // Highlight the entire row for "drop as child"
                            let top = row_top(tgt, meta.scroll_offset);
                            let highlight = RECT {
                                left: 2,
                                top,
                                right: cw - 2,
                                bottom: top + ROW_H,
                            };
                            fill_rect_color(hdc, &highlight, 0x00405060);
                        } else {
                            // Gap indicator line between rows
                            let indicator_y = row_top(tgt, meta.scroll_offset);
                            let indicator_rect = RECT {
                                left: 4,
                                top: indicator_y - 1,
                                right: cw - 4,
                                bottom: indicator_y + 1,
                            };
                            fill_rect_color(hdc, &indicator_rect, 0x0098C1FF);
                        }
                    }
                }
            }

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Ok(mut mm) = window_meta().lock() {
                mm.remove(&(hwnd.0 as isize));
                if mm.is_empty() {
                    WINDOW_OPEN.store(false, Ordering::SeqCst);
                    // Do NOT reset PICK_MODE here — the queued SwitchLayout
                    // command hasn't been processed yet.  It will be consumed
                    // (and PICK_MODE reset) in request_switch_layout / pump.
                }
            } else {
                WINDOW_OPEN.store(false, Ordering::SeqCst);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn scan_sticker_files(dir: &Path) -> Vec<PathBuf> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_file() && is_sticker_file(&path) {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn is_sticker_file(path: &Path) -> bool {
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
    )
}

fn pick_folder_dialog() -> Option<PathBuf> {
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return None;
        }

        let result = (|| {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;

            let mut options = dialog.GetOptions().ok()?;
            options |= FOS_PICKFOLDERS;
            options |= FOS_FORCEFILESYSTEM;
            options |= FOS_PATHMUSTEXIST;
            dialog.SetOptions(options).ok()?;

            dialog.Show(None).ok()?;
            let item: IShellItem = dialog.GetResult().ok()?;
            let pw: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;

            let path = pw.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(pw.0 as _));
            path
        })();

        CoUninitialize();
        result
    }
}
