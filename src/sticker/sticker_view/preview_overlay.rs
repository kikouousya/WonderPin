use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use std::collections::HashMap;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_SHIFT,
};
use windows::Win32::UI::Input::Pointer::{GetPointerInfo, POINTER_INFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, KillTimer, PT_TOUCH, SetTimer, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_RBUTTONUP, WM_TIMER, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE, HTCLIENT,
    MA_NOACTIVATE,
};

use crate::sticker::sticker_core::{StickerId, Vec2};

use super::{
    cfg_preview_zoom, find_meta_by_sticker, monitor_rect_at, present_layered, to_wide,
    window_meta, RenderContent, PREVIEW_ANIM_DURATION_MS,
};

pub(super) const PREVIEW_OVERLAY_CLASS: &str = "WonderPinPreviewOverlay";
const PREVIEW_ANIM_TIMER_ID: usize = 4204;
const PREVIEW_ANIM_TICK_MS: u32 = 8;

#[derive(Clone)]
struct PreviewOverlayState {
    sticker_id: StickerId,
    src_bgra: Vec<u8>,
    src_w: i32,
    src_h: i32,
    mon_x: i32,
    mon_y: i32,
    mon_w: i32,
    mon_h: i32,
    zoom: f32,
    vp_x0: f32,
    vp_y0: f32,
    overlay_bgra: Vec<u8>,
    drag_active: bool,
    drag_last_x: i32,
    drag_last_y: i32,
    rotate_drag_active: bool,
    rotate_last_angle: f32,
    last_mclick_time: Option<Instant>,
    last_x1click_time: Option<Instant>,
    last_x2click_time: Option<Instant>,
    // ─── Touch state (WM_POINTER) ───
    /// Active pointer contacts in screen coordinates.
    touch_contacts: HashMap<u32, POINT>,
    /// Time of first finger contact in the current gesture, used to detect
    /// quick taps (which dismiss the preview).
    touch_gesture_start: Option<Instant>,
    /// Initial single-finger contact position in screen coords, for tap
    /// movement-gating.
    touch_gesture_start_pt: POINT,
    /// True once any contact has moved beyond the tap threshold; suppresses
    /// the dismiss-on-up tap.
    touch_gesture_moved: bool,
    /// Maximum number of fingers seen during the current gesture (so a
    /// pinch isn't accidentally treated as a single-tap on lift).
    touch_max_count: usize,
    /// Last single-finger position used for pan deltas.
    touch_prev_single: Option<POINT>,
    /// Two-finger pinch baseline: midpoint and finger separation.
    touch_prev_two_center: Option<(f32, f32)>,
    touch_prev_two_distance: Option<f32>,
}

static PREVIEW_OVERLAY_HWND: OnceLock<Mutex<Option<isize>>> = OnceLock::new();
static PREVIEW_OVERLAY_STATE: OnceLock<Mutex<Option<PreviewOverlayState>>> = OnceLock::new();
static PREVIEW_ANIM_STATE: OnceLock<Mutex<Option<(Instant, bool)>>> = OnceLock::new();

fn preview_overlay_hwnd() -> &'static Mutex<Option<isize>> {
    PREVIEW_OVERLAY_HWND.get_or_init(|| Mutex::new(None))
}

fn preview_overlay_state() -> &'static Mutex<Option<PreviewOverlayState>> {
    PREVIEW_OVERLAY_STATE.get_or_init(|| Mutex::new(None))
}

fn preview_anim_state() -> &'static Mutex<Option<(Instant, bool)>> {
    PREVIEW_ANIM_STATE.get_or_init(|| Mutex::new(None))
}

fn lparam_x(lparam: LPARAM) -> i32 {
    ((lparam.0 as i32) & 0xFFFF) as i16 as i32
}

fn lparam_y(lparam: LPARAM) -> i32 {
    (((lparam.0 as i32) >> 16) & 0xFFFF) as i16 as i32
}

