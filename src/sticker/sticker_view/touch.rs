//! Touch gesture handling for sticker windows.
//!
//! Uses the WM_POINTER API (Windows 8+) to track up to three touch contacts.
//!
//! Dispatch is driven entirely by the regular pointer-action binding map
//! using the synthetic mouse-button tokens `OneFinger`, `TwoFinger`, and
//! `ThreeFinger`. The legacy `touch_one_finger*` / `touch_two_finger*`
//! actions are no longer consulted.
//!
//! Default mapping (see `default_pointer_bindings` in actions.rs):
//!   * **OneFinger drag**  → `pan_in_window`           (image pans inside window)
//!   * **TwoFinger drag**  → `pan_window`              (whole window moves)
//!   * **TwoFinger pinch/twist** → `pinch_scale_rotate_in_window`
//!   * **ThreeFinger pinch/twist** → `pinch_scale_rotate_window`
//!
//! Any of those actions may also be re-bound to a different finger token by
//! the user; the dispatch consults the binding map at runtime.

use std::collections::HashMap;
use std::time::Instant;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Input::Pointer::GetPointerInfo;
use windows::Win32::UI::Input::Pointer::POINTER_INFO;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, PT_TOUCH, SetTimer};

use super::actions::{
    ACTION_PAN_IN_WINDOW, ACTION_PAN_WINDOW, ACTION_PINCH_SCALE_ROTATE_IN_WINDOW,
    ACTION_PINCH_SCALE_ROTATE_WINDOW, ACTION_DETAIL_INSPECT, ACTION_GROUP_ENLARGE,
    ACTION_PREVIEW_OVERLAY, ACTION_EDGE_CROP, ACTION_EDGE_RESIZE_ASPECT,
    ACTION_EDGE_RESIZE_DEFORM,
};
use super::hit_test::detect_edge;
use super::{
    action_combo_matches_btn, action_combo_matches_btn_long,
    dispatch_pointer_click_actions, push_event, window_meta, ViewEvent,
};
use crate::sticker::sticker_core::{Edge, Vec2};

// ─── WM_POINTER message constants ────────────────────────────────────

pub(super) const WM_POINTERDOWN: u32 = 0x0246;
pub(super) const WM_POINTERUP: u32 = 0x0247;
pub(super) const WM_POINTERUPDATE: u32 = 0x0245;

/// Minimum distance (in pixels) between two fingers before we start
/// computing pinch/rotate deltas.  Prevents divide-by-zero and jitter.
const MIN_FINGER_DISTANCE: f32 = 10.0;

/// Minimum scale ratio change before emitting a scale event.
const SCALE_THRESHOLD: f32 = 0.01;

/// Minimum rotation delta (radians) before emitting a rotation event.
/// ~0.5 degrees — small enough that slow finger rotation accumulates into
/// integer-degree events frame by frame instead of being filtered out, but
/// still large enough to ignore pure pinch jitter.
const ROTATE_THRESHOLD: f32 = 0.0087;

/// Cumulative rotation (radians) the user must twist before rotation
/// events start firing for the current gesture. Prevents accidental
/// rotation while the user is just pinching to scale or pan.
/// ~10 degrees.
const ROTATE_UNLOCK_RAD: f32 = 0.1745;

// ─── Inertia constants ───────────────────────────────────────────────

/// Timer ID for touch inertia animation.
pub(super) const TOUCH_INERTIA_TIMER_ID: usize = 4206;

/// Timer ID for touch long-tap detection. Polls whether the current
/// gesture has been held still long enough to count as a long press.
pub(super) const TOUCH_LONGPRESS_TIMER_ID: usize = 4207;

/// Tick interval (ms) for the long-tap polling timer.
const LONGPRESS_TICK_MS: u32 = 33;

/// Inertia tick interval in milliseconds (~60 fps).
const INERTIA_TICK_MS: u32 = 16;

/// Friction factor applied per tick.  Lower = more friction.
const INERTIA_FRICTION: f32 = 0.92;

/// Stop inertia when velocity magnitude drops below this (px/tick).
const INERTIA_MIN_VELOCITY: f32 = 0.5;

/// Smoothing factor for exponential moving average of velocity.
/// Closer to 1.0 = more weight on the latest sample.
const VELOCITY_SMOOTHING: f32 = 0.4;

// ─── Tap constants ───────────────────────────────────────────────────

/// Maximum gesture duration that still counts as a tap (ms).
const TAP_MAX_DURATION_MS: u128 = 350;

/// Maximum movement (in pixels, from initial finger-down position) that
/// still counts as a tap rather than a drag/pan.
const TAP_MAX_MOVE_PX: f32 = 12.0;

/// Maximum interval between two consecutive single-taps that still
/// register as a double-tap (ms).
const DOUBLE_TAP_INTERVAL_MS: u128 = 400;

// ─── Per-window touch state ──────────────────────────────────────────

/// Active edge-drag gesture state for touch. Set when the first finger of
/// a fresh gesture lands on a window edge; while present, all subsequent
/// fingers contribute to the same edge resize and the normal pan / pinch
/// dispatch is bypassed.
#[derive(Debug, Clone)]
pub(super) struct TouchEdgeDrag {
    pub edge: Edge,
    /// Centroid of the active contacts at the previous frame (screen px).
    pub last_centroid: (f32, f32),
}

