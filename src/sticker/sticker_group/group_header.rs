#![allow(unsafe_op_in_unsafe_fn)]

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER,
    DT_END_ELLIPSIS, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    FF_SWISS, FW_BOLD, FW_NORMAL, InvalidateRect, OUT_TT_PRECIS, PAINTSTRUCT, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT, VARIABLE_PITCH,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_LBUTTON, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetWindowRect, HTCLIENT, IDC_HAND, IDC_SIZEALL, IsWindow,
    IsWindowVisible, KillTimer,
    LoadCursorW, MA_ACTIVATE, MSG, PM_REMOVE, PeekMessageW, PostMessageW, RegisterClassW,
    SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOACTIVATE, SWP_NOREDRAW,
    SendMessageW, SetCursor, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CHAR, WM_DESTROY, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_SYSCHAR, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_POPUP,
    WS_VISIBLE,
};
use windows::core::PCWSTR;

use crate::sticker::sticker_group::header_bar::{HeaderBarLayout, HeaderButton, contains};
use crate::components::{editable_text, icon_font, tooltip};
use crate::sticker::sticker_core::{GroupId, GroupSizeMode, StickerId, StickerManager};
use crate::sticker::sticker_view::{present_layered, to_wide};

const CLASS_NAME: &str = "WonderPinGroupHeaderWindow";
const HEADER_H: i32 = 32;
const HEADER_MIN_W: i32 = 190;
const HEADER_EDGE_HINT_PX: i32 = 10;
const WM_MOUSELEAVE: u32 = 0x02A3;
const HOVER_POLL_TIMER_ID: usize = 9801;
const HOVER_POLL_MS: u32 = 100;
const FORWARD_DRAG_TIMER_ID: usize = 9802;
const FORWARD_DRAG_TICK_MS: u32 = 8;

#[derive(Debug, Clone)]
pub enum GroupHeaderEvent {
    Select { group_id: GroupId },
    TogglePin { group_id: GroupId },
    ToggleSizeMode { group_id: GroupId },
    ToggleAlwaysOnTop { group_id: GroupId, always_on_top: bool },
    ToggleMinimize { group_id: GroupId },
    ToggleMaximize { group_id: GroupId },
    Rename { group_id: GroupId, name: String },
    DragMove { group_id: GroupId, dx: f32, dy: f32 },
    Ungroup { group_id: GroupId },
    Close { group_id: GroupId },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeaderHit {
    None,
    Button(HeaderButton),
    Title,
    Drag,
}

#[derive(Debug, Clone)]
struct HeaderMeta {
    group_id: GroupId,
    frame_hwnd: isize,
    frame_left: i32,
    frame_top: i32,
    frame_w: i32,
    frame_h: i32,
    header_left: i32,
    header_top: i32,
    header_w: i32,
    pinned: bool,
    always_on_top: bool,
    minimized: bool,
    maximized: bool,
    size_mode: GroupSizeMode,
    name: String,
    hover: HeaderHit,
    pressed: HeaderHit,
    pressed_at: POINT,
    drag_last: POINT,
    dragging: bool,
    forwarded_to_frame: bool,
    mouse_inside: bool,
    editing: bool,
    last_title_click: Option<Instant>,
    /// Tag returned by editable_text::start() for matching results.
    edit_tag: u64,
}

static HEADER_META: OnceLock<Mutex<HashMap<isize, HeaderMeta>>> = OnceLock::new();
static HEADER_HWND_BY_BOARD: OnceLock<Mutex<HashMap<GroupId, isize>>> = OnceLock::new();
static EVENT_QUEUE: OnceLock<Mutex<Vec<GroupHeaderEvent>>> = OnceLock::new();
/// Set when a header window transitions from hidden→visible so that the
/// sticker-view z-order pass re-runs.
static HEADER_Z_DIRTY: AtomicBool = AtomicBool::new(false);

fn header_meta() -> &'static Mutex<HashMap<isize, HeaderMeta>> {
    HEADER_META.get_or_init(|| Mutex::new(HashMap::new()))
}

fn header_hwnd_by_board() -> &'static Mutex<HashMap<GroupId, isize>> {
    HEADER_HWND_BY_BOARD.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Expose header HWND map for debug overlay invalidation.
pub fn header_hwnd_by_board_lock() -> Result<std::sync::MutexGuard<'static, HashMap<GroupId, isize>>, std::sync::PoisonError<std::sync::MutexGuard<'static, HashMap<GroupId, isize>>>> {
    header_hwnd_by_board().lock()
}

fn event_queue() -> &'static Mutex<Vec<GroupHeaderEvent>> {
    EVENT_QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

fn push_event(ev: GroupHeaderEvent) {
    if let Ok(mut q) = event_queue().lock() {
        q.push(ev);
    }
}

pub fn drain_events() -> Vec<GroupHeaderEvent> {
    if let Ok(mut q) = event_queue().lock() {
        q.drain(..).collect()
    } else {
        Vec::new()
    }
}