fn wheel_delta(wparam: WPARAM) -> i32 {
    (((wparam.0 as u32) >> 16) & 0xFFFF) as i16 as i32
}

fn render_preview_overlay_buffer(state: &mut PreviewOverlayState) {
    let uw = state.mon_w.max(1) as usize;
    let uh = state.mon_h.max(1) as usize;
    let sw = state.src_w.max(1) as usize;
    let sh = state.src_h.max(1) as usize;
    if state.overlay_bgra.len() != uw * uh * 4 {
        state.overlay_bgra = vec![0u8; uw * uh * 4];
    }

    if state.src_bgra.len() < sw * sh * 4 {
        return;
    }

    for py in 0..uh {
        for px in 0..uw {
            let sx = (state.vp_x0 + (px as f32) / state.zoom).round() as i32;
            let sy = (state.vp_y0 + (py as f32) / state.zoom).round() as i32;
            let di = (py * uw + px) * 4;
            if sx >= 0 && sx < sw as i32 && sy >= 0 && sy < sh as i32 {
                let si = (sy as usize * sw + sx as usize) * 4;
                state.overlay_bgra[di] = state.src_bgra[si];
                state.overlay_bgra[di + 1] = state.src_bgra[si + 1];
                state.overlay_bgra[di + 2] = state.src_bgra[si + 2];
                state.overlay_bgra[di + 3] = state.src_bgra[si + 3];
            } else {
                state.overlay_bgra[di] = 15;
                state.overlay_bgra[di + 1] = 15;
                state.overlay_bgra[di + 2] = 15;
                state.overlay_bgra[di + 3] = 200;
            }
        }
    }
}

fn scale_bgra_nearest(src: &[u8], sw: i32, sh: i32, dw: i32, dh: i32) -> Vec<u8> {
    if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 {
        return Vec::new();
    }
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let usw = sw as usize;
    let udw = dw as usize;
    let udh = dh as usize;
    let mut out = vec![0u8; udw * udh * 4];
    for y in 0..udh {
        let sy = ((y as f32) * (sh as f32) / (dh as f32)).floor() as i32;
        let sy = sy.clamp(0, sh - 1) as usize;
        for x in 0..udw {
            let sx = ((x as f32) * (sw as f32) / (dw as f32)).floor() as i32;
            let sx = sx.clamp(0, sw - 1) as usize;
            let si = (sy * usw + sx) * 4;
            let di = (y * udw + x) * 4;
            if si + 3 < src.len() {
                out[di] = src[si];
                out[di + 1] = src[si + 1];
                out[di + 2] = src[si + 2];
                out[di + 3] = src[si + 3];
            }
        }
    }
    out
}

fn current_preview_anim_visual() -> (u8, f32, bool, bool) {
    let anim_opt = if let Ok(anim) = preview_anim_state().lock() {
        anim.clone()
    } else {
        None
    };
    let Some((start, fading_in)) = anim_opt else {
        return (255, 1.0, false, true);
    };
    let elapsed_ms = start.elapsed().as_millis() as u64;
    let progress = (elapsed_ms as f32 / PREVIEW_ANIM_DURATION_MS as f32).clamp(0.0, 1.0);
    let opacity_frac = if fading_in { progress } else { 1.0 - progress };
    let alpha = (opacity_frac * 255.0).round() as u8;
    let scale = 0.9 + opacity_frac * 0.1;
    (alpha, scale, progress >= 1.0, fading_in)
}

fn present_preview_overlay(hwnd: HWND, alpha: u8, scale_frac: f32) {
    let state_opt = if let Ok(guard) = preview_overlay_state().lock() {
        guard.clone()
    } else {
        None
    };
    let Some(state) = state_opt else {
        return;
    };

    let dw = ((state.mon_w as f32) * scale_frac).round().max(1.0) as i32;
    let dh = ((state.mon_h as f32) * scale_frac).round().max(1.0) as i32;
    let dx = state.mon_x + (state.mon_w - dw) / 2;
    let dy = state.mon_y + (state.mon_h - dh) / 2;
    let frame_bgra = scale_bgra_nearest(&state.overlay_bgra, state.mon_w, state.mon_h, dw, dh);
    if frame_bgra.is_empty() {
        return;
    }
    unsafe {
        let _ = present_layered(hwnd, dx, dy, dw, dh, &frame_bgra, alpha);
    }
}

