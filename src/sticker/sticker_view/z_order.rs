use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, GetWindowLongW, GWL_EXSTYLE,
    HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOREDRAW, SWP_NOSIZE, WS_EX_TOPMOST,
};

use crate::components::context_menu;
use crate::sticker::sticker_core::{Sticker, StickerId, StickerManager, StickerSource};

use super::{preview_overlay, window_meta, StickerViewManager};

// ─── Debug z-order overlay ───────────────────────────────────────────

pub(crate) static DEBUG_Z_VIEW: AtomicBool = AtomicBool::new(false);
/// Maps HWND key → z-order pass index (0 = bottom-most).
static DEBUG_Z_MAP: OnceLock<Mutex<HashMap<isize, i32>>> = OnceLock::new();

pub(crate) fn debug_z_map() -> &'static Mutex<HashMap<isize, i32>> {
    DEBUG_Z_MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Toggle the debug z-order overlay on every sticker / header window.
pub fn toggle_debug_z_view() -> bool {
    let new = !DEBUG_Z_VIEW.load(Ordering::Relaxed);
    DEBUG_Z_VIEW.store(new, Ordering::Relaxed);
    // Force all windows to repaint so the overlay appears/disappears.
    if let Ok(map) = window_meta().lock() {
        for key in map.keys() {
            unsafe {
                let _ = InvalidateRect(Some(HWND(*key as *mut _)), None, false);
            }
        }
    }
    // Also invalidate header windows.
    if let Ok(by_board) = crate::sticker::sticker_group::group_header::header_hwnd_by_board_lock() {
        for key in by_board.values() {
            unsafe {
                let _ = InvalidateRect(Some(HWND(*key as *mut _)), None, false);
            }
        }
    }
    new
}

pub fn is_debug_z_view() -> bool {
    DEBUG_Z_VIEW.load(Ordering::Relaxed)
}

/// Draw a z-order debug badge (index number) onto a pre-multiplied BGRA buffer.
/// `label` is the text to render, drawn at top-left with a colored background.
pub(crate) fn draw_debug_z_badge(bgra: &mut [u8], stride: usize, _h: usize, label: &str, color: [u8; 3]) {
    // Simple 5×7 bitmap font for digits 0-9, minus, colon, space, and letters.
    const GLYPH_W: usize = 5;
    const GLYPH_H: usize = 7;
    #[rustfmt::skip]
    const DIGITS: [[u8; 35]; 10] = [
        [0,1,1,1,0, 1,0,0,0,1, 1,0,0,1,1, 1,0,1,0,1, 1,1,0,0,1, 1,0,0,0,1, 0,1,1,1,0], // 0
        [0,0,1,0,0, 0,1,1,0,0, 0,0,1,0,0, 0,0,1,0,0, 0,0,1,0,0, 0,0,1,0,0, 0,1,1,1,0], // 1
        [0,1,1,1,0, 1,0,0,0,1, 0,0,0,0,1, 0,0,1,1,0, 0,1,0,0,0, 1,0,0,0,0, 1,1,1,1,1], // 2
        [0,1,1,1,0, 1,0,0,0,1, 0,0,0,0,1, 0,0,1,1,0, 0,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0], // 3
        [0,0,0,1,0, 0,0,1,1,0, 0,1,0,1,0, 1,0,0,1,0, 1,1,1,1,1, 0,0,0,1,0, 0,0,0,1,0], // 4
        [1,1,1,1,1, 1,0,0,0,0, 1,1,1,1,0, 0,0,0,0,1, 0,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0], // 5
        [0,1,1,1,0, 1,0,0,0,0, 1,1,1,1,0, 1,0,0,0,1, 1,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0], // 6
        [1,1,1,1,1, 0,0,0,0,1, 0,0,0,1,0, 0,0,1,0,0, 0,0,1,0,0, 0,0,1,0,0, 0,0,1,0,0], // 7
        [0,1,1,1,0, 1,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0, 1,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0], // 8
        [0,1,1,1,0, 1,0,0,0,1, 1,0,0,0,1, 0,1,1,1,1, 0,0,0,0,1, 0,0,0,0,1, 0,1,1,1,0], // 9
    ];
    #[rustfmt::skip]
    const MINUS: [u8; 35] = [0,0,0,0,0, 0,0,0,0,0, 0,0,0,0,0, 1,1,1,1,1, 0,0,0,0,0, 0,0,0,0,0, 0,0,0,0,0];
    #[rustfmt::skip]
    const LETTER_H: [u8; 35] = [1,0,0,0,1, 1,0,0,0,1, 1,0,0,0,1, 1,1,1,1,1, 1,0,0,0,1, 1,0,0,0,1, 1,0,0,0,1];
    #[rustfmt::skip]
    const LETTER_S: [u8; 35] = [0,1,1,1,0, 1,0,0,0,0, 0,1,1,0,0, 0,0,1,1,0, 0,0,0,0,1, 0,0,0,0,1, 0,1,1,1,0];
    #[rustfmt::skip]
    const LETTER_G: [u8; 35] = [0,1,1,1,0, 1,0,0,0,0, 1,0,0,0,0, 1,0,0,1,1, 1,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0];
    #[rustfmt::skip]
    const LETTER_F: [u8; 35] = [1,1,1,1,1, 1,0,0,0,0, 1,0,0,0,0, 1,1,1,1,0, 1,0,0,0,0, 1,0,0,0,0, 1,0,0,0,0];
    #[rustfmt::skip]
    const COLON: [u8; 35] = [0,0,0,0,0, 0,0,1,0,0, 0,0,0,0,0, 0,0,0,0,0, 0,0,0,0,0, 0,0,1,0,0, 0,0,0,0,0];

    fn glyph_for(ch: char) -> Option<&'static [u8; 35]> {
        match ch {
            '0'..='9' => Some(&DIGITS[ch as usize - '0' as usize]),
            '-' => Some(&MINUS),
            ':' => Some(&COLON),
            'H' | 'h' => Some(&LETTER_H),
            'S' | 's' => Some(&LETTER_S),
            'G' | 'g' => Some(&LETTER_G),
            'F' | 'f' => Some(&LETTER_F),
            _ => None,
        }
    }

    let scale = 2usize; // 2x pixel scale
    let pad = 2usize;
    let char_count = label.chars().filter(|c| glyph_for(*c).is_some() || *c == ' ').count();
    let badge_w = pad * 2 + char_count * (GLYPH_W * scale + 1);
    let badge_h = pad * 2 + GLYPH_H * scale;

    // Draw background rectangle (premultiplied BGRA, 180 alpha).
    let bg_a = 180u8;
    let bg_r = ((color[0] as u16 * bg_a as u16) / 255) as u8;
    let bg_g = ((color[1] as u16 * bg_a as u16) / 255) as u8;
    let bg_b = ((color[2] as u16 * bg_a as u16) / 255) as u8;

    for row in 0..badge_h {
        if row >= _h { break; }
        for col in 0..badge_w {
            if col >= stride { break; }
            let idx = (row * stride + col) * 4;
            if idx + 3 < bgra.len() {
                bgra[idx]     = bg_b;
                bgra[idx + 1] = bg_g;
                bgra[idx + 2] = bg_r;
                bgra[idx + 3] = bg_a;
            }
        }
    }

    // Draw text glyphs (white, fully opaque).
    let mut cx = pad;
    for ch in label.chars() {
        if ch == ' ' {
            cx += GLYPH_W * scale + 1;
            continue;
        }
        let Some(glyph) = glyph_for(ch) else {
            continue;
        };
        for gy in 0..GLYPH_H {
            for gx in 0..GLYPH_W {
                if glyph[gy * GLYPH_W + gx] == 0 { continue; }
                for sy in 0..scale {
                    for sx in 0..scale {
                        let px = cx + gx * scale + sx;
                        let py = pad + gy * scale + sy;
                        if px >= stride || py >= _h { continue; }
                        let idx = (py * stride + px) * 4;
                        if idx + 3 < bgra.len() {
                            bgra[idx]     = 255;
                            bgra[idx + 1] = 255;
                            bgra[idx + 2] = 255;
                            bgra[idx + 3] = 255;
                        }
                    }
                }
            }
        }
        cx += GLYPH_W * scale + 1;
    }
}