/// Returns `true` (once) if any header window became visible since the
/// last call, indicating the z-order pass should re-run.
pub fn take_z_dirty() -> bool {
    HEADER_Z_DIRTY.swap(false, Ordering::Relaxed)
}

/// Get the HWND of the header window for the given group, if it exists.
pub fn get_header_hwnd(group_id: GroupId) -> Option<HWND> {
    header_hwnd_by_board()
        .lock()
        .ok()
        .and_then(|map| map.get(&group_id).map(|&key| HWND(key as *mut _)))
}

/// Collect raw HWND values for all group header windows.
pub fn all_header_hwnds() -> Vec<isize> {
    header_hwnd_by_board()
        .lock()
        .ok()
        .map(|map| map.values().copied().collect())
        .unwrap_or_default()
}

pub fn register_class() -> io::Result<()> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    if REGISTERED.get().copied().unwrap_or(false) {
        return Ok(());
    }

    icon_font::load();
    let _ = tooltip::register_class();

    unsafe {
        let class_name = to_wide(CLASS_NAME);
        let class = WNDCLASSW {
            lpszClassName: PCWSTR(class_name.as_ptr()),
            lpfnWndProc: Some(group_header_wndproc),
            ..Default::default()
        };
        let _ = RegisterClassW(&class);
    }

    let _ = REGISTERED.set(true);
    Ok(())
}

pub fn sync_with_manager(
    manager: &StickerManager,
    hwnd_by_sticker: &HashMap<StickerId, HWND>,
) -> io::Result<()> {
    register_class()?;

    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
    }

    let mut alive = HashMap::<GroupId, ()>::new();

    for (group_id, group) in &manager.groups {
        let Some(frame_id) = group.frame_sticker_id else {
            continue;
        };
        let Some(frame) = manager.stickers.get(&frame_id) else {
            continue;
        };
        if !frame.visible && !group.minimized {
            continue;
        }

        alive.insert(*group_id, ());

        let frame_l = frame.transform.x.round() as i32;
        let frame_t = frame.transform.y.round() as i32;
        let (fw, fh) = frame.display_size();
        let frame_w = fw.round() as i32;
        let frame_h = fh.round() as i32;

        let header_w = if group.minimized {
            HEADER_MIN_W
        } else {
            (frame_w - 2).max(HEADER_MIN_W)
        };
        let header_x = frame_l;
        // let header_y = frame_t - HEADER_H - 2;
        let header_y = frame_t;

        let mut existing_key = None;
        if let Ok(map) = header_hwnd_by_board().lock() {
            existing_key = map.get(group_id).copied();
        }

        let hwnd = if let Some(key) = existing_key {
            HWND(key as *mut _)
        } else {
            create_header_window(*group_id, header_x, header_y, header_w, HEADER_H)?
        };

        if let Ok(mut meta_map) = header_meta().lock() {
            if let Some(meta) = meta_map.get_mut(&(hwnd.0 as isize)) {
                meta.frame_hwnd = hwnd_by_sticker
                    .get(&frame_id)
                    .map(|h| h.0 as isize)
                    .unwrap_or(0);
                meta.frame_left = frame_l;
                meta.frame_top = frame_t;
                meta.frame_w = frame_w;
                meta.frame_h = frame_h;
                meta.header_left = header_x;
                meta.header_top = header_y;
                meta.header_w = header_w;
                meta.pinned = group.header_pinned;
                meta.always_on_top = frame.always_on_top;
                meta.minimized = group.minimized;
                meta.maximized = group.maximized;
                meta.size_mode = group.size_mode;
                meta.name = group.name.clone();
            }
        }

        // Visibility is determined by the hover-poll timer (WM_TIMER).
        // Here we just update position and force-show for always-visible cases.
        let force_visible = group.minimized || group.header_pinned;

        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                header_x,
                header_y,
                header_w,
                HEADER_H,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
            );
            // Suppress forced-visible headers while the fullscreen preview
            // overlay is active so they don't cover it.
            let preview_active = crate::sticker::sticker_view::is_preview_overlay_visible();
            if force_visible && !preview_active {
                let was_visible = IsWindowVisible(hwnd).as_bool();
                if !was_visible {
                    // Visibility transition; let unified z-order pass decide
                    // final stacking so lower-group headers don't jump above
                    // unrelated upper groups.
                    HEADER_Z_DIRTY.store(true, Ordering::Relaxed);
                }
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }

    let stale: Vec<(GroupId, isize)> = if let Ok(map) = header_hwnd_by_board().lock() {
        map.iter()
            .filter(|(bid, _)| !alive.contains_key(bid))
            .map(|(bid, key)| (*bid, *key))
            .collect()
    } else {
        Vec::new()
    };

    for (bid, key) in stale {
        if let Ok(mut by_board) = header_hwnd_by_board().lock() {
            by_board.remove(&bid);
        }
        if let Ok(mut meta_map) = header_meta().lock() {
            meta_map.remove(&key);
        }
        unsafe {
            let _ = DestroyWindow(HWND(key as *mut _));
        }
    }

    Ok(())
}