/// Tracks the state of active touch contacts for a single sticker window.
#[derive(Debug, Clone)]
pub(super) struct TouchState {
    /// Active pointer contacts: pointer_id → screen position.
    contacts: HashMap<u32, POINT>,
    // ── Single-finger state ──
    /// Previous single-finger position for incremental drag delta.
    prev_single: Option<(f32, f32)>,
    // ── Two-finger state ──
    /// Snapshot of the two-finger midpoint when the second finger touched
    /// (or after the last gesture frame).
    prev_center: Option<(f32, f32)>,
    /// Distance between the two fingers at the previous frame.
    prev_distance: Option<f32>,
    /// Angle between the two fingers at the previous frame.
    prev_angle: Option<f32>,
    /// Accumulated sub-degree rotation (radians) waiting to cross the
    /// integer-degree boundary so a rotation event can be emitted.
    rot_accum_rad: f32,
    // ── Three-finger state ──
    /// Centroid of the three fingers at the previous frame.
    prev_three_center: Option<(f32, f32)>,
    /// Mean distance from each finger to the centroid (used for pinch).
    prev_three_radius: Option<f32>,
    /// Bearing of finger 0 from the centroid (used for rotation).
    prev_three_angle: Option<f32>,
    /// Sub-degree rotation accumulator for 3-finger gesture.
    three_rot_accum_rad: f32,
    /// True once the user has rotated past `ROTATE_UNLOCK_DEG` for the
    /// current 2-finger gesture. Until then, rotation events are suppressed
    /// to avoid jitter while the user pinches purely to scale or pan.
    rotation_unlocked: bool,
    /// Same as `rotation_unlocked`, for the 3-finger gesture.
    three_rotation_unlocked: bool,
    // ── Velocity tracking (EMA) ──
    vel_x: f32,
    vel_y: f32,
    last_update: Option<Instant>,
    // ── Inertia animation ──
    pub(super) inertia: Option<InertiaState>,
    // ── Tap-detection state ──
    /// Time when the *first* finger of the current gesture went down.
    gesture_start: Option<Instant>,
    /// Maximum simultaneous contact count seen during the current gesture
    /// (1 / 2 / 3). Used to classify the tap as One/Two/Three-finger when the
    /// last finger lifts.
    gesture_max_count: usize,
    /// True once any finger has moved more than `TAP_MAX_MOVE_PX` from its
    /// initial position — disqualifies the gesture from being a tap.
    gesture_moved: bool,
    /// Initial position of each contact (pointer_id → down-position) for
    /// movement gating.
    down_positions: HashMap<u32, POINT>,
    /// `(time, finger_count)` of the most recent tap, used for double-tap
    /// detection.  Cleared once consumed or after the double-tap window.
    last_tap: Option<(Instant, usize)>,
    /// True once the long-tap timer has fired for the current gesture, so
    /// the subsequent finger-lift does NOT also generate a single-tap.
    long_fired: bool,
    /// Edge-drag gesture state. While `Some`, all touch input is routed to
    /// edge resize/crop dispatch instead of the normal pan / pinch paths.
    pub(super) edge_drag: Option<TouchEdgeDrag>,
}

/// State for an in-flight inertia animation after finger lift.
#[derive(Debug, Clone)]
pub(super) struct InertiaState {
    pub sticker_id: crate::sticker::sticker_core::StickerId,
    pub vx: f32,
    pub vy: f32,
    pub in_window: bool,
    pub hwnd: isize,
}

impl Default for TouchState {
    fn default() -> Self {
        Self {
            contacts: HashMap::new(),
            prev_single: None,
            prev_center: None,
            prev_distance: None,
            prev_angle: None,
            rot_accum_rad: 0.0,
            prev_three_center: None,
            prev_three_radius: None,
            prev_three_angle: None,
            three_rot_accum_rad: 0.0,
            rotation_unlocked: false,
            three_rotation_unlocked: false,
            vel_x: 0.0,
            vel_y: 0.0,
            last_update: None,
            inertia: None,
            gesture_start: None,
            gesture_max_count: 0,
            gesture_moved: false,
            down_positions: HashMap::new(),
            last_tap: None,
            long_fired: false,
            edge_drag: None,
        }
    }
}

impl TouchState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reset all tracking state.  Called when fewer than 2 fingers remain.
    fn reset_two_finger(&mut self) {
        self.prev_center = None;
        self.prev_distance = None;
        self.prev_angle = None;
        self.rot_accum_rad = 0.0;
        self.rotation_unlocked = false;
    }

    /// Reset 3-finger tracking. Called when finger count leaves 3.
    fn reset_three_finger(&mut self) {
        self.prev_three_center = None;
        self.prev_three_radius = None;
        self.prev_three_angle = None;
        self.three_rot_accum_rad = 0.0;
        self.three_rotation_unlocked = false;
    }

    /// Reset single-finger tracking.
    fn reset_single(&mut self) {
        self.prev_single = None;
        self.vel_x = 0.0;
        self.vel_y = 0.0;
        self.last_update = None;
    }

    /// Returns the two sorted pointer IDs if exactly 2 contacts exist.
    fn two_ids(&self) -> Option<(u32, u32)> {
        if self.contacts.len() == 2 {
            let mut ids: Vec<u32> = self.contacts.keys().copied().collect();
            ids.sort();
            Some((ids[0], ids[1]))
        } else {
            None
        }
    }

    fn two_points(&self) -> Option<(POINT, POINT)> {
        let (id0, id1) = self.two_ids()?;
        let p0 = self.contacts.get(&id0)?;
        let p1 = self.contacts.get(&id1)?;
        Some((*p0, *p1))
    }

    /// Returns the three sorted pointer IDs if exactly 3 contacts exist.
    fn three_ids(&self) -> Option<(u32, u32, u32)> {
        if self.contacts.len() == 3 {
            let mut ids: Vec<u32> = self.contacts.keys().copied().collect();
            ids.sort();
            Some((ids[0], ids[1], ids[2]))
        } else {
            None
        }
    }

    fn three_points(&self) -> Option<(POINT, POINT, POINT)> {
        let (id0, id1, id2) = self.three_ids()?;
        let p0 = self.contacts.get(&id0)?;
        let p1 = self.contacts.get(&id1)?;
        let p2 = self.contacts.get(&id2)?;
        Some((*p0, *p1, *p2))
    }
}