/// Handle WM_POINTER* messages on the preview overlay (touch only).
/// Returns `Some(LRESULT)` to consume the message, `None` to fall through.
unsafe fn handle_preview_pointer(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
) -> Option<LRESULT> {
    const WM_POINTERUPDATE: u32 = 0x0245;
    const WM_POINTERDOWN: u32 = 0x0246;
    const WM_POINTERUP: u32 = 0x0247;
    const TAP_MOVE_THRESHOLD_PX: i32 = 12;
    const TAP_MAX_MS: u128 = 300;

    let pid = (wparam.0 & 0xFFFF) as u32;
    let mut info = POINTER_INFO::default();
    if GetPointerInfo(pid, &mut info).is_err() {
        return None;
    }
    if info.pointerType != PT_TOUCH {
        return None;
    }
    let pt = POINT {
        x: info.ptPixelLocation.x,
        y: info.ptPixelLocation.y,
    };

    let mut should_dismiss = false;
    let mut needs_present = false;

    if let Ok(mut guard) = preview_overlay_state().lock() {
        let Some(state) = guard.as_mut() else {
            return Some(LRESULT(0));
        };

        match msg {
            WM_POINTERDOWN => {
                state.touch_contacts.insert(pid, pt);
                let count = state.touch_contacts.len();
                if state.touch_gesture_start.is_none() {
                    state.touch_gesture_start = Some(Instant::now());
                    state.touch_gesture_start_pt = pt;
                    state.touch_gesture_moved = false;
                    state.touch_max_count = 1;
                } else {
                    state.touch_max_count = state.touch_max_count.max(count);
                }
                if count == 1 {
                    state.touch_prev_single = Some(pt);
                    state.touch_prev_two_distance = None;
                    state.touch_prev_two_center = None;
                } else if count >= 2 {
                    // Initialize pinch baseline from the first two contacts.
                    let pts: Vec<POINT> =
                        state.touch_contacts.values().copied().collect();
                    let a = pts[0];
                    let b = pts[1];
                    let dx = (a.x - b.x) as f32;
                    let dy = (a.y - b.y) as f32;
                    state.touch_prev_two_distance = Some((dx * dx + dy * dy).sqrt());
                    state.touch_prev_two_center = Some((
                        (a.x as f32 + b.x as f32) * 0.5,
                        (a.y as f32 + b.y as f32) * 0.5,
                    ));
                    state.touch_prev_single = None;
                    state.drag_active = false;
                }
            }
            WM_POINTERUPDATE => {
                if !state.touch_contacts.contains_key(&pid) {
                    return Some(LRESULT(0));
                }
                state.touch_contacts.insert(pid, pt);
                let dx0 = pt.x - state.touch_gesture_start_pt.x;
                let dy0 = pt.y - state.touch_gesture_start_pt.y;
                if dx0 * dx0 + dy0 * dy0
                    > TAP_MOVE_THRESHOLD_PX * TAP_MOVE_THRESHOLD_PX
                {
                    state.touch_gesture_moved = true;
                }
                let count = state.touch_contacts.len();
                if count == 1 {
                    // Single-finger pan: mirror mouse drag.
                    if let Some(prev) = state.touch_prev_single {
                        let dx = pt.x - prev.x;
                        let dy = pt.y - prev.y;
                        if dx != 0 || dy != 0 {
                            state.vp_x0 -= (dx as f32) / state.zoom;
                            state.vp_y0 -= (dy as f32) / state.zoom;
                            needs_present = true;
                        }
                    }
                    state.touch_prev_single = Some(pt);
                } else if count >= 2 {
                    // Two-finger pinch zoom around centroid.
                    let pts: Vec<POINT> =
                        state.touch_contacts.values().copied().collect();
                    let a = pts[0];
                    let b = pts[1];
                    let dxs = (a.x - b.x) as f32;
                    let dys = (a.y - b.y) as f32;
                    let dist = (dxs * dxs + dys * dys).sqrt().max(1.0);
                    let cx = (a.x as f32 + b.x as f32) * 0.5;
                    let cy = (a.y as f32 + b.y as f32) * 0.5;
                    if let (Some(prev_dist), Some((pcx, pcy))) =
                        (state.touch_prev_two_distance, state.touch_prev_two_center)
                    {
                        // Pan by centroid delta.
                        let pan_dx = cx - pcx;
                        let pan_dy = cy - pcy;
                        if pan_dx != 0.0 || pan_dy != 0.0 {
                            state.vp_x0 -= pan_dx / state.zoom;
                            state.vp_y0 -= pan_dy / state.zoom;
                        }
                        // Zoom by distance ratio, anchored at centroid.
                        let ratio = (dist / prev_dist.max(1.0)).clamp(0.5, 2.0);
                        if (ratio - 1.0).abs() > 0.001 {
                            let mx = (cx - state.mon_x as f32)
                                .clamp(0.0, (state.mon_w - 1) as f32);
                            let my = (cy - state.mon_y as f32)
                                .clamp(0.0, (state.mon_h - 1) as f32);
                            let fx = state.vp_x0 + mx / state.zoom;
                            let fy = state.vp_y0 + my / state.zoom;
                            let new_zoom = (state.zoom * ratio).clamp(0.05, 64.0);
                            state.zoom = new_zoom;
                            state.vp_x0 = fx - mx / state.zoom;
                            state.vp_y0 = fy - my / state.zoom;
                        }
                        needs_present = true;
                    }
                    state.touch_prev_two_distance = Some(dist);
                    state.touch_prev_two_center = Some((cx, cy));
                }
            }
            WM_POINTERUP => {
                state.touch_contacts.remove(&pid);
                let count = state.touch_contacts.len();
                if count < 2 {
                    state.touch_prev_two_distance = None;
                    state.touch_prev_two_center = None;
                }
                if count == 1 {
                    // Reset baseline so the remaining finger doesn't jump.
                    if let Some(p) = state.touch_contacts.values().next().copied() {
                        state.touch_prev_single = Some(p);
                    }
                }
                if count == 0 {
                    let elapsed = state
                        .touch_gesture_start
                        .map(|t| t.elapsed().as_millis())
                        .unwrap_or(u128::MAX);
                    let was_tap = !state.touch_gesture_moved
                        && state.touch_max_count == 1
                        && elapsed <= TAP_MAX_MS;
                    state.touch_gesture_start = None;
                    state.touch_gesture_moved = false;
                    state.touch_max_count = 0;
                    state.touch_prev_single = None;
                    if was_tap {
                        should_dismiss = true;
                    }
                }
            }
            _ => {}
        }
    }

    if needs_present {
        if let Ok(mut guard) = preview_overlay_state().lock() {
            if let Some(state) = guard.as_mut() {
                render_preview_overlay_buffer(state);
            }
        }
        let (alpha, scale, _, _) = current_preview_anim_visual();
        present_preview_overlay(hwnd, alpha, scale);
    }
    if should_dismiss {
        dismiss_preview_overlay();
    }
    Some(LRESULT(0))
}

