// File: src/sticker_core.rs

use strum::{AsRefStr, EnumIter};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use image::{GenericImageView, ImageReader};
use serde::{Deserialize, Serialize};
use crate::t;
use crate::utils::fs_watcher::FsEvent;

// ─── Math types ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.x + other.w
            && self.x + self.w > other.x
            && self.y < other.y + other.h
            && self.y + self.h > other.y
    }

    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }

    pub fn center(&self) -> Vec2 {
        Vec2 {
            x: self.x + self.w * 0.5,
            y: self.y + self.h * 0.5,
        }
    }
}

// ─── IDs ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct StickerId(pub u64);

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct GroupId(pub u64);

// ─── Enums ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum StickerKind {
    Image,
    AnimatedImage,
    Video,
    Text,
    Html,
    Buffer,
    Group,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum StickerSource {
    File(PathBuf),
    Folder(PathBuf),
    Text(String),
    Html(String),
    Buffer(Vec<u8>),
    WebUrl(String),
    Group(GroupId),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum StickerFilter {
    /// Percent intensity from neutral (0 = no effect). Range: 0 ..= 100.
    Grayscale(i32),
    /// Percent intensity from neutral (0 = no effect). Range: 0 ..= 100.
    Invert(i32),
    /// Percent delta from neutral (0 = no effect). Range: -100 ..= 200.
    Brightness(i32),
    /// Percent delta from neutral (0 = no effect). Range: -100 ..= 200.
    Saturation(i32),
    /// Degree shift, 0 = no effect. Range: -180 ..= 180.
    Hue(i32),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

// ─── Transform ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Transform2D {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub rotation_deg: i32,
}

// ─── Sticker ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Sticker {
    pub id: StickerId,
    pub name: String,
    pub kind: StickerKind,
    pub source: StickerSource,
    pub transform: Transform2D,
    pub width: f32,
    pub height: f32,
    pub natural_width: f32,
    pub natural_height: f32,
    pub opacity: f32,
    pub mirrored: bool,
    #[serde(default)]
    pub mirrored_vertical: bool,
    pub visible: bool,
    pub ignore_transparent_click: bool,
    pub thumbnail: Option<Rect>,
    pub crop: Option<Rect>,
    /// Rotation applied only to the viewport content. It must not change window geometry.
    #[serde(default)]
    pub view_rotation_deg: i32,
    pub group_id: Option<GroupId>,
    pub filters: Vec<StickerFilter>,
    pub theme_color: Option<u32>,
    pub z_order: i32,
    #[serde(default = "default_true")]
    pub always_on_top: bool,
    pub locked: bool,
    /// Per-sticker text font scale (1.0 = normal). Only affects text/label rendering.
    #[serde(default = "default_one")]
    pub font_scale: f32,
    /// Wanderer metadata associated with this sticker for reverse lookup.
    /// Populated when sticker is added from Wanderer with metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wanderer_meta: Option<crate::utils::wanderer_api::WandererFileMeta>,
    /// Saved sticker state before entering detail inspect mode.
    /// When `Some`, the sticker is in detail inspect mode.
    #[serde(skip)]
    pub detail_inspect_saved: Option<DetailInspectSnapshot>,
    /// Saved sticker state before entering thumbnail mode (double-click crop).
    /// When `Some`, the sticker is in thumbnail mode.
    #[serde(skip)]
    pub thumbnail_saved: Option<ThumbnailSnapshot>,
    /// Saved sticker state before entering group-enlarge mode.
    /// When `Some`, the sticker is temporarily enlarged within its group.
    #[serde(skip)]
    pub group_enlarge_saved: Option<GroupEnlargeSnapshot>,
}

/// Snapshot of sticker state before entering detail inspect mode.
#[derive(Debug, Clone, PartialEq)]
pub struct DetailInspectSnapshot {
    pub transform: Transform2D,
    pub crop: Option<Rect>,
    pub view_rotation_deg: i32,
    pub width: f32,
    pub height: f32,
    /// When detail-inspecting a sticker that belongs to a group, record
    /// its relative offset within the group so restoration places it back.
    pub group_rel: Option<GroupRelativeOffset>,
    /// Scale multiplier the inspect entry applied (current_scale / saved_scale).
    /// Used on exit so any in-window zoom the user performed during inspect
    /// is preserved instead of being thrown away by a naive restore.
    pub applied_scale_factor: f32,
    /// Crop width / height multiplier the inspect entry applied.
    /// (applied_crop.w == saved_crop.w / applied_crop_factor).
    pub applied_crop_factor: f32,
}

