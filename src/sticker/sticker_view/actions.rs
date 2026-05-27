// TODO(Phase 1): Extend `combo_matches_btn` to recognize finger tokens
//   (`OneFinger` / `TwoFinger` / `ThreeFinger`) and the `Long` op suffix
//   produced by the new pointer settings UI. Once landed, the legacy
//   `ACTION_TOUCH_*` constants below can be removed and touch gestures
//   should reuse generic action constants (e.g. ACTION_PAN_IN_WINDOW,
//   ACTION_ROTATE_SCALE) bound to finger tokens via the user's mapping:
//     OneFinger drag       => pan_in_window
//     TwoFinger drag       => pan-window
//     TwoFinger pinch/rot  => scale/rotate_in_window
//     ThreeFinger pinch/rot=> scale/rotate-window
// TODO(Phase 4): Add a generalized long-press detector for all mouse
//   buttons so the `Long` op suffix works beyond the existing RButton path.

use std::collections::HashMap;

use crate::components::context_menu::ContextAction;
use crate::sticker::sticker_core::StickerFilter;

pub(crate) const ACTION_BOX_SELECT: &str = "box_select";
pub(crate) const ACTION_EDGE_RESIZE_ASPECT: &str = "edge_resize_aspect";
pub(crate) const ACTION_EDGE_RESIZE_DEFORM: &str = "edge_resize_deform";
pub(crate) const ACTION_EDGE_CROP: &str = "edge_crop";
pub(crate) const ACTION_ROTATE_SCALE: &str = "rotate_scale";
pub(crate) const ACTION_ZOOM_IN_WINDOW: &str = "zoom_in_window";
pub(crate) const ACTION_PAN_IN_WINDOW: &str = "pan_in_window";
pub(crate) const ACTION_SCROLL_ZOOM: &str = "scroll_zoom";
pub(crate) const ACTION_SCROLL_OPACITY: &str = "scroll_opacity";
pub(crate) const ACTION_SCROLL_ZOOM_IN_WINDOW: &str = "scroll_zoom_in_window";
pub(crate) const ACTION_PREVIEW_OVERLAY: &str = "preview_overlay";
pub(crate) const ACTION_DETAIL_INSPECT: &str = "detail_inspect";
pub(crate) const ACTION_GROUP_ENLARGE: &str = "group_enlarge";
pub(crate) const ACTION_CLOSE_STICKER: &str = "close_sticker";
pub(crate) const ACTION_THUMBNAIL_TOGGLE: &str = "thumbnail_toggle";
pub(crate) const ACTION_MIRROR_CLICK: &str = "mirror_click";
pub(crate) const ACTION_MIRROR_VERTICAL_CLICK: &str = "mirror_vertical_click";
pub(crate) const ACTION_ROTATE_90_CLICK: &str = "rotate_90_click";
pub(crate) const ACTION_ROTATE_CCW_90_CLICK: &str = "rotate_ccw_90_click";
pub(crate) const ACTION_RESET_ROTATE_FLIP_CLICK: &str = "reset_rotate_flip_click";
pub(crate) const ACTION_RESET_TRANSFORM_CLICK: &str = "reset_transform_click";
pub(crate) const ACTION_RESET_INNER_TRANSFORM_CLICK: &str = "reset_inner_transform_click";
pub(crate) const ACTION_DRAG_ZOOM: &str = "drag_zoom";
pub(crate) const ACTION_DRAG_ZOOM_IN_WINDOW: &str = "drag_zoom_in_window";
pub(crate) const ACTION_DRAG_ROTATE_IN_WINDOW: &str = "drag_rotate_in_window";
pub(crate) const ACTION_TOUCH_ONE_FINGER: &str = "touch_one_finger";
pub(crate) const ACTION_TOUCH_ONE_FINGER_IN_WINDOW: &str = "touch_one_finger_in_window";
pub(crate) const ACTION_TOUCH_TWO_FINGER: &str = "touch_two_finger";
pub(crate) const ACTION_TOUCH_TWO_FINGER_IN_WINDOW: &str = "touch_two_finger_in_window";
pub(crate) const ACTION_CONTEXT_MENU: &str = "context_menu";

// Touch-specific actions (Phase 2 UI).
//   pan_window                   – drag the whole window (TwoFinger drag)
//   pinch_scale_rotate_in_window – TwoFinger pinch / twist inside the window
//   pinch_scale_rotate_window    – ThreeFinger pinch / twist of the window itself
pub(crate) const ACTION_PAN_WINDOW: &str = "pan_window";
pub(crate) const ACTION_PINCH_SCALE_ROTATE_IN_WINDOW: &str = "pinch_scale_rotate_in_window";
pub(crate) const ACTION_PINCH_SCALE_ROTATE_WINDOW: &str = "pinch_scale_rotate_window";
pub(crate) const ACTION_SELECT_STICKER: &str = "select_sticker";