// ─── Geometry helpers ────────────────────────────────────────────────

fn midpoint(a: POINT, b: POINT) -> (f32, f32) {
    (
        (a.x as f32 + b.x as f32) * 0.5,
        (a.y as f32 + b.y as f32) * 0.5,
    )
}

fn distance(a: POINT, b: POINT) -> f32 {
    let dx = a.x as f32 - b.x as f32;
    let dy = a.y as f32 - b.y as f32;
    (dx * dx + dy * dy).sqrt()
}

fn angle(a: POINT, b: POINT) -> f32 {
    let dx = b.x as f32 - a.x as f32;
    let dy = b.y as f32 - a.y as f32;
    dy.atan2(dx)
}

fn three_centroid(a: POINT, b: POINT, c: POINT) -> (f32, f32) {
    (
        (a.x + b.x + c.x) as f32 / 3.0,
        (a.y + b.y + c.y) as f32 / 3.0,
    )
}

fn three_mean_radius(c: (f32, f32), p0: POINT, p1: POINT, p2: POINT) -> f32 {
    let r0 = ((p0.x as f32 - c.0).powi(2) + (p0.y as f32 - c.1).powi(2)).sqrt();
    let r1 = ((p1.x as f32 - c.0).powi(2) + (p1.y as f32 - c.1).powi(2)).sqrt();
    let r2 = ((p2.x as f32 - c.0).powi(2) + (p2.y as f32 - c.1).powi(2)).sqrt();
    (r0 + r1 + r2) / 3.0
}

fn angle_from_center(c: (f32, f32), p: POINT) -> f32 {
    let dy = p.y as f32 - c.1;
    let dx = p.x as f32 - c.0;
    dy.atan2(dx)
}

// ─── Extract pointer_id from WPARAM ──────────────────────────────────

fn pointer_id_from_wparam(wparam: WPARAM) -> u32 {
    (wparam.0 & 0xFFFF) as u32
}

// ─── Public handler called from sticker_wndproc ──────────────────────