pub(super) unsafe extern "system" fn preview_overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        WM_LBUTTONDOWN => {
            if let Ok(mut guard) = preview_overlay_state().lock() {
                if let Some(state) = guard.as_mut() {
                    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                    let rotate_drag = super::action_combo_matches_btn(
                        super::ACTION_DRAG_ROTATE_IN_WINDOW,
                        "LButton",
                        ctrl,
                        shift,
                    );
                    state.rotate_drag_active = rotate_drag;
                    state.drag_active = !rotate_drag;
                    state.drag_last_x = lparam_x(lparam);
                    state.drag_last_y = lparam_y(lparam);
                    if rotate_drag {
                        let cx = state.mon_w as f32 * 0.5;
                        let cy = state.mon_h as f32 * 0.5;
                        state.rotate_last_angle =
                            (state.drag_last_y as f32 - cy).atan2(state.drag_last_x as f32 - cx);
                    }
                }
            }
            let _ = SetCapture(hwnd);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let mut changed = false;
            if let Ok(mut guard) = preview_overlay_state().lock() {
                if let Some(state) = guard.as_mut() {
                    if state.rotate_drag_active {
                        let mx = lparam_x(lparam);
                        let my = lparam_y(lparam);
                        let cx = state.mon_w as f32 * 0.5;
                        let cy = state.mon_h as f32 * 0.5;
                        let next_angle = (my as f32 - cy).atan2(mx as f32 - cx);
                        let mut delta = next_angle - state.rotate_last_angle;
                        while delta > std::f32::consts::PI {
                            delta -= std::f32::consts::TAU;
                        }
                        while delta < -std::f32::consts::PI {
                            delta += std::f32::consts::TAU;
                        }
                        let delta_deg = delta.to_degrees().round() as i32;
                        if delta_deg != 0 {
                            super::push_event(super::ViewEvent::StickerRotatedInWindow {
                                id: state.sticker_id,
                                delta_deg,
                            });
                            state.rotate_last_angle = next_angle;
                        }
                    } else if state.drag_active {
                        let mx = lparam_x(lparam);
                        let my = lparam_y(lparam);
                        let dx = mx - state.drag_last_x;
                        let dy = my - state.drag_last_y;
                        state.drag_last_x = mx;
                        state.drag_last_y = my;
                        state.vp_x0 -= (dx as f32) / state.zoom;
                        state.vp_y0 -= (dy as f32) / state.zoom;
                        render_preview_overlay_buffer(state);
                        changed = true;
                    }
                }
            }
            if changed {
                let (alpha, scale, _, _) = current_preview_anim_visual();
                present_preview_overlay(hwnd, alpha, scale);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if let Ok(mut guard) = preview_overlay_state().lock() {
                if let Some(state) = guard.as_mut() {
                    state.drag_active = false;
                    state.rotate_drag_active = false;
                }
            }
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let allow_zoom = super::action_combo_matches(super::ACTION_SCROLL_ZOOM, ctrl, shift)
                || super::action_combo_matches(super::ACTION_SCROLL_ZOOM_IN_WINDOW, ctrl, shift);
            if !allow_zoom {
                return LRESULT(0);
            }
            let mut changed = false;
            if let Ok(mut guard) = preview_overlay_state().lock() {
                if let Some(state) = guard.as_mut() {
                    let delta = wheel_delta(wparam);
                    if delta != 0 {
                        let steps = (delta as f32) / 120.0;
                        let factor = 1.15f32.powf(steps);
                        let new_zoom = (state.zoom * factor).clamp(0.1, 24.0);
                        if (new_zoom - state.zoom).abs() > f32::EPSILON {
                            let mx = (lparam_x(lparam) - state.mon_x).clamp(0, state.mon_w - 1) as f32;
                            let my = (lparam_y(lparam) - state.mon_y).clamp(0, state.mon_h - 1) as f32;
                            let fx = state.vp_x0 + mx / state.zoom;
                            let fy = state.vp_y0 + my / state.zoom;
                            state.zoom = new_zoom;
                            state.vp_x0 = fx - mx / state.zoom;
                            state.vp_y0 = fy - my / state.zoom;
                            render_preview_overlay_buffer(state);
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                let (alpha, scale, _, _) = current_preview_anim_visual();
                present_preview_overlay(hwnd, alpha, scale);
            }
            return LRESULT(0);
        }
        WM_MBUTTONUP => {
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let mut click_action: Option<(StickerId, bool)> = None;
            if let Ok(mut guard) = preview_overlay_state().lock()
                && let Some(state) = guard.as_mut()
            {
                let now = Instant::now();
                let is_double_click = state
                    .last_mclick_time
                    .map(|t| now.duration_since(t) < std::time::Duration::from_millis(400))
                    .unwrap_or(false);
                if is_double_click {
                    state.last_mclick_time = None;
                } else {
                    state.last_mclick_time = Some(now);
                }
                click_action = Some((state.sticker_id, is_double_click));
            }
            if let Some((sid, is_double_click)) = click_action {
                let _ = super::dispatch_pointer_click_actions(
                    sid,
                    "MButton",
                    ctrl,
                    shift,
                    is_double_click,
                );
            }
            return LRESULT(0);
        }
        msg if msg == super::WM_XBUTTONUP => {
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let xbtn = (wparam.0 >> 16) & 0xFFFF; // 1 = XButton1, 2 = XButton2
            let btn_str = if xbtn == 1 { "XButton1" } else { "XButton2" };
            let mut click_action: Option<(StickerId, bool)> = None;
            if let Ok(mut guard) = preview_overlay_state().lock()
                && let Some(state) = guard.as_mut()
            {
                let now = Instant::now();
                let is_double_click = if xbtn == 1 {
                    state
                        .last_x1click_time
                        .map(|t| now.duration_since(t) < std::time::Duration::from_millis(400))
                        .unwrap_or(false)
                } else {
                    state
                        .last_x2click_time
                        .map(|t| now.duration_since(t) < std::time::Duration::from_millis(400))
                        .unwrap_or(false)
                };
                if xbtn == 1 {
                    if is_double_click {
                        state.last_x1click_time = None;
                    } else {
                        state.last_x1click_time = Some(now);
                    }
                } else if is_double_click {
                    state.last_x2click_time = None;
                } else {
                    state.last_x2click_time = Some(now);
                }
                click_action = Some((state.sticker_id, is_double_click));
            }
            if let Some((sid, is_double_click)) = click_action {
                let _ = super::dispatch_pointer_click_actions(
                    sid,
                    btn_str,
                    ctrl,
                    shift,
                    is_double_click,
                );
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == PREVIEW_ANIM_TIMER_ID {
                tick_preview_overlay_animation();
                return LRESULT(0);
            }
        }
        WM_RBUTTONUP => {
            dismiss_preview_overlay();
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            if let Ok(mut guard) = preview_overlay_state().lock() {
                if let Some(state) = guard.as_mut() {
                    state.drag_active = false;
                    state.rotate_drag_active = false;
                }
            }
            return LRESULT(0);
        }
        WM_NCHITTEST => {
            return LRESULT(HTCLIENT as isize);
        }
        // ─── Touch (WM_POINTER) ──────────────────────────────────────
        // 0x0245 WM_POINTERUPDATE, 0x0246 WM_POINTERDOWN, 0x0247 WM_POINTERUP.
        0x0246 | 0x0245 | 0x0247 => {
            if let Some(r) = handle_preview_pointer(hwnd, msg, wparam) {
                return r;
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Returns `true` if the preview overlay window currently exists (visible or fading).
pub fn is_preview_overlay_visible() -> bool {
    if let Ok(guard) = preview_overlay_hwnd().lock() {
        guard.is_some()
    } else {
        false
    }
}

pub fn show_preview_overlay(sticker_id: StickerId, focus: Vec2) {
    let (src_bgra, src_w, src_h, focus_img_x, focus_img_y, crop_factor) = {
        let map = match window_meta().lock() {
            Ok(m) => m,
            Err(_) => return,
        };
        let meta = match find_meta_by_sticker(&map, sticker_id) {
            Some(m) => m,
            None => return,
        };

        // Always source from the original (or hi-res) RGBA image so the
        // preview is sharp regardless of how small `prepared_bgra` was at
        // the current window resolution (e.g. thumbnail mode or shrunk view
        // would otherwise produce a tiny mosaic when blown up to fullscreen).
        let (img_w, img_h, src_bgra) = match &meta.content {
            RenderContent::Image { base, hi_res, .. } => {
                let chosen = hi_res.as_ref().unwrap_or(base);
                let w = chosen.width() as i32;
                let h = chosen.height() as i32;
                if w <= 0 || h <= 0 {
                    return;
                }
                // Convert RGBA → BGRA for layered window blit.
                let raw = chosen.as_raw();
                let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
                for i in 0..(w as usize * h as usize) {
                    let s = i * 4;
                    bgra[s]     = raw[s + 2];
                    bgra[s + 1] = raw[s + 1];
                    bgra[s + 2] = raw[s];
                    bgra[s + 3] = raw[s + 3];
                }
                (w, h, bgra)
            }
            _ => return,
        };

        // Map focus point from screen → image coords through the sticker
        // window's on-screen rect. When a crop is active, the cursor at
        // fraction (rx,ry) within the window maps into the *cropped* sub-rect
        // of the original image, not the full image.
        let win_w = meta.last_w.max(1) as f32;
        let win_h = meta.last_h.max(1) as f32;
        let ratio_x = ((focus.x - meta.last_x as f32) / win_w).clamp(0.0, 1.0);
        let ratio_y = ((focus.y - meta.last_y as f32) / win_h).clamp(0.0, 1.0);
        let (focus_img_x, focus_img_y) = if let Some(crop) = &meta.crop {
            (crop.x + ratio_x * crop.w, crop.y + ratio_y * crop.h)
        } else {
            (ratio_x * (img_w as f32), ratio_y * (img_h as f32))
        };

        // Compute how zoomed-in the sticker currently is (via crop). The
        // preview shows the *full* uncropped image, but starts at a zoom
        // level multiplied by the current crop factor so the user perceives
        // continuity with what they were looking at in the sticker window.
        let crop_factor = if let Some(crop) = &meta.crop {
            let fx = if crop.w > 0.5 {
                (img_w as f32) / crop.w
            } else {
                1.0
            };
            let fy = if crop.h > 0.5 {
                (img_h as f32) / crop.h
            } else {
                1.0
            };
            fx.min(fy).max(1.0)
        } else {
            1.0
        };

        (src_bgra, img_w, img_h, focus_img_x, focus_img_y, crop_factor)
    };

    if let Ok(mut map) = window_meta().lock() {
        for meta in map.values_mut() {
            meta.preview_overlay_active = meta.sticker_id == sticker_id;
        }
    }

    let (mon_x, mon_y, mon_w, mon_h) = monitor_rect_at(focus.x as i32, focus.y as i32);
    if mon_w <= 0 || mon_h <= 0 {
        return;
    }

    let zoom = cfg_preview_zoom() * crop_factor;

    let vp_w = mon_w as f32 / zoom;
    let vp_h = mon_h as f32 / zoom;
    let vp_x0 = focus_img_x - vp_w * 0.5;
    let vp_y0 = focus_img_y - vp_h * 0.5;

    let mut state = PreviewOverlayState {
        sticker_id,
        src_bgra,
        src_w,
        src_h,
        mon_x,
        mon_y,
        mon_w,
        mon_h,
        zoom,
        vp_x0,
        vp_y0,
        overlay_bgra: vec![0u8; (mon_w as usize) * (mon_h as usize) * 4],
        drag_active: false,
        drag_last_x: 0,
        drag_last_y: 0,
        rotate_drag_active: false,
        rotate_last_angle: 0.0,
        last_mclick_time: None,
        last_x1click_time: None,
        last_x2click_time: None,
        touch_contacts: HashMap::new(),
        touch_gesture_start: None,
        touch_gesture_start_pt: POINT { x: 0, y: 0 },
        touch_gesture_moved: false,
        touch_max_count: 0,
        touch_prev_single: None,
        touch_prev_two_center: None,
        touch_prev_two_distance: None,
    };
    render_preview_overlay_buffer(&mut state);
    if let Ok(mut guard) = preview_overlay_state().lock() {
        *guard = Some(state);
    }

    let mut target_hwnd: Option<HWND> = None;
    if let Ok(guard) = preview_overlay_hwnd().lock() {
        if let Some(key) = *guard {
            target_hwnd = Some(HWND(key as *mut _));
        }
    }

    unsafe {
        if target_hwnd.is_none() {
            let class_name = to_wide(PREVIEW_OVERLAY_CLASS);
            let title = to_wide("PreviewOverlay");
            let oh = CreateWindowExW(
                WINDOW_EX_STYLE(
                    WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0 | WS_EX_NOACTIVATE.0,
                ),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
                mon_x,
                mon_y,
                mon_w,
                mon_h,
                None,
                None,
                None,
                None,
            );
            if let Ok(h) = oh {
                if let Ok(mut guard) = preview_overlay_hwnd().lock() {
                    *guard = Some(h.0 as isize);
                }
                target_hwnd = Some(h);
            }
        }
    }

    if let Some(h) = target_hwnd {
        if let Ok(mut anim) = preview_anim_state().lock() {
            *anim = Some((Instant::now(), true));
        }
        present_preview_overlay(h, 0, 0.9);
        unsafe {
            let _ = SetTimer(Some(h), PREVIEW_ANIM_TIMER_ID, PREVIEW_ANIM_TICK_MS, None);
        }
    }
}

pub fn dismiss_preview_overlay() {
    if let Ok(mut map) = window_meta().lock() {
        for meta in map.values_mut() {
            meta.preview_overlay_active = false;
        }
    }

    if let Ok(guard) = preview_overlay_hwnd().lock() {
        if let Some(key) = *guard {
            if let Ok(mut anim) = preview_anim_state().lock() {
                *anim = Some((Instant::now(), false));
            }
            unsafe {
                let h = HWND(key as *mut _);
                let _ = SetTimer(Some(h), PREVIEW_ANIM_TIMER_ID, PREVIEW_ANIM_TICK_MS, None);
            }
        }
    }
}

pub(crate) fn tick_preview_overlay_animation() {
    let hwnd_opt = if let Ok(guard) = preview_overlay_hwnd().lock() {
        *guard
    } else {
        None
    };
    let Some(key) = hwnd_opt else {
        return;
    };
    let hwnd = HWND(key as *mut _);
    let (alpha, scale, done, fading_in) = current_preview_anim_visual();
    present_preview_overlay(hwnd, alpha, scale);

    if done {
        if let Ok(mut anim) = preview_anim_state().lock() {
            *anim = None;
        }
        unsafe {
            let _ = KillTimer(Some(hwnd), PREVIEW_ANIM_TIMER_ID);
        }
        if !fading_in {
            destroy_preview_overlay_window();
        }
    }
}

pub(super) fn raise_preview_overlay_topmost() {
    if let Ok(guard) = preview_overlay_hwnd().lock() {
        if let Some(raw) = *guard {
            let po = HWND(raw as *mut _);
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    po,
                    Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOREDRAW,
                );
            }
        }
    }
}

fn destroy_preview_overlay_window() {
    if let Ok(mut guard) = preview_overlay_hwnd().lock() {
        if let Some(key) = guard.take() {
            unsafe {
                let _ = KillTimer(Some(HWND(key as *mut _)), PREVIEW_ANIM_TIMER_ID);
                let _ = DestroyWindow(HWND(key as *mut _));
            }
        }
    }
    if let Ok(mut guard) = preview_overlay_state().lock() {
        *guard = None;
    }
    if let Ok(mut anim) = preview_anim_state().lock() {
        *anim = None;
    }
}