const MENU_TOGGLE_SHADOW: usize = 7101;
const MENU_HIDE: usize = 7102;
const MENU_SOLO: usize = 7103;
const MENU_DELETE: usize = 7104;
const MENU_MIRROR: usize = 7105;
const MENU_ROTATE_90: usize = 7106;
const MENU_ROTATE_180: usize = 7107;
const MENU_RESET_TRANSFORM: usize = 7108;
const MENU_SHOW_ALL_HIDDEN: usize = 7109;
const MENU_FILTER_GRAYSCALE: usize = 7110;
const MENU_FILTER_INVERT: usize = 7111;
const MENU_FILTER_BRIGHTNESS: usize = 7112;
const MENU_FILTER_SATURATION: usize = 7113;
const MENU_FILTER_HUE: usize = 7114;
const MENU_COPY_AS_FILE: usize = 7115;
const MENU_IGNORE_TRANSPARENT: usize = 7116;
const MENU_GROUP: usize = 7117;
const MENU_UNGROUP: usize = 7118;
const MENU_BRING_TO_FRONT: usize = 7119;
const MENU_SEND_TO_BACK: usize = 7120;
const MENU_LOCK: usize = 7121;
const MENU_UNLOCK: usize = 7122;
const MENU_THEME_NEXT: usize = 7123;
const MENU_THEME_PREV: usize = 7124;
const MENU_MIRROR_VERTICAL: usize = 7125;
const MENU_RESET_ROTATE_FLIP: usize = 7126;
const MENU_ROTATE_CCW_90: usize = 7127;
const MENU_RESET_INNER_TRANSFORM: usize = 7128;
const MENU_THEME_BASE: usize = 7200;
const MENU_THEME_MAX: usize = 7299;

pub(super) fn default_pointer_bindings() -> HashMap<String, String> {
    let mut map = HashMap::new();
    // Edge resize bindings: each mouse modifier variant gets a dedicated
    // finger token so touching an edge with 1/2/3 fingers maps to
    // crop / proportional / stretch resize respectively.
    map.insert(ACTION_EDGE_CROP.into(), "LButton+Shift | OneFinger".into());
    map.insert(ACTION_EDGE_RESIZE_ASPECT.into(), "LButton+Alt | TwoFinger".into());
    map.insert(ACTION_EDGE_RESIZE_DEFORM.into(), "LButton+Ctrl | ThreeFinger".into());
    map.insert(ACTION_BOX_SELECT.into(), "LButton+Ctrl".into());
    map.insert(ACTION_ROTATE_SCALE.into(), "MButton".into());
    map.insert(ACTION_ZOOM_IN_WINDOW.into(), "MButton+Shift".into());
    // pan_in_window is set below together with the touch defaults (joined
    // with the OneFinger token).
    map.insert(ACTION_SCROLL_ZOOM.into(), "None".into());
    map.insert(ACTION_SCROLL_OPACITY.into(), "Ctrl".into());
    map.insert(ACTION_SCROLL_ZOOM_IN_WINDOW.into(), "Shift".into());
    map.insert(ACTION_PREVIEW_OVERLAY.into(), "RButton".into());
    map.insert(ACTION_DETAIL_INSPECT.into(), "RButton+Shift".into());
    map.insert(ACTION_GROUP_ENLARGE.into(), "RButton+Ctrl".into());
    map.insert(ACTION_CLOSE_STICKER.into(), "XButton1".into());
    map.insert(ACTION_THUMBNAIL_TOGGLE.into(), "LButtonDbl".into());
    map.insert(ACTION_CONTEXT_MENU.into(), "RButton".into());
    map.insert(ACTION_MIRROR_CLICK.into(), "MButtonDbl | TwoFingerDbl".into());
    map.insert(ACTION_MIRROR_VERTICAL_CLICK.into(), "None".into());
    map.insert(ACTION_ROTATE_90_CLICK.into(), "None".into());
    map.insert(ACTION_ROTATE_CCW_90_CLICK.into(), "None".into());
    map.insert(ACTION_RESET_ROTATE_FLIP_CLICK.into(), "None".into());
    map.insert(ACTION_RESET_TRANSFORM_CLICK.into(), "None".into());
    map.insert(ACTION_RESET_INNER_TRANSFORM_CLICK.into(), "ThreeFingerDbl".into());
    map.insert(ACTION_DRAG_ZOOM.into(), "LButton+Ctrl+Space".into());
    map.insert(ACTION_DRAG_ZOOM_IN_WINDOW.into(), "LButton+Shift+Space".into());
    map.insert(ACTION_DRAG_ROTATE_IN_WINDOW.into(), "LButton+Ctrl+Shift".into());
    map.insert(ACTION_TOUCH_ONE_FINGER.into(), "None".into());
    map.insert(ACTION_TOUCH_ONE_FINGER_IN_WINDOW.into(), "Space".into());
    map.insert(ACTION_TOUCH_TWO_FINGER.into(), "None".into());
    map.insert(ACTION_TOUCH_TWO_FINGER_IN_WINDOW.into(), "Space".into());
    // Touch defaults: bind finger gestures to the appropriate actions.
    //   OneFinger drag        → pan inside window
    //   TwoFinger drag        → pan whole window
    //   TwoFinger pinch/twist → scale/rotate inside window
    //   ThreeFinger pinch/twist → scale/rotate whole window
    // Multiple variants are joined with " | " so the existing pan_in_window
    // mouse binding is preserved alongside the new touch token.
    map.insert(ACTION_PAN_IN_WINDOW.into(), "LButton+Shift | OneFinger".into());
    map.insert(ACTION_PAN_WINDOW.into(), "LButton | ThreeFinger".into());
    map.insert(ACTION_PINCH_SCALE_ROTATE_IN_WINDOW.into(), "TwoFinger".into());
    map.insert(ACTION_PINCH_SCALE_ROTATE_WINDOW.into(), "ThreeFinger".into());
    map.insert(ACTION_SELECT_STICKER.into(), "LButton | OneFinger".into());
    map
}