#[derive(Clone, Copy)]
enum ZOrderItem {
    Sticker(StickerId),
    Header(crate::sticker_core::GroupId),
}

pub(super) fn hierarchical_render_order(manager: &StickerManager) -> Vec<StickerId> {
    let mut result = Vec::with_capacity(manager.stickers.len());

    let mut roots: Vec<&Sticker> = manager
        .stickers
        .values()
        .filter(|s| s.group_id.is_none())
        .collect();
    roots.sort_by_key(|s| s.z_order);

    for sticker in roots {
        emit_sticker_tree(manager, sticker.id, &mut result);
    }

    if result.len() < manager.stickers.len() {
        let emitted: HashSet<StickerId> = result.iter().copied().collect();
        let mut orphans: Vec<&Sticker> = manager
            .stickers
            .values()
            .filter(|s| !emitted.contains(&s.id))
            .collect();
        orphans.sort_by_key(|s| s.z_order);
        for s in orphans {
            result.push(s.id);
        }
    }

    result
}

fn emit_sticker_tree(manager: &StickerManager, id: StickerId, out: &mut Vec<StickerId>) {
    out.push(id);

    let Some(sticker) = manager.stickers.get(&id) else {
        return;
    };
    let StickerSource::Group(group_id) = sticker.source else {
        return;
    };
    let Some(group) = manager.groups.get(&group_id) else {
        return;
    };

    let mut children: Vec<&Sticker> = group
        .items
        .iter()
        .filter_map(|sid| manager.stickers.get(sid))
        .collect();
    children.sort_by_key(|s| s.z_order);

    for child in children {
        emit_sticker_tree(manager, child.id, out);
    }
}