/// Relative position within a group at the time of snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupRelativeOffset {
    pub rel_x: f32,
    pub rel_y: f32,
    pub group_w: f32,
    pub group_h: f32,
}

/// Snapshot of sticker state before entering thumbnail mode.
#[derive(Debug, Clone, PartialEq)]
pub struct ThumbnailSnapshot {
    pub transform: Transform2D,
    pub crop: Option<Rect>,
    pub view_rotation_deg: i32,
    pub width: f32,
    pub height: f32,
}

/// Snapshot of sticker state before entering group-enlarge mode.
/// Records the sticker's relative offset within its group so it can be
/// restored to the exact same position after un-enlarging.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupEnlargeSnapshot {
    pub transform: Transform2D,
    pub width: f32,
    pub height: f32,
    pub crop: Option<Rect>,
    pub view_rotation_deg: i32,
    /// Relative offset from group bounds origin at save time.
    pub rel_x: f32,
    pub rel_y: f32,
    /// Group bounds width/height at save time (for proportional restore).
    pub group_w: f32,
    pub group_h: f32,
    /// Scale multiplier applied at entry; used to undo only the entry's
    /// transform on exit while preserving any in-window zoom the user
    /// performed during enlarge.
    pub applied_scale_factor: f32,
}

impl Sticker {
    pub fn rect(&self) -> Rect {
        let (w, h) = self.display_size();
        Rect {
            x: self.transform.x,
            y: self.transform.y,
            w,
            h,
        }
    }

    pub fn display_size(&self) -> (f32, f32) {
        /// Maximum pixels along one axis to prevent multi-GB buffer allocations.
        const MAX_DIM: f32 = 16384.0;

        let (cw, ch) = if let Some(crop) = &self.crop {
            (crop.w, crop.h)
        } else {
            (self.width, self.height)
        };
        let scaled_w = cw * self.transform.scale;
        let scaled_h = ch * self.transform.scale;

        // Rotation is purely a render-layer effect: it must NOT change the
        // sticker's window/canvas footprint. Rotated content is drawn inside
        // the unrotated axis-aligned canvas (the renderer cover-fills the
        // viewport so corners stay covered). This keeps focal-point scaling,
        // hit-testing and hover behavior consistent at any angle and avoids
        // the "window grows then shrinks" artefact while rotating.
        let (mut w, mut h) = (scaled_w.max(1.0), scaled_h.max(1.0));
        if w > MAX_DIM || h > MAX_DIM {
            let shrink = MAX_DIM / w.max(h);
            w *= shrink;
            h *= shrink;
        }
        (w, h)
    }

    pub fn rotate(&mut self, deg: i32) {
        // Rotation is a render-layer effect only; route through view_rotation_deg
        // so the sticker's window/canvas rect is unaffected (the renderer rotates
        // pixels inside the existing canvas).
        self.view_rotation_deg = ((self.view_rotation_deg + deg) % 360 + 360) % 360;
    }

    pub fn screen_point_to_image(&self, screen_x: f32, screen_y: f32) -> (f32, f32) {
        // The canvas itself is axis-aligned; rotation is applied to the image
        // pixels inside it. To find which image pixel sits under a screen
        // point we therefore inverse-rotate around the canvas centre.
        let (dw, dh) = self.display_size();
        let cx = self.transform.x + dw * 0.5;
        let cy = self.transform.y + dh * 0.5;
        let total_rot = (self.transform.rotation_deg + self.view_rotation_deg).rem_euclid(360);
        let theta = -(total_rot as f32).to_radians();
        let cos_t = theta.cos();
        let sin_t = theta.sin();
        let dx = screen_x - cx;
        let dy = screen_y - cy;
        let local_dx = dx * cos_t - dy * sin_t;
        let local_dy = dx * sin_t + dy * cos_t;
        let local_x = (local_dx + dw * 0.5) / self.transform.scale;
        let local_y = (local_dy + dh * 0.5) / self.transform.scale;
        if let Some(crop) = &self.crop {
            (local_x + crop.x, local_y + crop.y)
        } else {
            (local_x, local_y)
        }
    }
}