fn combo_matches(combo: &str, ctrl: bool, shift: bool, space: bool) -> bool {
    let trimmed = combo.trim();
    if trimmed.eq_ignore_ascii_case("none") || trimmed.is_empty() {
        return !ctrl && !shift && !space;
    }
    let low = trimmed.to_ascii_lowercase();
    let wants_ctrl = low.contains("ctrl");
    let wants_shift = low.contains("shift");
    let wants_space = low.contains("space");
    ctrl == wants_ctrl && shift == wants_shift && space == wants_space
}

fn combo_matches_btn(
    combo: &str,
    button: &str,
    ctrl: bool,
    shift: bool,
    space: bool,
    is_double: bool,
) -> bool {
    let trimmed = combo.trim();
    // A binding of "None" or empty means "do not bind" — it must NOT match any
    // mouse button click. (Modifier-only bindings such as "Ctrl" still need to
    // match in `combo_matches` for wheel actions, but for button-click
    // dispatch a "None" combo is unambiguous: ignore it.)
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return false;
    }
    let low = trimmed.to_ascii_lowercase();
    // A combo bound to long-press never matches a regular click/double-click path.
    if low.contains("long") {
        return false;
    }
    let wants_double = low.contains("dbl") || low.contains("double");
    if wants_double != is_double {
        return false;
    }
    let btn_low = button.to_ascii_lowercase();
    let has_btn = low.contains("lbutton")
        || low.contains("rbutton")
        || low.contains("mbutton")
        || low.contains("xbutton")
        || low.contains("onefinger")
        || low.contains("twofinger")
        || low.contains("threefinger");
    // No mouse-button token at all → modifier-only combo; this is meaningful
    // for wheel actions but not for button clicks. Refuse to match.
    if !has_btn {
        return false;
    }
    if !low.contains(&btn_low as &str) {
        return false;
    }
    combo_matches(combo, ctrl, shift, space)
}

/// Matches a combo only when it is explicitly tagged as a long-press
/// (suffix `Long`, e.g. `RButtonLong+Shift`). Used by the long-press
/// dispatcher to distinguish long-press bindings from click/double-click.
fn combo_matches_btn_long(
    combo: &str,
    button: &str,
    ctrl: bool,
    shift: bool,
    space: bool,
) -> bool {
    let trimmed = combo.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return false;
    }
    let low = trimmed.to_ascii_lowercase();
    if !low.contains("long") {
        return false;
    }
    let btn_low = button.to_ascii_lowercase();
    let has_btn = low.contains("lbutton")
        || low.contains("rbutton")
        || low.contains("mbutton")
        || low.contains("xbutton")
        || low.contains("onefinger")
        || low.contains("twofinger")
        || low.contains("threefinger");
    if !has_btn {
        return false;
    }
    if !low.contains(&btn_low as &str) {
        return false;
    }
    combo_matches(combo, ctrl, shift, space)
}

fn combo_variants(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(|c| c == '|' || c == ';' || c == '\n')
        .map(str::trim)
        .filter(|part| !part.is_empty())
}

