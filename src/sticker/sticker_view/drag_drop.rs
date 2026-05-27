use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{implement, w};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, TYMED_HGLOBAL};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_DIB, CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY, IDropTarget, OleInitialize,
    RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, IDC_CROSS, LoadCursorW, SetCursor,
    WINDOW_EX_STYLE, WINDOW_STYLE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};
use windows::core::PCWSTR;

use crate::sticker::sticker_core::{ClipboardPayload, StickerId};

use super::{
    present_layered, push_event, to_wide, window_meta, WindowMeta, DRAG_GHOST_CLASS_NAME,
    DRAG_HOLD_TO_GROUP_MS, OLE_DRAG_OVER_COUNT, ViewEvent,
};

static DRAG_GHOST_HWND: OnceLock<Mutex<Option<isize>>> = OnceLock::new();
static BOX_SELECT_HWND: OnceLock<Mutex<Option<isize>>> = OnceLock::new();

fn drag_ghost_hwnd() -> &'static Mutex<Option<isize>> {
    DRAG_GHOST_HWND.get_or_init(|| Mutex::new(None))
}

fn box_select_hwnd() -> &'static Mutex<Option<isize>> {
    BOX_SELECT_HWND.get_or_init(|| Mutex::new(None))
}

pub(super) unsafe fn handle_drop_files(hwnd: HWND, wparam: WPARAM) {
    let hdrop = HDROP(wparam.0 as *mut _);
    let count = DragQueryFileW(hdrop, 0xFFFFFFFF, None);
    let mut paths: Vec<PathBuf> = Vec::new();

    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, None);
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        DragQueryFileW(hdrop, i, Some(&mut buf));
        if let Some(last) = buf.last() {
            if *last == 0 {
                buf.pop();
            }
        }
        let path_str = String::from_utf16_lossy(&buf);
        paths.push(PathBuf::from(path_str));
    }

    DragFinish(hdrop);

    let target = window_meta()
        .lock()
        .ok()
        .and_then(|map| map.get(&(hwnd.0 as isize)).map(|m| (m.sticker_id, m.group_frame_for)));

    let Some((target_id, target_group)) = target else {
        eprintln!(
            "[drag-drop] hwnd={:?} target not found; file_count={}",
            hwnd, count
        );
        return;
    };

    eprintln!(
        "[drag-drop] target_sticker={:?} target_group={:?} file_count={} paths={:?}",
        target_id,
        target_group,
        paths.len(),
        paths
    );

    if !paths.is_empty() {
        push_event(ViewEvent::ExternalDrop {
            id: target_id,
            paths,
        });
        return;
    }

    match crate::windows_platform::read_clipboard_payload() {
        Ok(Some(payload)) => {
            eprintln!(
                "[drag-drop] no file object, fallback clipboard payload={} target_sticker={:?}",
                summarize_clipboard_payload(&payload),
                target_id,
            );
            push_event(ViewEvent::ExternalDropPayload {
                id: target_id,
                payload,
                source: "clipboard-fallback",
            });
        }
        Ok(None) => {
            eprintln!(
                "[drag-drop] no file object and clipboard payload unavailable (target_sticker={:?})",
                target_id,
            );
        }
        Err(err) => {
            eprintln!(
                "[drag-drop] clipboard fallback failed for target_sticker={:?}: {}",
                target_id,
                err
            );
        }
    }
}

fn summarize_clipboard_payload(payload: &ClipboardPayload) -> String {
    match payload {
        ClipboardPayload::Paths(paths) => format!("Paths(count={})", paths.len()),
        ClipboardPayload::Folder(path) => format!("Folder(path={})", path.display()),
        ClipboardPayload::Text(text) => format!("Text(chars={})", text.chars().count()),
        ClipboardPayload::Html(html) => format!("Html(chars={})", html.chars().count()),
        ClipboardPayload::Buffer(buf) => format!("Buffer(bytes={})", buf.len()),
    }
}

#[implement(IDropTarget)]
struct StickerOleDropTarget {
    hwnd_key: isize,
    sticker_id: StickerId,
}

impl StickerOleDropTarget {
    fn new(hwnd: HWND, sticker_id: StickerId) -> Self {
        Self {
            hwnd_key: hwnd.0 as isize,
            sticker_id,
        }
    }
}