// ─── Group ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum GroupSizeMode {
    /// Group auto-resizes to fit all children after each move.
    Adaptive,
    /// Group size only changes via Shift+edge drag.
    Fixed,
}

impl Default for GroupSizeMode {
    fn default() -> Self {
        GroupSizeMode::Adaptive
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CanvasBoard {
    pub id: GroupId,
    pub name: String,
    pub items: Vec<StickerId>,
    #[serde(default)]
    pub frame_sticker_id: Option<StickerId>,
    #[serde(default = "default_board_theme_color")]
    pub theme_color: u32,
    pub background_opacity: f32,
    pub view_offset: Vec2,
    pub view_scale: f32,
    pub arrangement: GroupArrangement,
    /// Whether the header is pinned (always visible) or auto-hide (only when mouse hovers).
    #[serde(default = "default_true")]
    pub header_pinned: bool,
    /// Group sizing mode: Adaptive (auto-fit children) or Fixed (manual only).
    #[serde(default)]
    pub size_mode: GroupSizeMode,
    /// Whether the group is minimized (children hidden, small header only).
    #[serde(default)]
    pub minimized: bool,
    /// Whether the group is maximized (frame fills the screen).
    #[serde(default)]
    pub maximized: bool,
    /// Saved frame rect before maximize, used to restore on un-maximize.
    #[serde(default)]
    pub pre_maximize_rect: Option<[f32; 4]>,
    /// Temporary flag: when true, the group was Adaptive but the user is Shift+edge-dragging.
    /// On the next arrange/move/etc the group should restore to Adaptive mode.
    #[serde(skip)]
    pub edge_resize_pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GroupArrangement {
    pub preset: LayoutMode,
    pub overlap_ratio: f32,
    pub alignment: GroupAlignment,
    pub normalize_size: bool,
}

impl Default for GroupArrangement {
    fn default() -> Self {
        Self {
            preset: LayoutMode::Comprehensive,
            overlap_ratio: 0.0,
            alignment: GroupAlignment::None,
            normalize_size: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum GroupAlignment {
    None,
    Left,
    Right,
    Top,
    Bottom,
    CenterH,
    CenterV,
}

// ─── Hotkeys ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum HotkeyScope {
    Internal,
    Global,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HotkeyBinding {
    pub action: String,
    pub key: String,
    pub scope: HotkeyScope,
    pub ignore_in_apps: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct HotkeyRegistry {
    pub bindings: Vec<HotkeyBinding>,
}

impl HotkeyRegistry {
    pub fn bind(&mut self, action: impl Into<String>, key: impl Into<String>, scope: HotkeyScope) {
        let action = action.into();
        let key = key.into().trim().to_string();
        if key.is_empty() {
            return;
        }
        if self
            .bindings
            .iter()
            .any(|b| b.action == action && b.scope == scope && b.key.eq_ignore_ascii_case(&key))
        {
            return;
        }
        self.bindings.push(HotkeyBinding {
            action,
            key,
            scope,
            ignore_in_apps: Vec::new(),
        });
    }

    pub fn set_ignore_apps(&mut self, action: &str, apps: Vec<String>) {
        if let Some(b) = self.bindings.iter_mut().find(|b| b.action == action) {
            b.ignore_in_apps = apps;
        }
    }
}

// ─── Layout persistence ──────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Layout {
    pub stickers: Vec<Sticker>,
    pub groups: Vec<CanvasBoard>,
    pub next_sticker_id: u64,
    pub next_board_id: u64,
    /// Whether the layout was visible when saved. Defaults to true for backward compat.
    #[serde(default = "Layout::default_layout_visible")]
    pub layout_visible: bool,
}

impl Layout {
    fn default_layout_visible() -> bool { true }
}

// ─── Import types ────────────────────────────────────────────────────

/// Threshold for treating a multi-path paste as a batch import (configurable).
pub const DEFAULT_MULTI_PASTE_THRESHOLD: usize = 4;
/// Maximum number of stickers that become visible in a single batch paste.
pub const DEFAULT_MULTI_PASTE_VISIBLE_LIMIT: usize = 30;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ClipboardPayload {
    Paths(Vec<PathBuf>),
    Folder(PathBuf),
    Text(String),
    Html(String),
    Buffer(Vec<u8>),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum FolderImportTarget {
    CurrentLayout,
    NewLayout,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum FolderImportMode {
    SeparateStickers,
    OneBoard,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FolderImportDecision {
    pub target: FolderImportTarget,
    pub mode: FolderImportMode,
    pub visible_limit: usize,
    pub layout_preset: LayoutMode,
    pub overlap_ratio: f32,
}


#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, EnumIter, AsRefStr)]
// EnumIter: 让我们能够调用 LayoutMode::iter() 来遍历所有变体
// AsRefStr: 自动为每个变体生成一个 &str，可以替代你的 as_config_str
pub enum LayoutMode {
    #[strum(serialize = "comprehensive")] // 使用 serialize 来指定字符串表示
    Comprehensive,
    #[strum(serialize = "treemap")]
    Treemap,
    #[strum(serialize = "row_adaptive")]
    RowAdaptive,
    #[strum(serialize = "column_adaptive")]
    ColumnAdaptive,
    #[strum(serialize = "waterfall")]
    Waterfall,
    #[strum(serialize = "grid")]
    Grid,
}

impl LayoutMode {
    // 你的 from_config_str 仍然有用，因为有别名
    pub fn from_config_str(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "row_adaptive" | "rows" | "justified" => Self::RowAdaptive,
            "waterfall" | "masonry" => Self::Waterfall,
            "grid" => Self::Grid,
            "comprehensive" | "balanced" => Self::Comprehensive,
            "column_adaptive" | "columns" => Self::ColumnAdaptive,
            _ => Self::Treemap,
        }
    }
    

    pub fn as_idx(self) -> usize {
        match self {
            Self::Comprehensive => 0,
            Self::Treemap => 1,
            Self::RowAdaptive => 2,
            Self::ColumnAdaptive => 3,
            Self::Waterfall => 4,
            Self::Grid => 5,
        }
    }

    pub fn from_idx(idx: usize) -> Self {
        match idx {
            0 => Self::Comprehensive,
            1 => Self::Treemap,
            2 => Self::RowAdaptive,
            3 => Self::ColumnAdaptive,
            4 => Self::Waterfall,
            5 => Self::Grid,
            _ => Self::Comprehensive,
        }
    }
    pub fn to_label(self)-> String {
        t!(self.as_ref())
    }
}

impl Default for LayoutMode {
    fn default() -> Self {
        Self::Comprehensive
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImportOutcome {
    pub sticker_ids: Vec<StickerId>,
    pub group_id: Option<GroupId>,
}

// ─── Commands ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum StickerCommand {
    Hide,
    Solo,
    ShowAllHidden,
    DeleteToTrash(PathBuf),
    Group(String),
    Ungroup(GroupId),
    Rotate(i32),
    Mirror,
    SetOpacity(f32),
    MoveBy(Vec2),
    ScaleBy(f32),
    ApplyFilter(StickerFilter),
    MoveFilesToFolder(PathBuf),
    Lock,
    Unlock,
}

// ─── Manager ─────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
pub struct StickerManager {
    pub stickers: HashMap<StickerId, Sticker>,
    pub groups: HashMap<GroupId, CanvasBoard>,
    pub selection: HashSet<StickerId>,
    pub hidden: HashSet<StickerId>,
    /// Stickers hidden specifically by group minimize. These are NOT restored
    /// by `show_all_hidden`; only `toggle_board_minimize` manages them.
    #[serde(default)]
    pub minimize_hidden: HashSet<StickerId>,
    pub hotkeys: HotkeyRegistry,
    pub registered_roots: HashSet<PathBuf>,
    pub active_layout_root: Option<PathBuf>,
    next_sticker_id: u64,
    next_board_id: u64,
    next_z_order: i32,
    #[serde(default = "default_group_theme_palette")]
    pub group_theme_palette: Vec<u32>,
    #[serde(default = "default_group_theme_cycle_enabled")]
    pub group_theme_cycle_enabled: bool,
    #[serde(default)]
    next_group_theme_index: usize,
    layout_visible: bool,
    #[serde(skip)]
    solo_visibility_snapshot: Option<HashMap<StickerId, bool>>,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    #[serde(skip)]
    pending_undo: Option<Vec<(StickerId, Sticker)>>,
    /// Stickers that were created as "unposted" (exceeded visible_limit during batch import).
    /// These remain hidden until explicitly shown via tray command.
    #[serde(default)]
    pub unposted: HashSet<StickerId>,
    /// Configurable threshold for multi-paste batch import.
    #[serde(default = "default_multi_paste_threshold")]
    pub multi_paste_threshold: usize,
    /// Configurable visible limit when batch-importing.
    #[serde(default = "default_multi_paste_visible_limit")]
    pub multi_paste_visible_limit: usize,
    /// Global overlap ratio for layout arrangement (0.0..1.0). Comes from settings.
    #[serde(skip)]
    pub layout_overlap_ratio: f32,
    #[serde(skip)]
    pub layout_mode: LayoutMode,
    #[serde(skip)]
    pub layout_spacing: f32,
    #[serde(skip)]
    pub layout_container_tolerance: f32,
    #[serde(skip)]
    pub layout_weight_iters: usize,
    #[serde(skip)]
    pub layout_aspect_probes: usize,
    #[serde(skip)]
    pub layout_similar_area_weight: f32,
    #[serde(skip)]
    pub penalty_container_change: f32,
    #[serde(skip)]
    pub penalty_area_similarity: f32,
    #[serde(skip)]
    pub penalty_fill_gap: f32,
    /// Sticker IDs that have been modified since the last `sync_with_manager`.
    /// When non-empty and `dirty_all` is false, only these stickers are synced.
    #[serde(skip)]
    pub dirty_ids: HashSet<StickerId>,
    /// When true, all stickers need syncing (bulk operation occurred).
    #[serde(skip)]
    pub dirty_all: bool,
    /// When true, the z-order pass needs to run during the next sync.
    #[serde(skip)]
    pub z_dirty: bool,
}

fn default_multi_paste_threshold() -> usize { DEFAULT_MULTI_PASTE_THRESHOLD }
fn default_multi_paste_visible_limit() -> usize { DEFAULT_MULTI_PASTE_VISIBLE_LIMIT }

fn default_group_theme_palette() -> Vec<u32> {
    vec![0x3C8CE6, 0x22A06B, 0xE57C23, 0xB34DCC, 0xD94A62, 0x1AA7A1, 0x8E6CE6, 0xC2A03D]
}

fn default_group_theme_cycle_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum UndoEntry {
    StickerAdded(StickerId),
    StickerRemoved(Sticker),
    StickerTransform {
        id: StickerId,
        old: Transform2D,
        new: Transform2D,
    },
    StickerOpacity {
        id: StickerId,
        old: f32,
        new: f32,
    },
    GroupCreated(GroupId),
    GroupRemoved {
        group: CanvasBoard,
        frame_sticker: Option<Sticker>,
        sticker_groups: Vec<(StickerId, Option<GroupId>)>,
    },
    GroupStates {
        old_boards: Vec<CanvasBoard>,
        new_boards: Vec<CanvasBoard>,
        old_stickers: Vec<Sticker>,
        new_stickers: Vec<Sticker>,
    },
    /// Full sticker state snapshot for general-purpose undo/redo.
    StickerStates {
        old_states: Vec<(StickerId, Sticker)>,
        new_states: Vec<(StickerId, Sticker)>,
    },
    MultiOp(Vec<UndoEntry>),
}

impl Default for StickerManager {
    fn default() -> Self {
        Self {
            stickers: HashMap::new(),
            groups: HashMap::new(),
            selection: HashSet::new(),
            hidden: HashSet::new(),
            hotkeys: HotkeyRegistry::default(),
            registered_roots: HashSet::new(),
            active_layout_root: None,
            next_sticker_id: 1,
            next_board_id: 1,
            next_z_order: 1,
            group_theme_palette: default_group_theme_palette(),
            group_theme_cycle_enabled: default_group_theme_cycle_enabled(),
            next_group_theme_index: 0,
            layout_visible: true,
            solo_visibility_snapshot: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            pending_undo: None,
            minimize_hidden: HashSet::new(),
            unposted: HashSet::new(),
            multi_paste_threshold: DEFAULT_MULTI_PASTE_THRESHOLD,
            multi_paste_visible_limit: DEFAULT_MULTI_PASTE_VISIBLE_LIMIT,
            layout_overlap_ratio: 0.0,
            layout_mode: LayoutMode::Treemap,
            layout_spacing: 0.0,
            layout_container_tolerance: 0.10,
            layout_weight_iters: 2,
            layout_aspect_probes: 4,
            layout_similar_area_weight: 1.0,
            penalty_container_change: 2.0,
            penalty_area_similarity: 3.0,
            penalty_fill_gap: 5.0,
            dirty_ids: HashSet::new(),
            dirty_all: true,
            z_dirty: true,
        }
    }
}


mod general;
mod group;
mod transform;
mod fs_layout;
mod persistence_undo;
mod layout_frame;
mod import_utils;
pub mod layout_engine;

pub use import_utils::guess_kind_from_path;
pub(crate) use import_utils::{estimate_text_dimensions, parse_html_content, strip_html_tags, HtmlParseResult};
use import_utils::{collect_folder_files, infer_sticker_geometry_and_kind, is_supported_file};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_move_scale_rotate_flow() {
        let mut mgr = StickerManager::new();

        let first = mgr.add_sticker(
            StickerSource::Text("a".to_string()),
            StickerKind::Text,
            100.0,
            50.0,
            true,
        );
        let second = mgr.add_sticker(
            StickerSource::Text("b".to_string()),
            StickerKind::Text,
            100.0,
            50.0,
            true,
        );

        mgr.toggle_select(first);
        mgr.toggle_select(second);
        mgr.move_selected(Vec2 { x: 5.0, y: 8.0 });
        mgr.scale_selected(1.5);
        mgr.rotate_selected(90);

        let a = mgr.stickers.get(&first).unwrap();
        assert_eq!(a.transform.x, 5.0);
        assert_eq!(a.transform.y, 8.0);
        assert_eq!(a.transform.scale, 1.5);
        assert_eq!(a.width, 50.0);
        assert_eq!(a.height, 100.0);
    }

    #[test]
    fn group_and_ungroup_flow() {
        let mut mgr = StickerManager::new();
        let one = mgr.add_sticker(
            StickerSource::Text("1".to_string()),
            StickerKind::Text,
            10.0,
            10.0,
            true,
        );
        let two = mgr.add_sticker(
            StickerSource::Text("2".to_string()),
            StickerKind::Text,
            10.0,
            10.0,
            true,
        );
        mgr.toggle_select(one);
        mgr.toggle_select(two);

        let group = mgr.group_selected("test").unwrap();
        assert_eq!(mgr.groups.len(), 1);
        assert!(mgr.stickers.get(&one).unwrap().group_id.is_some());

        mgr.ungroup(group);
        assert_eq!(mgr.groups.len(), 0);
        assert!(mgr.stickers.get(&one).unwrap().group_id.is_none());
    }

    #[test]
    fn edge_resize_works() {
        let mut mgr = StickerManager::new();
        let id = mgr.add_sticker(
            StickerSource::Text("t".into()),
            StickerKind::Text,
            200.0,
            100.0,
            true,
        );
        mgr.edge_resize_sticker(id, Edge::Right, 50.0, 0.0, true);
        let s = mgr.stickers.get(&id).unwrap();
        assert!(s.transform.scale > 1.0);
    }

    #[test]
    fn toggle_visibility() {
        let mut mgr = StickerManager::new();
        let id = mgr.add_sticker(
            StickerSource::Text("v".into()),
            StickerKind::Text,
            10.0,
            10.0,
            true,
        );
        assert!(mgr.stickers.get(&id).unwrap().visible);
        mgr.toggle_all_visibility();
        assert!(!mgr.stickers.get(&id).unwrap().visible);
        mgr.toggle_all_visibility();
        assert!(mgr.stickers.get(&id).unwrap().visible);
    }

    #[test]
    fn scale_at_focus() {
        let mut mgr = StickerManager::new();
        let id = mgr.add_sticker(
            StickerSource::Text("s".into()),
            StickerKind::Text,
            100.0,
            100.0,
            true,
        );
        mgr.stickers.get_mut(&id).unwrap().transform.x = 50.0;
        mgr.stickers.get_mut(&id).unwrap().transform.y = 50.0;
        mgr.toggle_select(id);
        mgr.scale_selected_at(2.0, Vec2 { x: 100.0, y: 100.0 });
        let s = mgr.stickers.get(&id).unwrap();
        assert!((s.transform.scale - 2.0).abs() < 0.01);
        // Position should have moved away from focus
        assert!(s.transform.x < 50.0);
    }
}

fn default_board_theme_color() -> u32 {
    0x3C8CE6
}

fn default_true() -> bool {
    true
}

fn default_one() -> f32 {
    1.0
}