pub(super) fn action_combo_matches(
    map: &HashMap<String, String>,
    action: &str,
    ctrl: bool,
    shift: bool,
    space: bool,
) -> bool {
    map.get(action)
    .map(|value| combo_variants(value).any(|combo| combo_matches(combo, ctrl, shift, space)))
        .unwrap_or(false)
}

pub(super) fn action_combo_matches_btn(
    map: &HashMap<String, String>,
    action: &str,
    button: &str,
    ctrl: bool,
    shift: bool,
    space: bool,
) -> bool {
    map.get(action)
        .map(|value| {
            combo_variants(value)
                .any(|combo| combo_matches_btn(combo, button, ctrl, shift, space, false))
        })
        .unwrap_or(false)
}

pub(super) fn action_combo_matches_btn_click(
    map: &HashMap<String, String>,
    action: &str,
    button: &str,
    ctrl: bool,
    shift: bool,
    space: bool,
    is_double: bool,
) -> bool {
    map.get(action)
        .map(|value| {
            combo_variants(value)
                .any(|combo| combo_matches_btn(combo, button, ctrl, shift, space, is_double))
        })
        .unwrap_or(false)
}

pub(super) fn action_combo_matches_btn_long(
    map: &HashMap<String, String>,
    action: &str,
    button: &str,
    ctrl: bool,
    shift: bool,
    space: bool,
) -> bool {
    map.get(action)
        .map(|value| {
            combo_variants(value)
                .any(|combo| combo_matches_btn_long(combo, button, ctrl, shift, space))
        })
        .unwrap_or(false)
}

pub(super) fn menu_command_to_action(
    cmd_id: usize,
    is_board_frame: bool,
    in_group: bool,
    group_theme_palette: &[u32],
) -> Option<ContextAction> {
    let action = match cmd_id {
        MENU_TOGGLE_SHADOW => Some(ContextAction::ToggleShadow),
        MENU_HIDE => Some(ContextAction::Hide),
        MENU_SOLO => Some(ContextAction::Solo),
        MENU_DELETE => Some(ContextAction::Delete),
        MENU_MIRROR => Some(ContextAction::Mirror),
        MENU_MIRROR_VERTICAL => Some(ContextAction::MirrorVertical),
        MENU_ROTATE_90 => Some(ContextAction::Rotate90),
        MENU_ROTATE_CCW_90 => Some(ContextAction::RotateCCW90),
        MENU_ROTATE_180 => Some(ContextAction::Rotate180),
        MENU_RESET_ROTATE_FLIP => Some(ContextAction::ResetRotateFlip),
        MENU_RESET_TRANSFORM => Some(ContextAction::ResetTransform),
        MENU_RESET_INNER_TRANSFORM => Some(ContextAction::ResetInnerTransform),
        MENU_SHOW_ALL_HIDDEN => Some(ContextAction::ShowAllHidden),
        MENU_FILTER_GRAYSCALE => Some(ContextAction::Filter(StickerFilter::Grayscale(100))),
        MENU_FILTER_INVERT => Some(ContextAction::Filter(StickerFilter::Invert(100))),
        MENU_FILTER_BRIGHTNESS => Some(ContextAction::Filter(StickerFilter::Brightness(30))),
        MENU_FILTER_SATURATION => Some(ContextAction::Filter(StickerFilter::Saturation(50))),
        MENU_FILTER_HUE => Some(ContextAction::Filter(StickerFilter::Hue(30))),
        MENU_COPY_AS_FILE => Some(ContextAction::CopyAsFile),
        MENU_IGNORE_TRANSPARENT => Some(ContextAction::IgnoreTransparentClick(true)),
        MENU_GROUP => Some(ContextAction::GroupSelected),
        MENU_UNGROUP => {
            if is_board_frame {
                Some(ContextAction::UngroupSelected)
            } else if in_group {
                Some(ContextAction::RemoveFromGroup)
            } else {
                Some(ContextAction::UngroupSelected)
            }
        }
        MENU_BRING_TO_FRONT => Some(ContextAction::BringToFront),
        MENU_SEND_TO_BACK => Some(ContextAction::SendToBack),
        MENU_LOCK => Some(ContextAction::Lock),
        MENU_UNLOCK => Some(ContextAction::Unlock),
        MENU_THEME_NEXT => Some(ContextAction::CycleGroupTheme(1)),
        MENU_THEME_PREV => Some(ContextAction::CycleGroupTheme(-1)),
        _ => None,
    };

    if action.is_none() && (MENU_THEME_BASE..=MENU_THEME_MAX).contains(&cmd_id) {
        let idx = cmd_id.saturating_sub(MENU_THEME_BASE);
        return group_theme_palette
            .get(idx)
            .copied()
            .map(ContextAction::SetGroupTheme);
    }

    action
}