impl StickerOleDropTarget_Impl {
    fn target_id(&self) -> StickerId {
        self.sticker_id
    }
}

#[allow(non_snake_case)]
impl windows::Win32::System::Ole::IDropTarget_Impl for StickerOleDropTarget_Impl {
    fn DragEnter(
        &self,
        p_data_obj: windows_core::Ref<'_, IDataObject>,
        _grf_key_state: MODIFIERKEYS_FLAGS,
        pt: &windows::Win32::Foundation::POINTL,
        pdw_effect: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::Result<()> {
        if !pdw_effect.is_null() {
            unsafe {
                *pdw_effect = DROPEFFECT_COPY;
            }
        }
        OLE_DRAG_OVER_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let target = self.target_id();
        eprintln!(
            "[drag-ole] DragEnter hwnd_key={} target={:?} pt=({}, {}) has_data_obj={}",
            self.hwnd_key,
            target,
            pt.x,
            pt.y,
            !p_data_obj.is_null()
        );
        Ok(())
    }

    fn DragOver(
        &self,
        _grf_key_state: MODIFIERKEYS_FLAGS,
        _pt: &windows::Win32::Foundation::POINTL,
        pdw_effect: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::Result<()> {
        if !pdw_effect.is_null() {
            unsafe {
                *pdw_effect = DROPEFFECT_COPY;
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        OLE_DRAG_OVER_COUNT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        eprintln!(
            "[drag-ole] DragLeave hwnd_key={} target={:?}",
            self.hwnd_key,
            self.target_id()
        );
        Ok(())
    }

    fn Drop(
        &self,
        p_data_obj: windows_core::Ref<'_, IDataObject>,
        _grf_key_state: MODIFIERKEYS_FLAGS,
        pt: &windows::Win32::Foundation::POINTL,
        pdw_effect: *mut windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::Result<()> {
        if !pdw_effect.is_null() {
            unsafe {
                *pdw_effect = DROPEFFECT_COPY;
            }
        }

        let target_id = self.target_id();
        let t0 = Instant::now();

        eprintln!(
            "[drag-ole] Drop hwnd_key={} target={:?} pt=({}, {}) has_data_obj={}",
            self.hwnd_key,
            target_id,
            pt.x,
            pt.y,
            !p_data_obj.is_null()
        );

        if let Some(data_obj) = p_data_obj.as_ref() {
            if let Some(payload) = extract_payload_from_data_object(data_obj) {
                eprintln!(
                    "[drag-ole] Drop extracted payload={} target={:?} elapsed={:?}",
                    summarize_clipboard_payload(&payload),
                    target_id,
                    t0.elapsed()
                );
                push_event(ViewEvent::ExternalDropPayload {
                    id: target_id,
                    payload,
                    source: "ole-data-object",
                });
                OLE_DRAG_OVER_COUNT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                return Ok(());
            }
        }

        eprintln!(
            "[drag-ole] Drop: no payload extracted from IDataObject target={:?} elapsed={:?}",
            target_id,
            t0.elapsed()
        );
        OLE_DRAG_OVER_COUNT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
}

pub(super) fn register_ole_drop_target(hwnd: HWND, sticker_id: StickerId) {
    unsafe {
        if let Err(err) = OleInitialize(None) {
            eprintln!("[drag-ole] OleInitialize failed for {:?}: {}", hwnd, err);
            return;
        }

        let target: IDropTarget = StickerOleDropTarget::new(hwnd, sticker_id).into();
        match RegisterDragDrop(hwnd, &target) {
            Ok(_) => {
                let _ = Box::leak(Box::new(target));
                eprintln!("[drag-ole] RegisterDragDrop success hwnd={:?}", hwnd);
            }
            Err(err) => {
                eprintln!("[drag-ole] RegisterDragDrop failed hwnd={:?}: {}", hwnd, err);
            }
        }
    }
}

pub(super) fn unregister_ole_drop_target(hwnd: HWND) {
    unsafe {
        let _ = RevokeDragDrop(hwnd);
    }
}

fn parse_text_as_paths_from_drop(text: &str) -> Option<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim().trim_matches('"');
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.contains("://") || trimmed.starts_with("//") || trimmed.starts_with("\\\\") {
            continue;
        }
        let p = PathBuf::from(trimmed);
        if p.exists() {
            paths.push(p);
        }
    }
    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

fn extract_payload_from_data_object(data_obj: &IDataObject) -> Option<ClipboardPayload> {
    let t0 = Instant::now();

    if let Some(paths) = read_drop_hdrop_paths(data_obj)
        && !paths.is_empty()
    {
        eprintln!("[drag-ole] extract: CF_HDROP ok, {} paths, {:?}", paths.len(), t0.elapsed());
        return Some(ClipboardPayload::Paths(paths));
    }
    eprintln!("[drag-ole] extract: CF_HDROP not available, {:?}", t0.elapsed());

    let html_format = unsafe { RegisterClipboardFormatW(w!("HTML Format")) };
    if html_format != 0
        && let Some(bytes) = read_drop_hglobal_bytes(data_obj, html_format as u16, 8 * 1024 * 1024)
    {
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        if end > 0 {
            let html = String::from_utf8_lossy(&bytes[..end]).to_string();
            if !html.trim().is_empty() {
                eprintln!("[drag-ole] extract: HTML Format ok, {} chars, {:?}", html.len(), t0.elapsed());
                return Some(ClipboardPayload::Html(html));
            }
        }
    }
    eprintln!("[drag-ole] extract: HTML Format not available, {:?}", t0.elapsed());

    if let Some(text) = read_drop_unicode_text(data_obj) {
        if let Some(paths) = parse_text_as_paths_from_drop(&text) {
            eprintln!("[drag-ole] extract: UNICODETEXT->paths ok, {} paths, {:?}", paths.len(), t0.elapsed());
            return Some(ClipboardPayload::Paths(paths));
        }
        if !text.trim().is_empty() {
            eprintln!("[drag-ole] extract: UNICODETEXT ok, {} chars, {:?}", text.len(), t0.elapsed());
            return Some(ClipboardPayload::Text(text));
        }
    }
    eprintln!("[drag-ole] extract: UNICODETEXT not available, {:?}", t0.elapsed());

    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    if png_format != 0
        && let Some(bytes) = read_drop_hglobal_bytes(data_obj, png_format as u16, 64 * 1024 * 1024)
        && !bytes.is_empty()
    {
        eprintln!("[drag-ole] extract: PNG ok, {} bytes, {:?}", bytes.len(), t0.elapsed());
        return Some(ClipboardPayload::Buffer(bytes));
    }
    eprintln!("[drag-ole] extract: PNG not available, {:?}", t0.elapsed());

    let image_png_format = unsafe { RegisterClipboardFormatW(w!("image/png")) };
    if image_png_format != 0
        && let Some(bytes) = read_drop_hglobal_bytes(data_obj, image_png_format as u16, 64 * 1024 * 1024)
        && !bytes.is_empty()
    {
        eprintln!("[drag-ole] extract: image/png ok, {} bytes, {:?}", bytes.len(), t0.elapsed());
        return Some(ClipboardPayload::Buffer(bytes));
    }
    eprintln!("[drag-ole] extract: image/png not available, {:?}", t0.elapsed());

    if let Some(bytes) = read_drop_hglobal_bytes(data_obj, CF_DIB.0 as u16, 64 * 1024 * 1024)
        && !bytes.is_empty()
    {
        eprintln!("[drag-ole] extract: CF_DIB found, {} bytes, converting to PNG...", bytes.len());
        if let Some(png) = crate::windows_platform::dib_to_png(&bytes) {
            eprintln!("[drag-ole] extract: CF_DIB->PNG ok, {} bytes, {:?}", png.len(), t0.elapsed());
            return Some(ClipboardPayload::Buffer(png));
        }
        eprintln!("[drag-ole] extract: CF_DIB->PNG conversion failed, {:?}", t0.elapsed());
    } else {
        eprintln!("[drag-ole] extract: CF_DIB not available, {:?}", t0.elapsed());
    }

    eprintln!("[drag-ole] extract: no payload found, total {:?}", t0.elapsed());
    None
}

fn read_drop_hdrop_paths(data_obj: &IDataObject) -> Option<Vec<PathBuf>> {
    let mut medium = read_drop_stgmedium(data_obj, CF_HDROP.0 as u16)?;
    let hdrop = unsafe { HDROP(medium.u.hGlobal.0) };
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    let mut paths = Vec::new();
    for i in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, i, None) };
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        unsafe {
            DragQueryFileW(hdrop, i, Some(&mut buf));
        }
        if let Some(last) = buf.last()
            && *last == 0
        {
            buf.pop();
        }
        paths.push(PathBuf::from(String::from_utf16_lossy(&buf)));
    }
    unsafe {
        ReleaseStgMedium(&mut medium);
    }
    if paths.is_empty() { None } else { Some(paths) }
}

fn read_drop_unicode_text(data_obj: &IDataObject) -> Option<String> {
    let bytes = read_drop_hglobal_bytes(data_obj, CF_UNICODETEXT.0 as u16, 8 * 1024 * 1024)?;
    if bytes.len() < 2 {
        return None;
    }
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        let v = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        if v == 0 {
            break;
        }
        units.push(v);
        i += 2;
    }
    if units.is_empty() {
        None
    } else {
        Some(String::from_utf16_lossy(&units))
    }
}

fn read_drop_hglobal_bytes(data_obj: &IDataObject, cf_format: u16, max_bytes: usize) -> Option<Vec<u8>> {
    let mut medium = read_drop_stgmedium(data_obj, cf_format)?;
    let hglobal = unsafe { medium.u.hGlobal };
    let ptr = unsafe { GlobalLock(hglobal) as *const u8 };
    if ptr.is_null() {
        unsafe {
            ReleaseStgMedium(&mut medium);
        }
        return None;
    }
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 || size > max_bytes {
        unsafe {
            let _ = GlobalUnlock(hglobal);
            ReleaseStgMedium(&mut medium);
        }
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, size).to_vec() };
    unsafe {
        let _ = GlobalUnlock(hglobal);
        ReleaseStgMedium(&mut medium);
    }
    Some(bytes)
}