/// Handle a WM_POINTER* message.  Returns `Some(LRESULT(0))` if consumed,
/// `None` if the caller should pass to DefWindowProc.
pub(super) unsafe fn handle_pointer_message(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    let pid = pointer_id_from_wparam(wparam);

    // Query the pointer info to get the screen position and pointer type.
    let mut info = POINTER_INFO::default();
    if GetPointerInfo(pid, &mut info).is_err() {
        return None;
    }

    // Only handle touch pointers.
    if info.pointerType != PT_TOUCH {
        return None;
    }

    let screen_pt = POINT {
        x: info.ptPixelLocation.x,
        y: info.ptPixelLocation.y,
    };

    let hwnd_key = hwnd.0 as isize;

    match msg {
        WM_POINTERDOWN => {
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&hwnd_key) {
                    // Cancel any running inertia animation.
                    if meta.touch_state.inertia.take().is_some() {
                        let _ = KillTimer(Some(hwnd), TOUCH_INERTIA_TIMER_ID);
                    }

                    meta.touch_state.contacts.insert(pid, screen_pt);
                    let count = meta.touch_state.contacts.len();

                    // ── Tap-tracking bookkeeping ──
                    if count == 1 && meta.touch_state.gesture_start.is_none() {
                        // First finger of a fresh gesture.
                        meta.touch_state.gesture_start = Some(Instant::now());
                        meta.touch_state.gesture_max_count = 1;
                        meta.touch_state.gesture_moved = false;
                        meta.touch_state.long_fired = false;
                        meta.touch_state.down_positions.clear();
                        // Edge-drag detection: if the first finger lands on a
                        // window edge, take over the gesture for resize/crop
                        // and bypass the normal pan / pinch dispatch.
                        if let Some(edge) = detect_edge(hwnd, screen_pt) {
                            meta.touch_state.edge_drag = Some(TouchEdgeDrag {
                                edge,
                                last_centroid: (screen_pt.x as f32, screen_pt.y as f32),
                            });
                            // Mark as moved so the long-tap timer self-cancels
                            // and a tap is not generated when the user lifts.
                            meta.touch_state.gesture_moved = true;
                        }
                        // Start the long-tap polling timer.
                        let _ = SetTimer(
                            Some(hwnd),
                            TOUCH_LONGPRESS_TIMER_ID,
                            LONGPRESS_TICK_MS,
                            None,
                        );
                    }
                    meta.touch_state.down_positions.insert(pid, screen_pt);
                    if count > meta.touch_state.gesture_max_count {
                        meta.touch_state.gesture_max_count = count;
                    }

                    if meta.touch_state.edge_drag.is_some() {
                        // Re-baseline the centroid so adding a new finger does
                        // not produce a discontinuous resize delta.
                        let n = meta.touch_state.contacts.len() as f32;
                        let (sx, sy) = meta.touch_state.contacts.values().fold(
                            (0.0f32, 0.0f32),
                            |(ax, ay), p| (ax + p.x as f32, ay + p.y as f32),
                        );
                        if let Some(eg) = meta.touch_state.edge_drag.as_mut() {
                            eg.last_centroid = (sx / n, sy / n);
                        }
                    } else if count == 1 {
                        // First finger: start single-finger drag baseline.
                        meta.touch_state.prev_single =
                            Some((screen_pt.x as f32, screen_pt.y as f32));
                    } else if count == 2 {
                        // Second finger: stop single-finger, start two-finger.
                        meta.touch_state.reset_single();
                        if let Some((p0, p1)) = meta.touch_state.two_points() {
                            meta.touch_state.prev_center = Some(midpoint(p0, p1));
                            meta.touch_state.prev_distance = Some(distance(p0, p1));
                            meta.touch_state.prev_angle = Some(angle(p0, p1));
                        }
                    } else if count == 3 {
                        // Third finger: stop two-finger, start three-finger.
                        meta.touch_state.reset_two_finger();
                        if let Some((p0, p1, p2)) = meta.touch_state.three_points() {
                            let c = three_centroid(p0, p1, p2);
                            meta.touch_state.prev_three_center = Some(c);
                            meta.touch_state.prev_three_radius =
                                Some(three_mean_radius(c, p0, p1, p2));
                            meta.touch_state.prev_three_angle =
                                Some(angle_from_center(c, p0));
                            eprintln!(
                                "[touch] 3rd finger DOWN: contacts={} pid={} centroid=({:.0},{:.0})",
                                meta.touch_state.contacts.len(), pid, c.0, c.1,
                            );
                        } else {
                            eprintln!(
                                "[touch] WARN: count==3 but three_points()==None (contacts.len={})",
                                meta.touch_state.contacts.len(),
                            );
                        }
                    } else if count > 3 {
                        eprintln!("[touch] {}-finger DOWN (>3): not handled", count);
                    }
                }
            }
            Some(LRESULT(0))
        }
        WM_POINTERUP => {
            // Tap dispatch info computed inside the lock, fired outside.
            let mut tap: Option<TapDispatch> = None;
            let mut edge_drag_ended_for: Option<crate::sticker::sticker_core::StickerId> = None;

            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&hwnd_key) {
                    let was_single = meta.touch_state.contacts.len() == 1;
                    let was_edge = meta.touch_state.edge_drag.is_some();
                    meta.touch_state.contacts.remove(&pid);
                    meta.touch_state.down_positions.remove(&pid);
                    meta.touch_state.reset_two_finger();
                    meta.touch_state.reset_three_finger();
                    meta.touch_state.reset_single();

                    let remaining = meta.touch_state.contacts.len();

                    // Edge-drag bookkeeping: re-baseline the centroid as
                    // fingers lift so the next UPDATE doesn't jump, and end
                    // the gesture once the last finger leaves.
                    if was_edge {
                        if remaining == 0 {
                            edge_drag_ended_for = Some(meta.sticker_id);
                            meta.touch_state.edge_drag = None;
                            let _ = KillTimer(Some(hwnd), TOUCH_LONGPRESS_TIMER_ID);
                            meta.touch_state.gesture_start = None;
                            meta.touch_state.gesture_max_count = 0;
                            meta.touch_state.gesture_moved = false;
                            meta.touch_state.long_fired = false;
                            meta.touch_state.down_positions.clear();
                        } else {
                            let n = remaining as f32;
                            let (sx, sy) = meta.touch_state.contacts.values().fold(
                                (0.0f32, 0.0f32),
                                |(ax, ay), p| (ax + p.x as f32, ay + p.y as f32),
                            );
                            if let Some(eg) = meta.touch_state.edge_drag.as_mut() {
                                eg.last_centroid = (sx / n, sy / n);
                            }
                        }
                    }

                    // ── Tap evaluation: only when the LAST finger lifts. ──
                    // Edge-drag gestures never produce a tap.
                    if remaining == 0 && !was_edge {
                        // Always kill the long-tap polling timer once the
                        // gesture ends.
                        let _ = KillTimer(Some(hwnd), TOUCH_LONGPRESS_TIMER_ID);
                        let long_already_fired = meta.touch_state.long_fired;
                        if let Some(start) = meta.touch_state.gesture_start.take() {
                            let elapsed = start.elapsed().as_millis();
                            let max_count = meta.touch_state.gesture_max_count;
                            let moved = meta.touch_state.gesture_moved;
                            meta.touch_state.gesture_max_count = 0;
                            meta.touch_state.gesture_moved = false;
                            meta.touch_state.long_fired = false;
                            meta.touch_state.down_positions.clear();

                            if !long_already_fired
                                && !moved
                                && elapsed <= TAP_MAX_DURATION_MS
                                && (1..=3).contains(&max_count)
                            {
                                // Detect double-tap.
                                let now = Instant::now();
                                let mut is_double = false;
                                if let Some((prev_time, prev_count)) = meta.touch_state.last_tap {
                                    if prev_count == max_count
                                        && now.duration_since(prev_time).as_millis()
                                            <= DOUBLE_TAP_INTERVAL_MS
                                    {
                                        is_double = true;
                                    }
                                }
                                if is_double {
                                    meta.touch_state.last_tap = None;
                                } else {
                                    meta.touch_state.last_tap = Some((now, max_count));
                                }

                                let token = match max_count {
                                    1 => "OneFinger",
                                    2 => "TwoFinger",
                                    _ => "ThreeFinger",
                                };
                                tap = Some(TapDispatch {
                                    sticker_id: meta.sticker_id,
                                    token,
                                    is_double,
                                });
                            }
                        }
                    }

                    if remaining == 0 && was_single {
                        // Check if we should start inertia.
                        let speed = (meta.touch_state.vel_x.powi(2)
                            + meta.touch_state.vel_y.powi(2))
                        .sqrt();
                        let in_window = action_combo_matches_btn(
                            ACTION_PAN_IN_WINDOW, "OneFinger", false, false,
                        );
                        // Single-finger inertia is honoured when EITHER pan_in_window
                        // or pan_window is bound to OneFinger.
                        let any_one_finger = in_window
                            || action_combo_matches_btn(
                                ACTION_PAN_WINDOW, "OneFinger", false, false,
                            );
                        if speed > INERTIA_MIN_VELOCITY && any_one_finger {
                            meta.touch_state.inertia = Some(InertiaState {
                                sticker_id: meta.sticker_id,
                                vx: meta.touch_state.vel_x,
                                vy: meta.touch_state.vel_y,
                                in_window,
                                hwnd: hwnd_key,
                            });
                            let _ = SetTimer(Some(hwnd), TOUCH_INERTIA_TIMER_ID, INERTIA_TICK_MS, None);
                        } else {
                            // No inertia – emit DragEnded immediately.
                            push_event(ViewEvent::DragEnded {
                                id: meta.sticker_id,
                            });
                        }
                        meta.touch_state.vel_x = 0.0;
                        meta.touch_state.vel_y = 0.0;
                        meta.touch_state.last_update = None;
                    } else if remaining == 1 {
                        // Re-init single baseline so next UPDATE doesn't jump.
                        if let Some(pt) = meta.touch_state.contacts.values().next() {
                            meta.touch_state.prev_single =
                                Some((pt.x as f32, pt.y as f32));
                        }
                        meta.touch_state.vel_x = 0.0;
                        meta.touch_state.vel_y = 0.0;
                        meta.touch_state.last_update = None;
                    } else if remaining == 2 {
                        // Re-baseline two-finger metrics so the next UPDATE
                        // doesn't emit a huge jump after dropping a finger.
                        if let Some((p0, p1)) = meta.touch_state.two_points() {
                            meta.touch_state.prev_center = Some(midpoint(p0, p1));
                            meta.touch_state.prev_distance = Some(distance(p0, p1));
                            meta.touch_state.prev_angle = Some(angle(p0, p1));
                        }
                    }
                }
            }

            // Dispatch tap outside the lock (the click handler may itself
            // touch window_meta via push_event downstream).
            if let Some(t) = tap {
                dispatch_pointer_click_actions(t.sticker_id, t.token, false, false, t.is_double);
            }
            if let Some(sid) = edge_drag_ended_for {
                push_event(ViewEvent::DragEnded { id: sid });
            }

            Some(LRESULT(0))
        }
        WM_POINTERUPDATE => {
            // Collect the data we need inside the lock, then emit events outside.
            enum TouchGesture {
                Single(SingleDrag),
                TwoFinger(GestureFrame),
                ThreeFinger(GestureFrame),
            }

            let gesture = {
                let mut map = window_meta().lock().ok()?;
                let meta = map.get_mut(&hwnd_key)?;

                // Update this pointer's position.
                if let Some(pt) = meta.touch_state.contacts.get_mut(&pid) {
                    *pt = screen_pt;
                }

                // Edge-drag mode short-circuits the regular pan / pinch
                // dispatch. The same gesture state stays active no matter how
                // many fingers join, with the action chosen at dispatch time
                // from the current contact count and the user's bindings.
                if let Some(eg) = meta.touch_state.edge_drag.clone() {
                    let n = meta.touch_state.contacts.len() as f32;
                    if n < 1.0 {
                        return Some(LRESULT(0));
                    }
                    let (sx, sy) = meta.touch_state.contacts.values().fold(
                        (0.0f32, 0.0f32),
                        |(ax, ay), p| (ax + p.x as f32, ay + p.y as f32),
                    );
                    let center = (sx / n, sy / n);
                    let dx = center.0 - eg.last_centroid.0;
                    let dy = center.1 - eg.last_centroid.1;
                    if let Some(eg) = meta.touch_state.edge_drag.as_mut() {
                        eg.last_centroid = center;
                    }
                    let token = match meta.touch_state.contacts.len() {
                        1 => "OneFinger",
                        2 => "TwoFinger",
                        _ => "ThreeFinger",
                    };
                    return {
                        let frame = EdgeDragFrame {
                            sticker_id: meta.sticker_id,
                            edge: eg.edge,
                            dx,
                            dy,
                            token,
                        };
                        drop(map);
                        emit_edge_drag(frame);
                        Some(LRESULT(0))
                    };
                }

                // Tap movement gate: if any contact strays beyond
                // TAP_MAX_MOVE_PX from its down position, the gesture is no
                // longer eligible to be a tap.
                if !meta.touch_state.gesture_moved {
                    if let Some(start_pt) = meta.touch_state.down_positions.get(&pid) {
                        let dx = screen_pt.x as f32 - start_pt.x as f32;
                        let dy = screen_pt.y as f32 - start_pt.y as f32;
                        if (dx * dx + dy * dy).sqrt() > TAP_MAX_MOVE_PX {
                            meta.touch_state.gesture_moved = true;
                        }
                    }
                }

                let count = meta.touch_state.contacts.len();
                let sid = meta.sticker_id;

                if count == 1 {
                    // ── Single-finger drag ──
                    let cur = (screen_pt.x as f32, screen_pt.y as f32);
                    let prev = meta.touch_state.prev_single?;
                    let dx = cur.0 - prev.0;
                    let dy = cur.1 - prev.1;
                    meta.touch_state.prev_single = Some(cur);

                    // Update EMA velocity for inertia.
                    let now = Instant::now();
                    if let Some(last) = meta.touch_state.last_update {
                        let dt = now.duration_since(last).as_secs_f32();
                        if dt > 0.0 && dt < 0.2 {
                            let tick_s = INERTIA_TICK_MS as f32 / 1000.0;
                            let vx = dx * tick_s / dt;
                            let vy = dy * tick_s / dt;
                            let a = VELOCITY_SMOOTHING;
                            meta.touch_state.vel_x =
                                a * vx + (1.0 - a) * meta.touch_state.vel_x;
                            meta.touch_state.vel_y =
                                a * vy + (1.0 - a) * meta.touch_state.vel_y;
                        }
                    } else {
                        meta.touch_state.vel_x = 0.0;
                        meta.touch_state.vel_y = 0.0;
                    }
                    meta.touch_state.last_update = Some(now);

                    let in_window = action_combo_matches_btn(
                        ACTION_PAN_IN_WINDOW, "OneFinger", false, false,
                    );
                    let window_level = action_combo_matches_btn(
                        ACTION_PAN_WINDOW, "OneFinger", false, false,
                    );
                    if !in_window && !window_level {
                        return Some(LRESULT(0));
                    }

                    Some(TouchGesture::Single(SingleDrag {
                        sticker_id: sid,
                        dx,
                        dy,
                        in_window,
                    }))
                } else if count == 2 {
                    // ── Two-finger gesture ──
                    let (p0, p1) = meta.touch_state.two_points()?;
                    let cur_center = midpoint(p0, p1);
                    let cur_dist = distance(p0, p1);
                    let cur_angle = angle(p0, p1);

                    let prev_center = meta.touch_state.prev_center?;
                    let prev_dist = meta.touch_state.prev_distance?;
                    let prev_angle = meta.touch_state.prev_angle?;

                    let pan_dx = cur_center.0 - prev_center.0;
                    let pan_dy = cur_center.1 - prev_center.1;
                    let scale_ratio = if prev_dist > MIN_FINGER_DISTANCE {
                        cur_dist / prev_dist
                    } else {
                        1.0
                    };
                    let mut angle_delta = cur_angle - prev_angle;
                    while angle_delta > std::f32::consts::PI {
                        angle_delta -= std::f32::consts::TAU;
                    }
                    while angle_delta < -std::f32::consts::PI {
                        angle_delta += std::f32::consts::TAU;
                    }

                    meta.touch_state.prev_center = Some(cur_center);
                    meta.touch_state.prev_distance = Some(cur_dist);
                    meta.touch_state.prev_angle = Some(cur_angle);

                    meta.touch_state.rot_accum_rad += angle_delta;
                    let emit_angle = meta.touch_state.rot_accum_rad;
                    let mut emit_deg = emit_angle.to_degrees().round() as i32;
                    if !meta.touch_state.rotation_unlocked {
                        if emit_angle.abs() >= ROTATE_UNLOCK_RAD {
                            // Threshold crossed: unlock for subsequent frames,
                            // but DO NOT emit the accumulated rotation as a
                            // jolt. Restart from zero so rotation begins
                            // smoothly from this frame onwards.
                            meta.touch_state.rotation_unlocked = true;
                        }
                        meta.touch_state.rot_accum_rad = 0.0;
                        emit_deg = 0;
                    } else if emit_deg != 0 {
                        meta.touch_state.rot_accum_rad -= (emit_deg as f32).to_radians();
                    }

                    Some(TouchGesture::TwoFinger(GestureFrame {
                        sticker_id: sid,
                        finger_token: "TwoFinger",
                        pan_dx,
                        pan_dy,
                        scale_ratio,
                        angle_delta: (emit_deg as f32).to_radians(),
                        center: cur_center,
                    }))
                } else if count == 3 {
                    // ── Three-finger gesture ──
                    let (p0, p1, p2) = meta.touch_state.three_points()?;
                    let cur_center = three_centroid(p0, p1, p2);
                    let cur_radius = three_mean_radius(cur_center, p0, p1, p2);
                    let cur_angle = angle_from_center(cur_center, p0);

                    let prev_center = meta.touch_state.prev_three_center?;
                    let prev_radius = meta.touch_state.prev_three_radius?;
                    let prev_angle = meta.touch_state.prev_three_angle?;

                    let pan_dx = cur_center.0 - prev_center.0;
                    let pan_dy = cur_center.1 - prev_center.1;
                    let scale_ratio = if prev_radius > MIN_FINGER_DISTANCE {
                        cur_radius / prev_radius
                    } else {
                        1.0
                    };
                    let mut angle_delta = cur_angle - prev_angle;
                    while angle_delta > std::f32::consts::PI {
                        angle_delta -= std::f32::consts::TAU;
                    }
                    while angle_delta < -std::f32::consts::PI {
                        angle_delta += std::f32::consts::TAU;
                    }

                    meta.touch_state.prev_three_center = Some(cur_center);
                    meta.touch_state.prev_three_radius = Some(cur_radius);
                    meta.touch_state.prev_three_angle = Some(cur_angle);

                    meta.touch_state.three_rot_accum_rad += angle_delta;
                    let emit_angle = meta.touch_state.three_rot_accum_rad;
                    let mut emit_deg = emit_angle.to_degrees().round() as i32;
                    if !meta.touch_state.three_rotation_unlocked {
                        if emit_angle.abs() >= ROTATE_UNLOCK_RAD {
                            // Threshold crossed: unlock for subsequent frames,
                            // but do not emit the accumulated rotation as a
                            // jolt. Restart from zero.
                            meta.touch_state.three_rotation_unlocked = true;
                        }
                        meta.touch_state.three_rot_accum_rad = 0.0;
                        emit_deg = 0;
                    } else if emit_deg != 0 {
                        meta.touch_state.three_rot_accum_rad -=
                            (emit_deg as f32).to_radians();
                    }

                    Some(TouchGesture::ThreeFinger(GestureFrame {
                        sticker_id: sid,
                        finger_token: "ThreeFinger",
                        pan_dx,
                        pan_dy,
                        scale_ratio,
                        angle_delta: (emit_deg as f32).to_radians(),
                        center: cur_center,
                    }))
                } else {
                    None
                }
            };

            match gesture {
                Some(TouchGesture::Single(s)) => emit_single_drag(s),
                Some(TouchGesture::TwoFinger(g)) | Some(TouchGesture::ThreeFinger(g)) => {
                    emit_gesture_events(g)
                }
                None => {}
            }

            Some(LRESULT(0))
        }
        _ => None,
    }
}