fn create_header_window(group_id: GroupId, x: i32, y: i32, w: i32, h: i32) -> io::Result<HWND> {
    let class_name = to_wide(CLASS_NAME);
    let title = to_wide("GroupHeader");

    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
            if x == 0 { CW_USEDEFAULT } else { x },
            if y == 0 { CW_USEDEFAULT } else { y },
            w,
            h,
            None,
            None,
            None,
            None,
        )
        .map_err(|e| io::Error::other(format!("Create group header failed: {e}")))?;

        if let Ok(mut by_board) = header_hwnd_by_board().lock() {
            by_board.insert(group_id, hwnd.0 as isize);
        }
        if let Ok(mut meta_map) = header_meta().lock() {
            meta_map.insert(
                hwnd.0 as isize,
                HeaderMeta {
                    group_id,
                    frame_hwnd: 0,
                    frame_left: 0,
                    frame_top: 0,
                    frame_w: w,
                    frame_h: 0,
                    header_left: x,
                    header_top: y,
                    header_w: w,
                    pinned: false,
                    always_on_top: false,
                    minimized: false,
                    maximized: false,
                    size_mode: GroupSizeMode::Adaptive,
                    name: "Group".to_string(),
                    hover: HeaderHit::None,
                    pressed: HeaderHit::None,
                    pressed_at: POINT::default(),
                    drag_last: POINT::default(),
                    dragging: false,
                    forwarded_to_frame: false,
                    mouse_inside: false,
                    editing: false,
                    last_title_click: None,
                    edit_tag: 0,
                },
            );
        }

        // Start hover-polling timer so the header can detect mouse enter/leave
        // even when the header window itself doesn't receive mouse messages.
        let _ = SetTimer(Some(hwnd), HOVER_POLL_TIMER_ID, HOVER_POLL_MS, None);

        Ok(hwnd)
    }
}