fn read_drop_stgmedium(data_obj: &IDataObject, cf_format: u16) -> Option<STGMEDIUM> {
    let format = FORMATETC {
        cfFormat: cf_format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0 as u32,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    if let Ok(medium) = unsafe { data_obj.GetData(&format) } {
        Some(medium)
    } else {
        None
    }
}

pub(super) fn clear_board_preview_emphasis() {
    let mut to_invalidate: Vec<HWND> = Vec::new();
    if let Ok(mut map) = window_meta().lock() {
        let now = Instant::now();
        for (key, meta) in map.iter_mut() {
            if meta.group_frame_for.is_some() {
                meta.preview_emphasis_until = now;
                meta.prepared_w = 0;
                to_invalidate.push(HWND(*key as *mut _));
            }
        }
    }

    unsafe {
        for hwnd in to_invalidate {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

pub(super) fn clear_board_dim() {
    let mut to_invalidate: Vec<HWND> = Vec::new();
    if let Ok(mut map) = window_meta().lock() {
        let now = Instant::now();
        for (key, meta) in map.iter_mut() {
            if meta.group_frame_for.is_some() {
                meta.drag_dim_until = now;
                meta.prepared_w = 0;
                to_invalidate.push(HWND(*key as *mut _));
            }
        }
    }

    unsafe {
        for hwnd in to_invalidate {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

pub(super) fn update_drag_hold_preview(
    sticker_id: StickerId,
    screen_pt: POINT,
    current_group: Option<crate::sticker_core::GroupId>,
) {
    let mut map = match window_meta().lock() {
        Ok(m) => m,
        Err(_) => return,
    };

    let mut target_board = find_deepest_board_at_point(&map, screen_pt, sticker_id);
    let now = Instant::now();

    let self_hwnd_key = map
        .iter()
        .find_map(|(k, m)| (m.sticker_id == sticker_id).then_some(*k));
    let Some(self_key) = self_hwnd_key else {
        return;
    };

    // Do not allow entering another group while the cursor is still inside
    // the current group's frame range.
    if let Some(cur_gid) = current_group
        && point_in_group_frame(&map, screen_pt, cur_gid)
    {
        target_board = Some(cur_gid);
    }

    if current_group.is_some() && target_board == current_group {
        if let Some(meta) = map.get_mut(&self_key) {
            meta.drag_target_board = None;
            meta.drag_target_since = None;
            meta.drag_out_since = None;
            meta.drag_hover_anchor = Some(screen_pt);
        }
        drop(map);
        dismiss_drag_ghost();
        crate::components::mouse_hint::dismiss();
        return;
    }

    {
        let Some(meta) = map.get_mut(&self_key) else {
            return;
        };

        let moved = if let Some(anchor) = meta.drag_hover_anchor {
            (screen_pt.x - anchor.x).abs() > DRAG_HOVER_STILL_PX
                || (screen_pt.y - anchor.y).abs() > DRAG_HOVER_STILL_PX
        } else {
            false
        };

        if moved {
            meta.drag_hover_anchor = Some(screen_pt);
            // Only count hold delay while hovering almost still.
            meta.drag_target_since = None;
            meta.drag_out_since = None;
        } else if meta.drag_hover_anchor.is_none() {
            meta.drag_hover_anchor = Some(screen_pt);
        }
        let almost_still = !moved;

        if let Some(tb) = target_board {
            if Some(tb) != meta.drag_target_board {
                meta.drag_target_board = Some(tb);
                meta.drag_target_since = if almost_still { Some(now) } else { None };
            } else if meta.drag_target_since.is_none() {
                if almost_still {
                    meta.drag_target_since = Some(now);
                }
            } else if !almost_still {
                meta.drag_target_since = None;
            }
        } else {
            meta.drag_target_board = None;
            meta.drag_target_since = None;
        }

        if current_group.is_some() && target_board.is_none() {
            if almost_still && meta.drag_out_since.is_none() {
                meta.drag_out_since = Some(now);
            } else if !almost_still {
                meta.drag_out_since = None;
            }
        } else {
            meta.drag_out_since = None;
        }
    }

    if let Some(tb) = target_board {
        let hold_ready = map
            .get(&self_key)
            .and_then(|m| m.drag_target_since)
            .map(|since| since.elapsed() >= Duration::from_millis(DRAG_HOLD_TO_GROUP_MS))
            .unwrap_or(false);

        if hold_ready {
            let cur = unsafe { LoadCursorW(None, IDC_CROSS).unwrap_or_default() };
            let _ = unsafe { SetCursor(Some(cur)) };

            for (key, m) in map.iter_mut() {
                if m.group_frame_for == Some(tb) {
                    m.preview_emphasis_until = now + Duration::from_millis(120);
                    m.prepared_w = 0;
                    unsafe {
                        let _ = InvalidateRect(Some(HWND(*key as *mut _)), None, false);
                    }
                }
            }

            drop(map);
            crate::components::mouse_hint::show(screen_pt, "入组");
        } else {
            drop(map);
            crate::components::mouse_hint::dismiss();
        }

        dismiss_drag_ghost();
    } else if current_group.is_some() {
        let hold_ready = map
            .get(&self_key)
            .and_then(|m| m.drag_out_since)
            .map(|since| since.elapsed() >= Duration::from_millis(DRAG_HOLD_TO_GROUP_MS))
            .unwrap_or(false);
        if !hold_ready {
            drop(map);
            dismiss_drag_ghost();
            crate::components::mouse_hint::dismiss();
            return;
        }

        if let Some(src_group) = current_group {
            for (key, m) in map.iter_mut() {
                if m.group_frame_for == Some(src_group) {
                    m.drag_dim_until = now + Duration::from_millis(120);
                    m.prepared_w = 0;
                    unsafe {
                        let _ = InvalidateRect(Some(HWND(*key as *mut _)), None, false);
                    }
                }
            }
        }

        let self_prepared;
        let self_w;
        let self_h;
        let self_opacity;
        {
            let Some(meta) = map.get(&self_key) else {
                return;
            };
            self_prepared = meta.prepared_bgra.clone();
            self_w = meta.last_w;
            self_h = meta.last_h;
            self_opacity = meta.opacity;
        }
        drop(map);
        show_drag_ghost(screen_pt, &self_prepared, self_w, self_h, self_opacity);
        crate::components::mouse_hint::show(screen_pt, "移出当前组");
    } else {
        drop(map);
        dismiss_drag_ghost();
        crate::components::mouse_hint::dismiss();
    }
}

fn find_deepest_board_at_point(
    map: &HashMap<isize, WindowMeta>,
    pt: POINT,
    drag_sticker_id: StickerId,
) -> Option<crate::sticker_core::GroupId> {
    let mut candidates: Vec<(crate::sticker_core::GroupId, i64, i32)> = Vec::new();

    for meta in map.values() {
        let Some(bid) = meta.group_frame_for else {
            continue;
        };
        if meta.sticker_id == drag_sticker_id {
            continue;
        }
        if !meta.last_visible {
            continue;
        }

        let l = meta.last_x;
        let t = meta.last_y;
        let r = l + meta.last_w;
        let b = t + meta.last_h;
        if pt.x < l || pt.x >= r || pt.y < t || pt.y >= b {
            continue;
        }

        let area = (meta.last_w as i64).saturating_mul(meta.last_h as i64);
        candidates.push((bid, area, meta.z_order));
    }

    candidates.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| b.2.cmp(&a.2)));
    candidates.first().map(|v| v.0)
}

fn point_in_group_frame(
    map: &HashMap<isize, WindowMeta>,
    pt: POINT,
    group_id: crate::sticker_core::GroupId,
) -> bool {
    map.values().any(|meta| {
        if meta.group_frame_for != Some(group_id) || !meta.last_visible {
            return false;
        }

        let l = meta.last_x;
        let t = meta.last_y;
        let r = l + meta.last_w;
        let b = t + meta.last_h;
        pt.x >= l && pt.x < r && pt.y >= t && pt.y < b
    })
}

const DRAG_GHOST_MAX_DIM: i32 = 120;
const DRAG_GHOST_ALPHA: u8 = 160;
const DRAG_HOVER_STILL_PX: i32 = 6;

pub(super) fn show_drag_ghost(
    cursor: POINT,
    source_bgra: &[u8],
    src_w: i32,
    src_h: i32,
    _src_opacity: u8,
) {
    if src_w <= 0 || src_h <= 0 {
        return;
    }

    let aspect = src_w as f32 / src_h as f32;
    let (ghost_w, ghost_h) = if src_w >= src_h {
        let w = DRAG_GHOST_MAX_DIM;
        let h = (w as f32 / aspect).round() as i32;
        (w.max(16), h.max(16))
    } else {
        let h = DRAG_GHOST_MAX_DIM;
        let w = (h as f32 * aspect).round() as i32;
        (w.max(16), h.max(16))
    };

    let gw = ghost_w as usize;
    let gh = ghost_h as usize;
    let sw = src_w as usize;
    let sh = src_h as usize;
    let mut ghost_bgra = vec![0u8; gw * gh * 4];
    if source_bgra.len() >= sw * sh * 4 {
        for gy in 0..gh {
            let sy = (gy * sh / gh).min(sh - 1);
            for gx in 0..gw {
                let sx = (gx * sw / gw).min(sw - 1);
                let si = (sy * sw + sx) * 4;
                let di = (gy * gw + gx) * 4;
                let sa = *source_bgra.get(si + 3).unwrap_or(&255) as u16;
                let ga = (sa * DRAG_GHOST_ALPHA as u16 / 255) as u8;
                if sa > 0 {
                    ghost_bgra[di] = (source_bgra[si] as u16 * ga as u16 / sa.max(1)) as u8;
                    ghost_bgra[di + 1] =
                        (source_bgra[si + 1] as u16 * ga as u16 / sa.max(1)) as u8;
                    ghost_bgra[di + 2] =
                        (source_bgra[si + 2] as u16 * ga as u16 / sa.max(1)) as u8;
                }
                ghost_bgra[di + 3] = ga;
            }
        }
    } else {
        for gy in 0..gh {
            for gx in 0..gw {
                let di = (gy * gw + gx) * 4;
                let border = gx == 0 || gy == 0 || gx == gw - 1 || gy == gh - 1;
                let (r, g, b, a) = if border {
                    (210u8, 210u8, 210u8, 200u8)
                } else {
                    (238u8, 238u8, 238u8, 140u8)
                };
                ghost_bgra[di] = ((b as u16 * a as u16) / 255) as u8;
                ghost_bgra[di + 1] = ((g as u16 * a as u16) / 255) as u8;
                ghost_bgra[di + 2] = ((r as u16 * a as u16) / 255) as u8;
                ghost_bgra[di + 3] = a;
            }
        }
    }

    let offset_x = cursor.x - ghost_w / 2 + 8;
    let offset_y = cursor.y - ghost_h / 2 + 8;

    unsafe {
        let mut existing = drag_ghost_hwnd().lock().ok();
        if let Some(ref guard) = existing {
            if let Some(gh_key) = **guard {
                let gh_hwnd = HWND(gh_key as *mut _);
                let _ = present_layered(gh_hwnd, offset_x, offset_y, ghost_w, ghost_h, &ghost_bgra, 255);
                return;
            }
        }

        let class_name = to_wide(DRAG_GHOST_CLASS_NAME);
        let title = to_wide("DragGhost");
        let gh_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(
                WS_EX_LAYERED.0
                    | WS_EX_TOOLWINDOW.0
                    | WS_EX_TOPMOST.0
                    | WS_EX_TRANSPARENT.0
                    | WS_EX_NOACTIVATE.0,
            ),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
            offset_x,
            offset_y,
            ghost_w,
            ghost_h,
            None,
            None,
            None,
            None,
        );
        if let Ok(h) = gh_hwnd {
            let _ = present_layered(h, offset_x, offset_y, ghost_w, ghost_h, &ghost_bgra, 255);
            if let Some(ref mut guard) = existing {
                **guard = Some(h.0 as isize);
            }
        }
    }
}

pub(super) fn dismiss_drag_ghost() {
    if let Ok(mut guard) = drag_ghost_hwnd().lock() {
        if let Some(key) = guard.take() {
            unsafe {
                let _ = DestroyWindow(HWND(key as *mut _));
            }
        }
    }
}

pub(super) fn show_box_select_overlay(start: POINT, current: POINT) {
    let x = start.x.min(current.x);
    let y = start.y.min(current.y);
    let w = (start.x - current.x).unsigned_abs() as i32;
    let h = (start.y - current.y).unsigned_abs() as i32;
    if w < 2 || h < 2 {
        return;
    }
    let uw = w as usize;
    let uh = h as usize;
    let mut bgra = vec![0u8; uw * uh * 4];
    for py in 0..uh {
        for px in 0..uw {
            let i = (py * uw + px) * 4;
            let border = px < 2 || px >= uw - 2 || py < 2 || py >= uh - 2;
            let (r, g, b, a) = if border {
                (60u8, 140u8, 230u8, 200u8)
            } else {
                (60u8, 140u8, 230u8, 40u8)
            };
            bgra[i] = ((b as u16 * a as u16) / 255) as u8;
            bgra[i + 1] = ((g as u16 * a as u16) / 255) as u8;
            bgra[i + 2] = ((r as u16 * a as u16) / 255) as u8;
            bgra[i + 3] = a;
        }
    }

    unsafe {
        let mut existing = box_select_hwnd().lock().ok();
        if let Some(ref guard) = existing {
            if let Some(key) = **guard {
                let bh = HWND(key as *mut _);
                let _ = present_layered(bh, x, y, w, h, &bgra, 255);
                return;
            }
        }

        let class_name = to_wide(DRAG_GHOST_CLASS_NAME);
        let title = to_wide("BoxSelect");
        let bh = CreateWindowExW(
            WINDOW_EX_STYLE(
                WS_EX_LAYERED.0
                    | WS_EX_TOOLWINDOW.0
                    | WS_EX_TOPMOST.0
                    | WS_EX_TRANSPARENT.0
                    | WS_EX_NOACTIVATE.0,
            ),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
            x,
            y,
            w,
            h,
            None,
            None,
            None,
            None,
        );
        if let Ok(bh) = bh {
            let _ = present_layered(bh, x, y, w, h, &bgra, 255);
            if let Some(ref mut guard) = existing {
                **guard = Some(bh.0 as isize);
            }
        }
    }
}

pub(super) fn dismiss_box_select_overlay() {
    let hwnd_to_destroy = {
        if let Ok(mut guard) = box_select_hwnd().lock() {
            guard.take()
        } else {
            None
        }
    };

    if let Some(key) = hwnd_to_destroy {
        unsafe {
            let _ = DestroyWindow(HWND(key as *mut _));
        }
    }
}

pub(super) unsafe extern "system" fn drag_ghost_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