// ─── Internal event emission ─────────────────────────────────────────

/// Tap dispatch payload, computed inside the lock and fired outside it.
struct TapDispatch {
    sticker_id: crate::sticker::sticker_core::StickerId,
    /// `"OneFinger"` / `"TwoFinger"` / `"ThreeFinger"`.
    token: &'static str,
    is_double: bool,
}

struct SingleDrag {
    sticker_id: crate::sticker::sticker_core::StickerId,
    dx: f32,
    dy: f32,
    in_window: bool,
}

fn emit_single_drag(s: SingleDrag) {
    if s.dx.abs() < 0.5 && s.dy.abs() < 0.5 {
        return;
    }
    if s.in_window {
        push_event(ViewEvent::StickerPanInWindow {
            id: s.sticker_id,
            dx: s.dx,
            dy: s.dy,
        });
    } else {
        push_event(ViewEvent::StickerMoved {
            id: s.sticker_id,
            dx: s.dx,
            dy: s.dy,
        });
    }
}

struct EdgeDragFrame {
    sticker_id: crate::sticker::sticker_core::StickerId,
    edge: Edge,
    dx: f32,
    dy: f32,
    /// `"OneFinger"` / `"TwoFinger"` / `"ThreeFinger"` — used to look up
    /// which edge action (crop / aspect / deform) is bound to the current
    /// finger count.
    token: &'static str,
}