pub fn pump_messages() {
    unsafe {
        let mut msg = MSG::default();
        let handles: Vec<isize> = if let Ok(map) = header_hwnd_by_board().lock() {
            map.values().copied().collect()
        } else {
            Vec::new()
        };
        for key in handles {
            let hwnd = HWND(key as *mut _);
            while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }
        // Pump the editable_text component and detect click-outside dismissal.
        editable_text::pump_messages();
        editable_text::poll_dismiss();

        // Process completed edit results.
        // Only consume results that belong to a header edit; put back
        // any unmatched result so main.rs can process sticker text edits.
        let any_editing = if let Ok(map) = header_meta().lock() {
            map.values().any(|m| m.editing)
        } else {
            false
        };
        if any_editing {
            if let Some((tag, result)) = editable_text::poll_result() {
                let mut consumed = false;
                if let Ok(mut map) = header_meta().lock() {
                    let owner_key = map
                        .iter()
                        .find(|(_, m)| m.editing && m.edit_tag == tag)
                        .map(|(k, _)| *k);
                    if let Some(key) = owner_key {
                        consumed = true;
                        if let Some(meta) = map.get_mut(&key) {
                            meta.editing = false;
                            meta.edit_tag = 0;
                            if let editable_text::EditResult::Committed(ref text) = result {
                                let name = text.trim().to_string();
                                if !name.is_empty() && name != meta.name {
                                    meta.name = name.clone();

                                    push_event(GroupHeaderEvent::Rename {
                                        group_id: meta.group_id,
                                        name,
                                    });
                                }
                            }
                            let hwnd = HWND(key as *mut _);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                }
                if !consumed {
                    // Put the result back for other consumers (sticker text edit).
                    if let Ok(mut r) = crate::components::editable_text::pending_result_lock() {
                        *r = Some((tag, result));
                    }
                }
            }
        }

        // Auto-dismiss expired tooltips.
        tooltip::pump();
    }
}

unsafe extern "system" fn group_header_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => {
            return LRESULT(MA_ACTIVATE as isize);
        }
        WM_CHAR | WM_SYSCHAR => {
            // Consume Space char messages to avoid the default system warning beep
            // while users hold Space-based pointer combos.
            if wparam.0 as u16 == VK_SPACE.0 {
                return LRESULT(0);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as i32;
            // Escape cancels an in-progress title edit even when the
            // header window (not the EDIT popup) has keyboard focus.
            if vk == 0x1B {
                let is_editing = if let Ok(map) = header_meta().lock() {
                    map.get(&(hwnd.0 as isize)).map_or(false, |m| m.editing)
                } else {
                    false
                };
                if is_editing {
                    editable_text::dismiss_with(false);
                    return LRESULT(0);
                }
            }
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 != HTCLIENT as u32 {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }

            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            // Read hit-test inside the lock, then drop the lock before
            // calling Win32 cursor functions to avoid holding the mutex
            // across potential message dispatch.
            let cur_id = if let Ok(map) = header_meta().lock()
                && let Some(meta) = map.get(&(hwnd.0 as isize))
            {
                Some(match hit_test(meta, cursor) {
                    HeaderHit::Button(_) => IDC_HAND,
                    HeaderHit::Title | HeaderHit::Drag => IDC_SIZEALL,
                    HeaderHit::None => IDC_SIZEALL,
                })
            } else {
                None
            };
            if let Some(id) = cur_id {
                let cur = LoadCursorW(None, id).unwrap_or_default();
                let _ = SetCursor(Some(cur));
                return LRESULT(1);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            render_header(hwnd);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            let _ = SetFocus(Some(hwnd));
            let _ = SetCapture(hwnd);
            // Track sticker interaction for internal-hotkey focus.
            crate::windows_platform::mark_sticker_focused();

            let mut should_dismiss = false;
            if let Ok(mut map) = header_meta().lock()
                && let Some(meta) = map.get_mut(&(hwnd.0 as isize))
            {
                let hit_now = hit_test(meta, cursor);
                if meta.editing && hit_now != HeaderHit::Title {
                    should_dismiss = true;
                }

                // All left-button drags on the header are handled by the
                // header itself (GroupHeaderEvent::DragMove) so that focus
                // is never lost when the cursor leaves the group area.
                meta.pressed = hit_now;
                meta.pressed_at = cursor;
                meta.drag_last = cursor;
                meta.forwarded_to_frame = false;
            }
            // Dismiss outside the lock to avoid reentrant deadlock via
            // DestroyWindow / SendMessageW cascading back into header_meta().
            if should_dismiss {
                editable_text::dismiss_with(true);
            }

            let _ = InvalidateRect(Some(hwnd), None, false);
            return LRESULT(0);
        }
        WM_RBUTTONDOWN => {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            // Extract forwarding info while holding the lock, then drop
            // the lock before forwarding to avoid deadlock when the
            // frame's wndproc re-enters header_meta().
            println!("Right button down at ({}, {})", cursor.x, cursor.y);
            let forward_info = if let Ok(map) = header_meta().lock()
                && let Some(meta) = map.get(&(hwnd.0 as isize))
            {
                let hit = hit_test(meta, cursor);
                if (hit == HeaderHit::Drag || hit == HeaderHit::Title) && !meta.editing {
                    Some(meta.frame_hwnd)
                } else {
                    None
                }
            } else {
                None
            };
            println!("Forwarding info: {:?}", forward_info);

            if let Some(frame_hwnd) = forward_info {
                if forward_mouse_to_frame_by_hwnd(frame_hwnd, WM_RBUTTONDOWN, wparam, lparam, false) {
                    crate::windows_platform::mark_sticker_focused();
                    return LRESULT(0);
                }
            }
            println!("Not forwarded");
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_MBUTTONDOWN => {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            let should_forward = if let Ok(map) = header_meta().lock()
                && let Some(meta) = map.get(&(hwnd.0 as isize))
            {
                (hit_test(meta, cursor) == HeaderHit::Drag || hit_test(meta, cursor) == HeaderHit::Title)
                    && !meta.editing
            } else {
                false
            };
            if should_forward {
                let frame_hwnd = header_meta().lock().ok()
                    .and_then(|map| map.get(&(hwnd.0 as isize)).map(|m| m.frame_hwnd))
                    .unwrap_or(0);
                if forward_mouse_to_frame_by_hwnd(frame_hwnd, WM_MBUTTONDOWN, wparam, lparam, false) {
                    crate::windows_platform::mark_sticker_focused();
                    return LRESULT(0);
                }
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_MOUSEMOVE => {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            let mut show_tip: Option<(&'static str, i32, i32)> = None;
            let mut need_invalidate = false;

            if let Ok(mut map) = header_meta().lock()
                && let Some(meta) = map.get_mut(&(hwnd.0 as isize))
            {
                meta.mouse_inside = true;

                if !meta.dragging {
                    let dist_x = (cursor.x - meta.pressed_at.x).abs();
                    let dist_y = (cursor.y - meta.pressed_at.y).abs();
                    if (meta.pressed == HeaderHit::Drag || meta.pressed == HeaderHit::Title)
                        && (dist_x >= 2 || dist_y >= 2)
                        && !meta.editing
                    {
                        meta.dragging = true;
                    }
                }

                if meta.forwarded_to_frame {
                    let _ = forward_mouse_to_frame(meta, WM_MOUSEMOVE, wparam, lparam, true);
                    return LRESULT(0);
                }

                if meta.dragging {
                    let dx = (cursor.x - meta.drag_last.x) as f32;
                    let dy = (cursor.y - meta.drag_last.y) as f32;
                    if dx != 0.0 || dy != 0.0 {
                        push_event(GroupHeaderEvent::DragMove {
                            group_id: meta.group_id,
                            dx,
                            dy,
                        });
                        meta.drag_last = cursor;
                    }
                }

                let new_hover = hit_test(meta, cursor);
                if new_hover != meta.hover {
                    meta.hover = new_hover;
                    need_invalidate = true;
                }

                let anchor_x = cursor.x;
                let anchor_y = meta.header_top + HEADER_H;
                show_tip = hover_tooltip(meta).map(|t| (t, anchor_x, anchor_y));
            }

            if let Some((text, x, y)) = show_tip {
                tooltip::show(x, y, text, std::time::Duration::from_millis(900));
            } else {
                tooltip::dismiss();
            }

            if need_invalidate {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            let should_forward = if let Ok(map) = header_meta().lock()
                && let Some(meta) = map.get(&(hwnd.0 as isize))
            {
                (hit_test(meta, cursor) == HeaderHit::Drag || hit_test(meta, cursor) == HeaderHit::Title)
                    && !meta.editing
            } else {
                false
            };
            if should_forward {
                let frame_hwnd = header_meta().lock().ok()
                    .and_then(|map| map.get(&(hwnd.0 as isize)).map(|m| m.frame_hwnd))
                    .unwrap_or(0);
                if forward_mouse_to_frame_by_hwnd(frame_hwnd, WM_MOUSEWHEEL, wparam, lparam, true) {
                    return LRESULT(0);
                }
            }

            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_MOUSELEAVE => {
            // The hover-poll timer handles show/hide, but we still clear hover
            // state so buttons lose their highlight immediately.
            if let Ok(mut map) = header_meta().lock()
                && let Some(meta) = map.get_mut(&(hwnd.0 as isize))
            {
                meta.mouse_inside = false;
                meta.hover = HeaderHit::None;
            }
            tooltip::dismiss();
            let _ = InvalidateRect(Some(hwnd), None, false);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let _ = ReleaseCapture();

            if let Ok(mut map) = header_meta().lock()
                && let Some(meta) = map.get_mut(&(hwnd.0 as isize))
            {
                if meta.forwarded_to_frame {
                    // Collect frame_hwnd while still holding the lock,
                    // then forward outside the lock to avoid reentrant deadlock.
                    let fwd_hwnd = meta.frame_hwnd;
                    meta.forwarded_to_frame = false;
                    meta.pressed = HeaderHit::None;
                    meta.dragging = false;
                    drop(map);
                    let _ = KillTimer(Some(hwnd), FORWARD_DRAG_TIMER_ID);
                    forward_mouse_to_frame_by_hwnd(fwd_hwnd, WM_LBUTTONUP, wparam, lparam, false);
                    return LRESULT(0);
                }

                let released_hit = hit_test(meta, cursor);

                if meta.dragging {
                    meta.dragging = false;
                } else if meta.pressed == released_hit {
                    match released_hit {
                        HeaderHit::Button(btn) => dispatch_button(meta, btn),
                        HeaderHit::Title => {
                            if !meta.editing {
                                let now = Instant::now();
                                let is_double = meta
                                    .last_title_click
                                    .map(|t| now.duration_since(t) <= Duration::from_millis(320))
                                    .unwrap_or(false);
                                if is_double {
                                    begin_edit(meta, hwnd);
                                    meta.last_title_click = None;
                                } else {
                                    push_event(GroupHeaderEvent::Select {
                                        group_id: meta.group_id,
                                    });
                                    meta.last_title_click = Some(now);
                                }
                            }
                        }
                        _ => {}
                    }
                }

                meta.pressed = HeaderHit::None;
            }

            let _ = InvalidateRect(Some(hwnd), None, false);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == HOVER_POLL_TIMER_ID {
                // Periodically check if the cursor is inside the header or frame area.
                let mut cursor = POINT::default();
                let _ = GetCursorPos(&mut cursor);

                let mut should_show = false;
                let mut should_hide = false;
                let mut is_always_visible = false;

                if let Ok(map) = header_meta().lock()
                    && let Some(meta) = map.get(&(hwnd.0 as isize))
                {
                    is_always_visible = meta.pinned || meta.minimized;
                    if !is_always_visible && !meta.dragging && !meta.editing {
                        let in_header = cursor.x >= meta.header_left
                            && cursor.x <= meta.header_left + meta.header_w
                            && cursor.y >= meta.header_top
                            && cursor.y <= meta.header_top + HEADER_H;
                        let in_frame = cursor.x >= meta.frame_left
                            && cursor.x <= meta.frame_left + meta.frame_w
                            && cursor.y >= meta.frame_top
                            && cursor.y <= meta.frame_top + meta.frame_h;
                        // Also consider the gap between header and frame.
                        let in_gap = cursor.x >= meta.header_left
                            && cursor.x <= meta.header_left + meta.header_w
                            && cursor.y >= meta.header_top
                            && cursor.y <= meta.frame_top;
                        if in_header || in_frame || in_gap {
                            should_show = true;
                        } else {
                            should_hide = true;
                        }
                    }
                }

                if !is_always_visible {
                    let is_visible = IsWindowVisible(hwnd).as_bool();
                    // Suppress showing headers when the fullscreen preview
                    // overlay is active so they don't obscure it.
                    let preview_active = crate::sticker::sticker_view::is_preview_overlay_visible();
                    if should_show && !is_visible && !preview_active {
                        HEADER_Z_DIRTY.store(true, Ordering::Relaxed);
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    } else if should_hide && is_visible {
                        HEADER_Z_DIRTY.store(true, Ordering::Relaxed);
                        let _ = ShowWindow(hwnd, SW_HIDE);
                        tooltip::dismiss();
                    }
                }
            }
            if wparam.0 == FORWARD_DRAG_TIMER_ID {
                // Collect state inside the lock, then perform forwarding
                // outside the lock to avoid reentrant deadlock.
                enum FwdAction { Kill, MoveAsync(isize), LUpSync(isize) }
                let action = if let Ok(mut map) = header_meta().lock()
                    && let Some(meta) = map.get_mut(&(hwnd.0 as isize))
                {
                    if !meta.forwarded_to_frame {
                        FwdAction::Kill
                    } else {
                        let left_down = GetKeyState(VK_LBUTTON.0 as i32) < 0;
                        if left_down {
                            FwdAction::MoveAsync(meta.frame_hwnd)
                        } else {
                            let fh = meta.frame_hwnd;
                            meta.forwarded_to_frame = false;
                            FwdAction::LUpSync(fh)
                        }
                    }
                } else {
                    FwdAction::Kill
                };
                match action {
                    FwdAction::Kill => {
                        let _ = KillTimer(Some(hwnd), FORWARD_DRAG_TIMER_ID);
                    }
                    FwdAction::MoveAsync(fh) => {
                        forward_mouse_to_frame_by_hwnd(fh, WM_MOUSEMOVE, WPARAM(0), LPARAM(0), true);
                    }
                    FwdAction::LUpSync(fh) => {
                        let _ = KillTimer(Some(hwnd), FORWARD_DRAG_TIMER_ID);
                        forward_mouse_to_frame_by_hwnd(fh, WM_LBUTTONUP, WPARAM(0), LPARAM(0), false);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), HOVER_POLL_TIMER_ID);
            let _ = KillTimer(Some(hwnd), FORWARD_DRAG_TIMER_ID);
            tooltip::dismiss();
            // Dismiss any active edit if this header is being destroyed.
            // Collect the flag inside the lock, dismiss OUTSIDE to avoid
            // reentrant deadlock (dismiss_with calls DestroyWindow).
            let was_editing = if let Ok(mut map) = header_meta().lock() {
                let editing = map.get(&(hwnd.0 as isize)).map_or(false, |m| m.editing);
                map.remove(&(hwnd.0 as isize));
                editing
            } else {
                false
            };
            if was_editing {
                editable_text::dismiss_with(false);
            }
            return LRESULT(0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn forward_mouse_to_frame(
    meta: &HeaderMeta,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    async_post: bool,
) -> bool {
    forward_mouse_to_frame_by_hwnd(meta.frame_hwnd, msg, wparam, lparam, async_post)
}

/// Like `forward_mouse_to_frame` but takes a raw hwnd isize so the caller
/// can drop lock guards before calling this function (avoiding deadlock).
fn forward_mouse_to_frame_by_hwnd(
    frame_hwnd: isize,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    async_post: bool,
) -> bool {
    let target = HWND(frame_hwnd as *mut _);
    if frame_hwnd == 0 || !unsafe { IsWindow(Some(target)).as_bool() } {
        return false;
    }

    // Ensure header itself doesn't hold capture before forwarding to frame.
    unsafe {
        if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP {
            let _ = ReleaseCapture();
        }
        if async_post {
            let _ = PostMessageW(Some(target), msg, wparam, lparam);
        } else {
            let _ = SendMessageW(target, msg, Some(wparam), Some(lparam));
        }
    }
    true
}

fn dispatch_button(meta: &HeaderMeta, btn: HeaderButton) {
    match btn {
        HeaderButton::Pin => push_event(GroupHeaderEvent::TogglePin {
            group_id: meta.group_id,
        }),
        HeaderButton::Mode => push_event(GroupHeaderEvent::ToggleSizeMode {
            group_id: meta.group_id,
        }),
        HeaderButton::AlwaysOnTop => push_event(GroupHeaderEvent::ToggleAlwaysOnTop {
            group_id: meta.group_id,
            always_on_top: !meta.always_on_top,
        }),
        HeaderButton::Minimize => push_event(GroupHeaderEvent::ToggleMinimize {
            group_id: meta.group_id,
        }),
        HeaderButton::Maximize => push_event(GroupHeaderEvent::ToggleMaximize {
            group_id: meta.group_id,
        }),
        HeaderButton::Ungroup => push_event(GroupHeaderEvent::Ungroup {
            group_id: meta.group_id,
        }),
        HeaderButton::Close => push_event(GroupHeaderEvent::Close {
            group_id: meta.group_id,
        }),
    }
}

fn hover_tooltip(meta: &HeaderMeta) -> Option<&'static str> {
    match meta.hover {
        HeaderHit::Button(HeaderButton::Pin) => Some(if meta.pinned {
            "取消始终显示"
        } else {
            "始终显示Header"
        }),
        HeaderHit::Button(HeaderButton::Mode) => Some(match meta.size_mode {
            GroupSizeMode::Adaptive => "固定模式(组边缘仅因Shift拖曳边缘改变)",
            GroupSizeMode::Fixed => "自适应模式(组边缘随内容自动调整)",
        }),
        HeaderHit::Button(HeaderButton::AlwaysOnTop) => Some(if meta.always_on_top {
            "取消始终在最前"
        } else {
            "始终在最前"
        }),
        HeaderHit::Button(HeaderButton::Minimize) => Some(if meta.minimized {
            "还原组"
        } else {
            "最小化组"
        }),
        HeaderHit::Button(HeaderButton::Maximize) => Some(if meta.maximized {
            "还原组大小"
        } else {
            "最大化组"
        }),
        HeaderHit::Button(HeaderButton::Ungroup) => Some("解组"),
        HeaderHit::Button(HeaderButton::Close) => Some("销毁组"),
        _ => None,
    }
}

/// Start editing the group name via the shared editable_text component.
fn begin_edit(meta: &mut HeaderMeta, header_hwnd: HWND) {
    if meta.editing {
        return;
    }

    let layout = layout_for_minimized(meta.header_w, meta.minimized);
    let title = layout.title_rect();
    let ex = meta.header_left + title.left;
    let ey = meta.header_top + title.top + 1;
    let ew = (title.right - title.left).max(30);
    let eh = title.bottom - title.top - 2;

    let tag = editable_text::start(ex, ey, ew, eh, &meta.name, Some(header_hwnd), None, 1.0);
    meta.editing = true;
    meta.edit_tag = tag;
}

fn hit_test(meta: &HeaderMeta, screen_pt: POINT) -> HeaderHit {
    let x = screen_pt.x - meta.header_left;
    let y = screen_pt.y - meta.header_top;
    if x < 0 || y < 0 || y >= HEADER_H || x >= meta.header_w {
        return HeaderHit::None;
    }

    let layout = layout_for_minimized(meta.header_w, meta.minimized);
    if let Some(btn) = layout.hit_button(x, y) {
        return HeaderHit::Button(btn);
    }

    let title_r = layout.title_rect();
    if contains(&title_r, x, y) {
        return HeaderHit::Title;
    }

    HeaderHit::Drag
}

fn layout_for(width: i32) -> HeaderBarLayout {
    let mut l = HeaderBarLayout::default();
    l.width = width.max(HEADER_MIN_W);
    l.height = HEADER_H;
    l
}

fn layout_for_minimized(width: i32, minimized: bool) -> HeaderBarLayout {
    let mut l = HeaderBarLayout::default();
    l.width = width.max(HEADER_MIN_W);
    l.height = HEADER_H;
    l.minimized = minimized;
    l
}

fn render_header(hwnd: HWND) {
    let mut wr = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return;
        }
    }
    let w = (wr.right - wr.left).max(1);
    let h = (wr.bottom - wr.top).max(1);
    let uw = w as usize;
    let uh = h as usize;

    let mut bgra = vec![0u8; uw * uh * 4];

    let meta = if let Ok(map) = header_meta().lock() {
        map.get(&(hwnd.0 as isize)).cloned()
    } else {
        None
    };
    let Some(meta) = meta else { return };

    let a = 220u8;
    let pr = ((24u16 * a as u16) / 255) as u8;
    let pg = ((24u16 * a as u16) / 255) as u8;
    let pb = ((24u16 * a as u16) / 255) as u8;
    for i in (0..bgra.len()).step_by(4) {
        bgra[i] = pb;
        bgra[i + 1] = pg;
        bgra[i + 2] = pr;
        bgra[i + 3] = a;
    }

    if uh > 1 {
        for x in 0..uw {
            let i1 = x * 4;
            let i2 = ((uh - 1) * uw + x) * 4;
            bgra[i1] = 120;
            bgra[i1 + 1] = 120;
            bgra[i1 + 2] = 120;
            bgra[i1 + 3] = 255;
            bgra[i2] = 80;
            bgra[i2 + 1] = 80;
            bgra[i2 + 2] = 80;
            bgra[i2 + 3] = 255;
        }
    }

    render_text_layer(&mut bgra, uw, uh, &meta);

    // Debug z-order overlay
    if crate::sticker::sticker_view::is_debug_z_view() {
        let raw = crate::sticker::sticker_view::debug_z_map()
            .lock()
            .ok()
            .and_then(|m| m.get(&(hwnd.0 as isize)).copied())
            .unwrap_or(-1);
        let is_topmost_flag = raw & 0x4000_0000 != 0;
        let z_idx = raw & 0x3FFF_FFFF;
        let band = if is_topmost_flag { "T" } else { "N" };
        let label = format!("H:{z_idx} {band}");
        crate::sticker::sticker_view::draw_debug_z_badge(
            &mut bgra, uw, uh, &label, [180, 40, 40],
        );
    }

    unsafe {
        let _ = present_layered(hwnd, wr.left, wr.top, w, h, &bgra, 255);
    }
}

fn render_text_layer(bgra: &mut [u8], w: usize, h: usize, meta: &HeaderMeta) {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).unwrap();
        let old_bmp = SelectObject(dc, dib.into());

        let byte_count = w * h * 4;
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits_ptr as *mut u8, byte_count);

        SetBkMode(dc, TRANSPARENT);

        let icon_font_name = to_wide(icon_font::FONT_FAMILY);
        let icon_font = CreateFontW(
            18,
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
            PCWSTR(icon_font_name.as_ptr()),
        );
        let old_icon_font = SelectObject(dc, icon_font.into());

        let layout = layout_for_minimized(meta.header_w, meta.minimized);
        let pin_text = if icon_font::is_loaded() {
            if meta.pinned {
                icon_font::icons::HEADER
            } else {
                icon_font::icons::HEADER
            }
        } else if meta.pinned {
            "P"
        } else {
            "A"
        };
        let mode_text = if icon_font::is_loaded() {
            match meta.size_mode {
                GroupSizeMode::Adaptive => icon_font::icons::FULLSCREEN,
                GroupSizeMode::Fixed => icon_font::icons::ASPECT_RATIO,
            }
        } else if meta.size_mode == GroupSizeMode::Adaptive {
            "F"
        } else {
            "M"
        };
        let top_text = if meta.always_on_top {
            icon_font::icons::PIN_FILL
        } else {
            icon_font::icons::PIN_ANGLE
        };
        let min_text = if icon_font::is_loaded() {
            if meta.minimized {
                icon_font::icons::PLUS_SQUARE
            } else {
                icon_font::icons::DASH_SQUARE
            }
        } else if meta.minimized {
            "+"
        } else {
            "_"
        };
        let ungroup_text = if icon_font::is_loaded() {
            icon_font::icons::UNLINK
        } else {
            "U"
        };
        let maximize_text = if icon_font::is_loaded() {
            if meta.maximized {
                icon_font::icons::SQUARE_ARROW_DOWN_LEFT
            } else {
                icon_font::icons::SQUARE
            }
        } else if meta.maximized {
            "R"
        } else {
            "M"
        };
        let close_text = if icon_font::is_loaded() {
            icon_font::icons::X_CIRCLE
        } else {
            "X"
        };

        // When minimized, skip Pin and Mode buttons entirely.
        if !meta.minimized {
            draw_button(
                dc,
                &layout.pin_rect(),
                pin_text,
                meta.hover == HeaderHit::Button(HeaderButton::Pin),
            );
            draw_button(
                dc,
                &layout.mode_rect(),
                mode_text,
                meta.hover == HeaderHit::Button(HeaderButton::Mode),
            );
        }

        draw_button(
            dc,
            &layout.always_on_top_rect(),
            top_text,
            meta.hover == HeaderHit::Button(HeaderButton::AlwaysOnTop),
        );

        draw_button(
            dc,
            &layout.minimize_rect(),
            min_text,
            meta.hover == HeaderHit::Button(HeaderButton::Minimize),
        );
        draw_button(
            dc,
            &layout.maximize_rect(),
            maximize_text,
            meta.hover == HeaderHit::Button(HeaderButton::Maximize),
        );
        draw_button(
            dc,
            &layout.ungroup_rect(),
            ungroup_text,
            meta.hover == HeaderHit::Button(HeaderButton::Ungroup),
        );
        draw_button(
            dc,
            &layout.close_rect(),
            close_text,
            meta.hover == HeaderHit::Button(HeaderButton::Close),
        );

        SelectObject(dc, old_icon_font);
        let _ = DeleteObject(icon_font.into());

        let text_font_name = to_wide("Microsoft YaHei");
        let text_font = CreateFontW(
            16,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (VARIABLE_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(text_font_name.as_ptr()),
        );
        let old_text_font = SelectObject(dc, text_font.into());

        let mut title_rect = layout.title_rect();

        // When editing, the native EDIT control covers the title area,
        // so we don't draw the title text ourselves.
        if !meta.editing {
            let color = COLORREF(0x00F0F0F0);
            SetTextColor(dc, color);
            let mut w_text = to_wide(&meta.name);
            let _ = DrawTextW(
                dc,
                &mut w_text,
                &mut title_rect,
                DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        SelectObject(dc, old_text_font);
        let _ = DeleteObject(text_font.into());

        // Fix alpha channel destroyed by GDI text rendering.
        // DrawTextW sets alpha=0 for glyph pixels, which makes them
        // transparent for hit testing and rendering with UpdateLayeredWindow.
        // Restore: any pixel that had alpha > 0 but was zeroed by GDI.
        let bits_slice = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, byte_count);
        for chunk in bits_slice.chunks_mut(4) {
            if chunk[3] == 0 {
                chunk[3] = 255;
            }
        }
        bgra.copy_from_slice(bits_slice);

        SelectObject(dc, old_bmp);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(dc);
    }
}

unsafe fn draw_button(
    dc: windows::Win32::Graphics::Gdi::HDC,
    rect: &RECT,
    text: &str,
    hovered: bool,
) {
    let mut rect = *rect;
    let color = if hovered {
        COLORREF(0x00FFD070)
    } else {
        COLORREF(0x00D0D0D0)
    };
    SetTextColor(dc, color);
    let mut wt = to_wide(text);
    let _ = DrawTextW(
        dc,
        &mut wt,
        &mut rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
}