fn build_header_order(manager: &StickerManager, ordered_ids: &[StickerId]) -> Vec<ZOrderItem> {
    let mut result: Vec<ZOrderItem> = Vec::with_capacity(ordered_ids.len() + manager.groups.len());

    let mut roots: Vec<&Sticker> = manager
        .stickers
        .values()
        .filter(|s| s.group_id.is_none())
        .collect();
    roots.sort_by_key(|s| s.z_order);

    for sticker in roots {
        emit_tree_with_header(manager, sticker.id, &mut result);
    }

    let sticker_count = result
        .iter()
        .filter(|i| matches!(i, ZOrderItem::Sticker(_)))
        .count();
    if sticker_count < ordered_ids.len() {
        let emitted: HashSet<StickerId> = result
            .iter()
            .filter_map(|item| {
                if let ZOrderItem::Sticker(id) = item {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect();
        for id in ordered_ids {
            if !emitted.contains(id) {
                result.push(ZOrderItem::Sticker(*id));
            }
        }
    }

    result
}

fn emit_tree_with_header(manager: &StickerManager, id: StickerId, out: &mut Vec<ZOrderItem>) {
    out.push(ZOrderItem::Sticker(id));

    let Some(sticker) = manager.stickers.get(&id) else {
        return;
    };
    let StickerSource::Group(group_id) = sticker.source else {
        return;
    };
    let Some(group) = manager.groups.get(&group_id) else {
        return;
    };

    let mut children: Vec<&Sticker> = group
        .items
        .iter()
        .filter_map(|sid| manager.stickers.get(sid))
        .collect();
    children.sort_by_key(|s| s.z_order);

    for child in children {
        emit_tree_with_header(manager, child.id, out);
    }

    out.push(ZOrderItem::Header(group_id));
}

fn apply_z_order_pass(view: &StickerViewManager, manager: &StickerManager, items: &[ZOrderItem]) {
    let debug = DEBUG_Z_VIEW.load(std::sync::atomic::Ordering::Relaxed);
    let mut debug_map = if debug { debug_z_map().lock().ok() } else { None };
    if let Some(ref mut m) = debug_map {
        m.clear();
    }
    let mut invalidate_list: Vec<HWND> = Vec::new();

    let mut non_topmost: Vec<(HWND, usize)> = Vec::new();
    let mut topmost: Vec<(HWND, usize)> = Vec::new();

    for (idx, item) in items.iter().enumerate() {
        let (hwnd, should_topmost) = match item {
            ZOrderItem::Sticker(id) => {
                let hwnd = view.hwnd_by_sticker.get(id).copied();
                let tm = manager.stickers.get(id).map_or(false, |s| s.always_on_top);
                (hwnd, tm)
            }
            ZOrderItem::Header(gid) => {
                let hwnd = crate::sticker::sticker_group::group_header::get_header_hwnd(*gid);
                let tm = manager
                    .groups
                    .get(gid)
                    .and_then(|g| g.frame_sticker_id)
                    .and_then(|fid| manager.stickers.get(&fid))
                    .map_or(false, |s| s.always_on_top);
                (hwnd, tm)
            }
        };
        if let Some(hwnd) = hwnd {
            if should_topmost {
                topmost.push((hwnd, idx));
            } else {
                non_topmost.push((hwnd, idx));
            }
            if let Some(ref mut m) = debug_map {
                let val = idx as i32 | if should_topmost { 0x4000_0000 } else { 0 };
                m.insert(hwnd.0 as isize, val);
                invalidate_list.push(hwnd);
            }
        }
    }

    drop(debug_map);

    unsafe {
        for &(hwnd, _) in &non_topmost {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TOPMOST.0 != 0 {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
                );
            }
        }
        if non_topmost.len() > 1 {
            if let Ok(mut hdwp) = BeginDeferWindowPos(non_topmost.len() as i32) {
                for &(hwnd, _) in &non_topmost {
                    if let Ok(new_hdwp) = DeferWindowPos(
                        hdwp,
                        hwnd,
                        Some(HWND_TOP),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
                    ) {
                        hdwp = new_hdwp;
                    }
                }
                let _ = EndDeferWindowPos(hdwp);
            }
        } else if non_topmost.len() == 1 {
            let _ = SetWindowPos(
                non_topmost[0].0,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
            );
        }

        if topmost.len() > 1 {
            if let Ok(mut hdwp) = BeginDeferWindowPos(topmost.len() as i32) {
                for &(hwnd, _) in &topmost {
                    if let Ok(new_hdwp) = DeferWindowPos(
                        hdwp,
                        hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
                    ) {
                        hdwp = new_hdwp;
                    }
                }
                let _ = EndDeferWindowPos(hdwp);
            }
        } else if topmost.len() == 1 {
            let _ = SetWindowPos(
                topmost[0].0,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
            );
        }

        if context_menu::is_any_open() {
            context_menu::raise_all_menus();
        }

        preview_overlay::raise_preview_overlay_topmost();
    }

    if debug {
        for hwnd in invalidate_list {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }
}

pub(super) fn apply_hierarchical_z_order(view: &StickerViewManager, manager: &StickerManager) {
    let ordered_ids = hierarchical_render_order(manager);
    let header_order = build_header_order(manager, &ordered_ids);
    apply_z_order_pass(view, manager, &header_order);
}