fn emit_edge_drag(f: EdgeDragFrame) {
    if f.dx.abs() < 0.5 && f.dy.abs() < 0.5 {
        return;
    }
    // Map finger token → edge action via the regular binding map. Defaults
    // (1=crop, 2=aspect, 3=deform) live in `default_pointer_bindings`.
    if action_combo_matches_btn(ACTION_EDGE_CROP, f.token, false, false) {
        push_event(ViewEvent::EdgeCrop {
            id: f.sticker_id,
            edge: f.edge,
            dx: f.dx,
            dy: f.dy,
        });
    } else if action_combo_matches_btn(ACTION_EDGE_RESIZE_DEFORM, f.token, false, false) {
        push_event(ViewEvent::EdgeResize {
            id: f.sticker_id,
            edge: f.edge,
            dx: f.dx,
            dy: f.dy,
            preserve_aspect: false,
        });
    } else if action_combo_matches_btn(ACTION_EDGE_RESIZE_ASPECT, f.token, false, false) {
        push_event(ViewEvent::EdgeResize {
            id: f.sticker_id,
            edge: f.edge,
            dx: f.dx,
            dy: f.dy,
            preserve_aspect: true,
        });
    }
}

struct GestureFrame {
    sticker_id: crate::sticker::sticker_core::StickerId,
    /// `"TwoFinger"` or `"ThreeFinger"` — used to look up bindings.
    finger_token: &'static str,
    pan_dx: f32,
    pan_dy: f32,
    scale_ratio: f32,
    angle_delta: f32,
    center: (f32, f32),
}

