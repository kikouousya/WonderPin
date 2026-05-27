use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use super::{window_meta, Edge, EDGE_DETECT_PX, HIT_ALPHA_THRESHOLD};

pub(super) fn detect_edge(hwnd: HWND, screen_pt: POINT) -> Option<Edge> {
    let mut rect = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
    }

    let x = screen_pt.x;
    let y = screen_pt.y;
    let t = EDGE_DETECT_PX;

    let on_left = x >= rect.left && x < rect.left + t;
    let on_right = x > rect.right - t && x <= rect.right;
    let on_top = y >= rect.top && y < rect.top + t;
    let on_bottom = y > rect.bottom - t && y <= rect.bottom;

    match (on_left, on_right, on_top, on_bottom) {
        (true, _, true, _) => Some(Edge::TopLeft),
        (true, _, _, true) => Some(Edge::BottomLeft),
        (_, true, true, _) => Some(Edge::TopRight),
        (_, true, _, true) => Some(Edge::BottomRight),
        (true, _, _, _) => Some(Edge::Left),
        (_, true, _, _) => Some(Edge::Right),
        (_, _, true, _) => Some(Edge::Top),
        (_, _, _, true) => Some(Edge::Bottom),
        _ => None,
    }
}

pub(super) fn group_has_child_hit(hwnd: HWND, screen_pt: POINT) -> bool {
    let map = match window_meta().lock() {
        Ok(m) => m,
        Err(_) => return false,
    };
    let Some(meta) = map.get(&(hwnd.0 as isize)) else {
        return false;
    };
    if !meta.ignore_transparent_click {
        return false;
    }
    let Some(group_id) = meta.group_frame_for else {
        return false;
    };

    for (other_hwnd, other_meta) in map.iter() {
        if *other_hwnd == hwnd.0 as isize {
            continue;
        }
        if !other_meta.last_visible {
            continue;
        }
        if other_meta.group_id != Some(group_id) {
            continue;
        }

        let l = other_meta.last_x;
        let t = other_meta.last_y;
        let r = l + other_meta.last_w;
        let b = t + other_meta.last_h;
        if screen_pt.x >= l && screen_pt.x < r && screen_pt.y >= t && screen_pt.y < b {
            // Check if the child's pixel at this point is actually opaque.
            // If the child's pixel is transparent, the click should fall through
            // to the group frame background instead of passing through entirely.
            let local_x = screen_pt.x - l;
            let local_y = screen_pt.y - t;
            if other_meta.prepared_w > 0
                && other_meta.prepared_h > 0
                && local_x < other_meta.prepared_w
                && local_y < other_meta.prepared_h
                && other_meta.ignore_transparent_click
            {
                let idx = (local_y as usize) * (other_meta.prepared_w as usize)
                    + (local_x as usize);
                if let Some(a) = other_meta.prepared_alpha.get(idx) {
                    if *a <= HIT_ALPHA_THRESHOLD {
                        // Child pixel is transparent, let the group frame handle it.
                        continue;
                    }
                }
            }
            return true;
        }
    }
    false
}

pub(super) fn is_transparent_at_screen(hwnd: HWND, screen_pt: POINT) -> bool {
    let mut rect = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
    }
    let local_x = screen_pt.x - rect.left;
    let local_y = screen_pt.y - rect.top;
    if local_x < 0 || local_y < 0 {
        return true;
    }
    if let Ok(map) = window_meta().lock()
        && let Some(meta) = map.get(&(hwnd.0 as isize))
    {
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
    false
}

pub(super) unsafe fn hit_transparent_pixel(hwnd: HWND, lparam: LPARAM) -> bool {
    let x = (lparam.0 as i16) as i32;
    let y = ((lparam.0 >> 16) as i16) as i32;
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return false;
    }
    let local_x = x - rect.left;
    let local_y = y - rect.top;
    if local_x < 0 || local_y < 0 {
        return true;
    }
    if let Ok(map) = window_meta().lock()
        && let Some(meta) = map.get(&(hwnd.0 as isize))
    {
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
    false
}