fn emit_gesture_events(g: GestureFrame) {
    let has_pan = g.pan_dx.abs() > 0.5 || g.pan_dy.abs() > 0.5;
    // Clamp the per-frame scale ratio to a sane range to avoid the
    // "image suddenly explodes huge or tiny" issue caused by a single
    // jittery sample (e.g. when fingers transiently swap order or
    // momentarily come very close together).
    let safe_ratio = g.scale_ratio.clamp(0.5, 2.0);
    let scale_dev = (safe_ratio - 1.0).abs();
    let has_scale = scale_dev > SCALE_THRESHOLD;
    let has_rotate = g.angle_delta.abs() > ROTATE_THRESHOLD;

    // Pan dispatch: pan_in_window vs pan_window depending on which (if any)
    // is bound to this finger token. If neither pan action is bound but a
    // pinch action *is*, we fall back to panning under the same window-mode
    // as the pinch — pinch gestures naturally drift, so pan support is part
    // of the pinch interaction even without an explicit pan binding.
    let pan_in_window =
        action_combo_matches_btn(ACTION_PAN_IN_WINDOW, g.finger_token, false, false);
    let pan_window =
        action_combo_matches_btn(ACTION_PAN_WINDOW, g.finger_token, false, false);
    let pinch_in_window = action_combo_matches_btn(
        ACTION_PINCH_SCALE_ROTATE_IN_WINDOW, g.finger_token, false, false,
    );
    let pinch_window = action_combo_matches_btn(
        ACTION_PINCH_SCALE_ROTATE_WINDOW, g.finger_token, false, false,
    );

    if has_pan {
        let effective_in_window = pan_in_window || (!pan_window && pinch_in_window);
        let effective_window = pan_window || (!pan_in_window && pinch_window);
        if effective_in_window {
            push_event(ViewEvent::StickerPanInWindow {
                id: g.sticker_id,
                dx: g.pan_dx,
                dy: g.pan_dy,
            });
        } else if effective_window {
            push_event(ViewEvent::StickerMoved {
                id: g.sticker_id,
                dx: g.pan_dx,
                dy: g.pan_dy,
            });
        }
    }

    // Scale + rotate dispatch: pinch_scale_rotate_in_window vs
    // pinch_scale_rotate_window depending on this finger token's binding.

    if pinch_in_window {
        if has_scale {
            push_event(ViewEvent::StickerZoomInWindow {
                id: g.sticker_id,
                factor: safe_ratio,
                focus: Vec2 {
                    x: g.center.0,
                    y: g.center.1,
                },
            });
        }
        if has_rotate {
            let delta_deg = g.angle_delta.to_degrees().round() as i32;
            if delta_deg != 0 {
                push_event(ViewEvent::StickerRotatedInWindow {
                    id: g.sticker_id,
                    delta_deg,
                });
            }
        }
    } else if pinch_window {
        if has_scale {
            push_event(ViewEvent::StickerScaled {
                id: g.sticker_id,
                factor: safe_ratio,
                focus: Vec2 {
                    x: g.center.0,
                    y: g.center.1,
                },
            });
        }
        if has_rotate {
            let delta_deg = g.angle_delta.to_degrees().round() as i32;
            if delta_deg != 0 {
                push_event(ViewEvent::StickerRotated {
                    id: g.sticker_id,
                    delta_deg,
                });
            }
        }
    }
}

// ─── Inertia animation ──────────────────────────────────────────────

/// Called from WM_TIMER when TOUCH_INERTIA_TIMER_ID fires.
/// Applies friction, emits move events, and stops when velocity is low.
pub(super) unsafe fn tick_inertia(hwnd: HWND) {
    let hwnd_key = hwnd.0 as isize;
    // Extract the current inertia state (if any).
    let state = {
        let mut map = match window_meta().lock() {
            Ok(m) => m,
            Err(_) => return,
        };
        let meta = match map.get_mut(&hwnd_key) {
            Some(m) => m,
            None => return,
        };
        let inertia = match meta.touch_state.inertia.as_mut() {
            Some(i) => i,
            None => {
                let _ = KillTimer(Some(hwnd), TOUCH_INERTIA_TIMER_ID);
                return;
            }
        };

        // Apply friction.
        inertia.vx *= INERTIA_FRICTION;
        inertia.vy *= INERTIA_FRICTION;

        let speed = (inertia.vx.powi(2) + inertia.vy.powi(2)).sqrt();
        if speed < INERTIA_MIN_VELOCITY {
            // Done – stop the animation and emit DragEnded.
            let sid = inertia.sticker_id;
            meta.touch_state.inertia = None;
            let _ = KillTimer(Some(hwnd), TOUCH_INERTIA_TIMER_ID);
            Some((sid, 0.0, 0.0, false, true)) // signal done
        } else {
            Some((inertia.sticker_id, inertia.vx, inertia.vy, inertia.in_window, false))
        }
    };

    if let Some((sid, vx, vy, in_window, done)) = state {
        if done {
            push_event(ViewEvent::DragEnded { id: sid });
        } else {
            if in_window {
                push_event(ViewEvent::StickerPanInWindow {
                    id: sid,
                    dx: vx,
                    dy: vy,
                });
            } else {
                push_event(ViewEvent::StickerMoved {
                    id: sid,
                    dx: vx,
                    dy: vy,
                });
            }
        }
    }
}

// ─── Long-tap polling ───────────────────────────────────────────────

/// Called from WM_TIMER when TOUCH_LONGPRESS_TIMER_ID fires.
///
/// Once the active gesture has been held still for at least
/// `cfg_rclick_longpress_ms()`, this dispatches one of the long-press
/// actions (`preview_overlay` / `detail_inspect` / `group_enlarge`) bound
/// to the current finger token (e.g. `OneFingerLong`).
pub(super) unsafe fn tick_long_tap(hwnd: HWND) {
    let hwnd_key = hwnd.0 as isize;
    let mut fire: Option<(crate::sticker::sticker_core::StickerId, &'static str, Vec2)> = None;

    if let Ok(mut map) = window_meta().lock() {
        if let Some(meta) = map.get_mut(&hwnd_key) {
            // No active gesture, or already fired, or moved → stop polling.
            let still_active = meta.touch_state.gesture_start.is_some()
                && !meta.touch_state.gesture_moved
                && !meta.touch_state.long_fired;
            if !still_active {
                let _ = KillTimer(Some(hwnd), TOUCH_LONGPRESS_TIMER_ID);
                return;
            }
            let start = meta.touch_state.gesture_start.unwrap();
            let elapsed = start.elapsed().as_millis() as u64;
            if elapsed < super::cfg_rclick_longpress_ms() {
                return; // wait
            }
            // Fire long-tap.
            meta.touch_state.long_fired = true;
            let _ = KillTimer(Some(hwnd), TOUCH_LONGPRESS_TIMER_ID);
            let token = match meta.touch_state.gesture_max_count {
                1 => "OneFinger",
                2 => "TwoFinger",
                3 => "ThreeFinger",
                _ => return,
            };
            // Compute the centroid of the currently-pressed contacts so the
            // dispatched action can use the touch position as the focus
            // point (e.g. detail_inspect / preview_overlay zoom around the
            // user's finger, not around the screen origin).
            let (focus_x, focus_y) = if !meta.touch_state.contacts.is_empty() {
                let n = meta.touch_state.contacts.len() as f32;
                let (sx, sy) = meta.touch_state.contacts.values().fold(
                    (0.0f32, 0.0f32),
                    |(ax, ay), p| (ax + p.x as f32, ay + p.y as f32),
                );
                (sx / n, sy / n)
            } else if !meta.touch_state.down_positions.is_empty() {
                let n = meta.touch_state.down_positions.len() as f32;
                let (sx, sy) = meta.touch_state.down_positions.values().fold(
                    (0.0f32, 0.0f32),
                    |(ax, ay), p| (ax + p.x as f32, ay + p.y as f32),
                );
                (sx / n, sy / n)
            } else {
                (0.0, 0.0)
            };
            fire = Some((meta.sticker_id, token, Vec2 { x: focus_x, y: focus_y }));
        }
    }

    if let Some((sid, token, focus)) = fire {
        // Dispatch the matching long-press action, if any. Mirror the mouse
        // long-press dispatcher in WM_TIMER.
        if action_combo_matches_btn_long(ACTION_GROUP_ENLARGE, token, false, false) {
            push_event(ViewEvent::GroupEnlargeToggle { id: sid });
        } else if action_combo_matches_btn_long(ACTION_DETAIL_INSPECT, token, false, false) {
            push_event(ViewEvent::DetailInspectToggle { id: sid, focus });
        } else if action_combo_matches_btn_long(ACTION_PREVIEW_OVERLAY, token, false, false) {
            // Mark preview-active flag for state symmetry with mouse path.
            if let Ok(mut map) = window_meta().lock() {
                if let Some(meta) = map.get_mut(&(sid_to_hwnd_key(hwnd))) {
                    meta.preview_overlay_active = true;
                }
            }
            push_event(ViewEvent::PreviewOverlayShow { id: sid, focus });
        }
    }
}

#[inline]
fn sid_to_hwnd_key(hwnd: HWND) -> isize {
    hwnd.0 as isize
}
