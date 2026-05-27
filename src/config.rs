// File: src/config.rs

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::capture::screen_corner::CornerConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeyDefault {
    pub key: String,
    pub global: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureConfig {
    pub auto_save: bool,
    pub auto_save_dir: PathBuf,
    pub save_format: String,
    pub save_quality: u8,
    pub capture_cursor: bool,
    pub show_magnifier: bool,
    pub magnifier_size: u32,
    pub magnifier_shape: MagnifierShape,
    pub round_corner_radius: u32,
    pub shadow_enabled: bool,
    pub shadow_blur: f32,
    pub border_width: u32,
    pub border_color: u32,
    pub delay_default_ms: u32,
    pub size_unit: SizeUnit,
    pub last_capture_rect: Option<[i32; 4]>,
    pub whiteboard_mode: bool,
    pub transparent_whiteboard: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum MagnifierShape {
    Square,
    Circle,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum SizeUnit {
    Px,
    Dip,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            auto_save: false,
            auto_save_dir: PathBuf::from("./data/captures"),
            save_format: "png".to_string(),
            save_quality: 95,
            capture_cursor: false,
            show_magnifier: true,
            magnifier_size: 120,
            magnifier_shape: MagnifierShape::Square,
            round_corner_radius: 0,
            shadow_enabled: false,
            shadow_blur: 8.0,
            border_width: 0,
            border_color: 0x000000,
            delay_default_ms: 3000,
            size_unit: SizeUnit::Px,
            last_capture_rect: None,
            whiteboard_mode: false,
            transparent_whiteboard: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WandererConfig {
    pub enabled: bool,
    pub api_pipe_name: String,
    pub watch_paths: Vec<PathBuf>,
}

impl Default for WandererConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            api_pipe_name: r"\\.\pipe\WonderPinWanderer".to_string(),
            watch_paths: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub layout_root: PathBuf,
    /// Additional registered root folders for layout storage.
    #[serde(default)]
    pub additional_roots: Vec<PathBuf>,
    pub hotkeys: HashMap<String, HotkeyDefault>,
    #[serde(default = "AppConfig::default_language")]
    pub language: String,
    pub capture: CaptureConfig,
    pub screen_corners: CornerConfig,
    pub wanderer: WandererConfig,
    pub theme: ThemeConfig,
    pub sticker_defaults: StickerDefaults,
    #[serde(default = "AppConfig::build_default_pointer_modifiers")]
    pub pointer_modifiers: HashMap<String, String>,
    /// Last active layout folder path, restored on startup.
    #[serde(default)]
    pub last_layout_folder: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeConfig {
    pub follow_system: bool,
    pub accent_color: u32,
    pub background_alpha: f32,
    pub font_family: String,
    pub font_size: f32,
    #[serde(default = "ThemeConfig::default_board_theme_cycle")]
    pub group_theme_cycle: bool,
    #[serde(default = "ThemeConfig::default_board_theme_palette")]
    pub group_theme_palette: Vec<u32>,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            follow_system: true,
            accent_color: 0x0078D4,
            background_alpha: 0.85,
            font_family: "Segoe UI".to_string(),
            font_size: 13.0,
            group_theme_cycle: Self::default_board_theme_cycle(),
            group_theme_palette: Self::default_board_theme_palette(),
        }
    }
}

impl ThemeConfig {
    fn default_board_theme_cycle() -> bool {
        true
    }

    fn default_board_theme_palette() -> Vec<u32> {
        vec![0x3C8CE6, 0x22A06B, 0xE57C23, 0xB34DCC, 0xD94A62, 0x1AA7A1, 0x8E6CE6, 0xC2A03D]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StickerDefaults {
    pub ignore_transparent_click: bool,
    pub default_opacity: f32,
    pub shadow_enabled: bool,
    pub pen_tips: u8,
    /// Duration (ms) to hold right-click before triggering preview/inspect. Default 400.
    #[serde(default = "StickerDefaults::default_rclick_longpress_ms")]
    pub rclick_longpress_ms: u32,
    /// Zoom multiplier for preview overlay. Default 4.0.
    #[serde(default = "StickerDefaults::default_preview_zoom")]
    pub preview_zoom: f32,
    /// Window enlargement factor for detail inspect. Default 1.5.
    #[serde(default = "StickerDefaults::default_detail_inspect_window_factor")]
    pub detail_inspect_window_factor: f32,
    /// View zoom factor for detail inspect. Default 3.0.
    #[serde(default = "StickerDefaults::default_detail_inspect_view_factor")]
    pub detail_inspect_view_factor: f32,
    /// Number of images above which paste is treated as multi-paste. Default 4.
    #[serde(default = "StickerDefaults::default_multi_paste_threshold")]
    pub multi_paste_threshold: usize,
    /// Max visible stickers per multi-paste batch. Default 30.
    #[serde(default = "StickerDefaults::default_multi_paste_visible_limit")]
    pub multi_paste_visible_limit: usize,
    /// Overlap ratio for layout arrangement (0.0 = no overlap, 1.0 = full overlap). Default 0.0.
    #[serde(default = "StickerDefaults::default_layout_overlap_ratio")]
    pub layout_overlap_ratio: f32,
    #[serde(default = "StickerDefaults::default_layout_mode")]
    pub layout_mode: String,
    #[serde(default = "StickerDefaults::default_layout_spacing")]
    pub layout_spacing: f32,
    #[serde(default = "StickerDefaults::default_layout_container_tolerance")]
    pub layout_container_tolerance: f32,
    #[serde(default = "StickerDefaults::default_layout_weight_iters")]
    pub layout_weight_iters: usize,
    #[serde(default = "StickerDefaults::default_layout_aspect_probes")]
    pub layout_aspect_probes: usize,
    #[serde(default = "StickerDefaults::default_layout_similar_area_weight")]
    pub layout_similar_area_weight: f32,
    /// Penalty multiplier for container/group range change in layout scoring. Default 2.0.
    #[serde(default = "StickerDefaults::default_penalty_container_change")]
    pub penalty_container_change: f32,
    /// Penalty multiplier for area-similarity distortion in layout scoring. Default 3.0.
    #[serde(default = "StickerDefaults::default_penalty_area_similarity")]
    pub penalty_area_similarity: f32,
    /// Penalty multiplier for unfilled gaps in layout scoring. Default 5.0.
    #[serde(default = "StickerDefaults::default_penalty_fill_gap")]
    pub penalty_fill_gap: f32,
    /// Size in pixels for the double-click thumbnail capture. Default 100.
    #[serde(default = "StickerDefaults::default_thumbnail_size")]
    pub thumbnail_size: u32,
}

impl StickerDefaults {
    fn default_rclick_longpress_ms() -> u32 { 400 }
    fn default_preview_zoom() -> f32 { 2.5 }
    fn default_detail_inspect_window_factor() -> f32 { 2.0 }
    fn default_detail_inspect_view_factor() -> f32 { 3.0 }
    fn default_multi_paste_threshold() -> usize { 4 }
    fn default_multi_paste_visible_limit() -> usize { 30 }
    fn default_layout_overlap_ratio() -> f32 { 0.0 }
    fn default_layout_mode() -> String { "comprehensive".to_string() }
    fn default_layout_spacing() -> f32 { 0.0 }
    fn default_layout_container_tolerance() -> f32 { 0.10 }
    fn default_layout_weight_iters() -> usize { 2 }
    fn default_layout_aspect_probes() -> usize { 4 }
    fn default_layout_similar_area_weight() -> f32 { 1.0 }
    fn default_penalty_container_change() -> f32 { 2.0 }
    fn default_penalty_area_similarity() -> f32 { 3.0 }
    fn default_penalty_fill_gap() -> f32 { 5.0 }
    fn default_thumbnail_size() -> u32 { 100 }
}

impl Default for StickerDefaults {
    fn default() -> Self {
        Self {
            ignore_transparent_click: true,
            default_opacity: 1.0,
            shadow_enabled: false,
            pen_tips: 1,
            rclick_longpress_ms: Self::default_rclick_longpress_ms(),
            preview_zoom: Self::default_preview_zoom(),
            detail_inspect_window_factor: Self::default_detail_inspect_window_factor(),
            detail_inspect_view_factor: Self::default_detail_inspect_view_factor(),
            multi_paste_threshold: Self::default_multi_paste_threshold(),
            multi_paste_visible_limit: Self::default_multi_paste_visible_limit(),
            layout_overlap_ratio: Self::default_layout_overlap_ratio(),
            layout_mode: Self::default_layout_mode(),
            layout_spacing: Self::default_layout_spacing(),
            layout_container_tolerance: Self::default_layout_container_tolerance(),
            layout_weight_iters: Self::default_layout_weight_iters(),
            layout_aspect_probes: Self::default_layout_aspect_probes(),
            layout_similar_area_weight: Self::default_layout_similar_area_weight(),
            penalty_container_change: Self::default_penalty_container_change(),
            penalty_area_similarity: Self::default_penalty_area_similarity(),
            penalty_fill_gap: Self::default_penalty_fill_gap(),
            thumbnail_size: Self::default_thumbnail_size(),
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            layout_root: Self::default_root(),
            additional_roots: Vec::new(),
            hotkeys: Self::build_default_hotkeys(),
            language: Self::default_language(),
            capture: CaptureConfig::default(),
            screen_corners: CornerConfig::default(),
            wanderer: WandererConfig::default(),
            theme: ThemeConfig::default(),
            sticker_defaults: StickerDefaults::default(),
            pointer_modifiers: Self::build_default_pointer_modifiers(),
            last_layout_folder: None,
        }
    }
}

impl AppConfig {
    fn default_language() -> String {
        "zh-CN".to_string()
    }

    pub fn config_path() -> PathBuf {
        let appdata = std::env::var("APPDATA")
            .unwrap_or_else(|_| "./data".to_string());
        PathBuf::from(appdata).join("WonderPin").join("config.json")
    }

    fn default_root() -> PathBuf {
        let appdata = std::env::var("APPDATA")
            .unwrap_or_else(|_| "./data".to_string());
        PathBuf::from(appdata).join("WonderPin").join("layouts")
    }

    pub fn load_or_default() -> Self {
        let path = Self::config_path();
        if path.exists() {
            match fs::read(&path) {
                Ok(data) => {
                    match serde_json::from_slice::<AppConfig>(&data) {
                        Ok(mut config) => {
                            // Backfill newly introduced keys for older config files.
                            for (k, v) in Self::build_default_hotkeys() {
                                config.hotkeys.entry(k).or_insert(v);
                            }
                            for (k, v) in Self::build_default_pointer_modifiers() {
                                config.pointer_modifiers.entry(k).or_insert(v);
                            }
                            // Migrate box_select from old Ctrl+Shift default to Ctrl-only.
                            if let Some(v) = config.pointer_modifiers.get("box_select") {
                                if v.eq_ignore_ascii_case("LButton+Ctrl+Shift") {
                                    config.pointer_modifiers.insert(
                                        "box_select".into(),
                                        "LButton+Ctrl".into(),
                                    );
                                }
                            }
                            // Migrate drag_zoom_in_window from old single binding
                            // to include the new default secondary binding.
                            if let Some(v) = config.pointer_modifiers.get("drag_zoom_in_window") {
                                if v.eq_ignore_ascii_case("LButton+Ctrl+Space") {
                                    config.pointer_modifiers.insert(
                                        "drag_zoom_in_window".into(),
                                        "LButton+Ctrl+Space | MButton+Space".into(),
                                    );
                                }
                            }
                            // Merge legacy edge_resize_default into edge_resize_aspect.
                            if let Some(old_default) =
                                config.pointer_modifiers.remove("edge_resize_default")
                            {
                                config
                                    .pointer_modifiers
                                    .entry("edge_resize_aspect".into())
                                    .or_insert(old_default);
                            }
                            // Drop deprecated legacy touch_* action bindings.
                            // Touch is now expressed through the OneFinger /
                            // TwoFinger / ThreeFinger button tokens applied to
                            // the regular drag/click actions.
                            for k in [
                                "touch_one_finger",
                                "touch_one_finger_in_window",
                                "touch_two_finger",
                                "touch_two_finger_in_window",
                                // Removed in favour of crop / aspect / deform on the
                                // existing edge actions; superseded by the touch
                                // edge entry that consults those bindings directly.
                                "edge_resize_free",
                                "edge_zoom_in_window",
                            ] {
                                config.pointer_modifiers.remove(k);
                            }
                            // Backfill finger-token defaults onto pre-existing
                            // bindings that were saved before touch tokens
                            // existed (so users see and get the new behavior
                            // without having to delete their config).
                            let touch_backfills: &[(&str, &str)] = &[
                                ("pan_in_window", "OneFinger"),
                                ("mirror_click", "TwoFingerDbl"),
                                ("reset_inner_transform_click", "ThreeFingerDbl"),
                            ];
                            for (action, token) in touch_backfills {
                                if let Some(cur) = config.pointer_modifiers.get(*action).cloned() {
                                    let cur_lc = cur.to_lowercase();
                                    let tok_lc = token.to_lowercase();
                                    if !cur_lc.contains(&tok_lc) {
                                        let merged = if cur.trim().is_empty()
                                            || cur.eq_ignore_ascii_case("none")
                                        {
                                            (*token).to_string()
                                        } else {
                                            format!("{} | {}", cur, token)
                                        };
                                        config
                                            .pointer_modifiers
                                            .insert((*action).to_string(), merged);
                                    }
                                }
                            }
                            return config;
                        }
                        Err(e) => eprintln!("warn: config parse error: {e}, using defaults"),
                    }
                }
                Err(e) => eprintln!("warn: config read error: {e}, using defaults"),
            }
        }
        let config = Self::default();
        let _ = config.save();
        config
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        fs::write(path, data)
    }

    pub fn default_layout_root(&self) -> PathBuf {
        self.layout_root.clone()
    }

    /// Returns all registered root folders (primary + additional).
    pub fn all_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.layout_root.clone()];
        for r in &self.additional_roots {
            if !roots.contains(r) {
                roots.push(r.clone());
            }
        }
        roots
    }

    /// Register an additional root folder. Returns false if already registered.
    pub fn register_root(&mut self, path: PathBuf) -> bool {
        if path == self.layout_root || self.additional_roots.contains(&path) {
            return false;
        }
        self.additional_roots.push(path);
        true
    }

    /// Unregister an additional root folder. The primary layout_root cannot be unregistered.
    pub fn unregister_root(&mut self, path: &Path) -> bool {
        let before = self.additional_roots.len();
        self.additional_roots.retain(|r| r != path);
        self.additional_roots.len() < before
    }

    pub fn hotkey_defaults(&self) -> Vec<(String, HotkeyDefault)> {
        self.hotkeys.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    fn build_default_hotkeys() -> HashMap<String, HotkeyDefault> {
        let mut map = HashMap::new();
        let g = |key: &str| HotkeyDefault { key: key.to_string(), global: true };
        let i = |key: &str| HotkeyDefault { key: key.to_string(), global: false };

        map.insert("paste_sticker".into(), g("Ctrl+Shift+V | F3"));
        map.insert("capture_free_rect".into(), g("Ctrl+Shift+Q | F1"));
        // map.insert("capture_window".into(), i("Ctrl+Shift+W"));
        map.insert("capture_repeat_last".into(), i("Ctrl+Shift+W"));
        // map.insert("capture_delayed".into(), g("Ctrl+Shift+D"));
        map.insert("toggle_solo".into(), i("Shift+H"));
        map.insert("hide_selected".into(), i("H"));
        map.insert("show_all_hidden".into(), i("Alt+H"));
        map.insert("toggle_layout".into(), g("Shift+F3"));
        map.insert("open_folder_tree".into(), g("Ctrl+F3"));
        map.insert("group_selected".into(), i("Ctrl+G"));
        map.insert("ungroup_selected".into(), i("Ctrl+Shift+G"));
        map.insert("delete_selected".into(), i("Delete"));
        map.insert("reset_rotate_flip_selected".into(), i("Shift+R"));
        map.insert("rotate_selected".into(), i("R"));
        map.insert("rotate_ccw_selected".into(), i("Alt+R"));
        map.insert("mirror_selected".into(), i("Ctrl+H"));
        map.insert("reset_transform_selected".into(), i("Ctrl+Shift+R"));
        map.insert("reset_inner_transform_selected".into(), i("Ctrl+R"));
        map.insert("undo".into(), i("Ctrl+Z"));
        map.insert("redo".into(), i("Ctrl+Shift+Z"));
        map.insert("redo_alt".into(), i("Ctrl+Y"));
        map.insert("select_all".into(), i("Ctrl+A"));
        map.insert("arrange_layout".into(), i("Ctrl+L"));
        map.insert("copy_to_clipboard".into(), i("Ctrl+C"));
        map.insert("debug_z_view".into(), i("F9"));
        map.insert("debug_undo_history".into(), i("F10"));
        map
    }

    fn build_default_pointer_modifiers() -> HashMap<String, String> {
        let mut map = HashMap::new();
        // Edge resize (aspect-preserving by default)
        map.insert("edge_resize_aspect".into(),          "LButton".into());
        map.insert("edge_resize_deform".into(),          "LButton+Ctrl".into());
        // Box select
        map.insert("box_select".into(),                  "LButton+Ctrl | LButton+Shift".into());
        // Crop window (right-click edge drag)
        map.insert("edge_crop".into(),                   "LButton+Space".into());
        // Middle button: rotate+scale by default, Shift = zoom-in-window
        map.insert("rotate_scale".into(),                "MButton".into());
        map.insert("zoom_in_window".into(),              "MButton+Space".into());
        // Shift+body drag: pan image inside fixed window. Touch: one-finger drag.
        map.insert("pan_in_window".into(),               "LButton+Space | OneFinger".into());
        // Scroll wheel actions
        map.insert("scroll_zoom".into(),                 "None".into());
        map.insert("scroll_opacity".into(),              "Ctrl".into());
        map.insert("scroll_zoom_in_window".into(),       "Space".into());
        // Right-click long press actions
        map.insert("preview_overlay".into(),             "RButton".into());
        map.insert("detail_inspect".into(),              "RButton+Shift".into());
        map.insert("group_enlarge".into(),               "RButton+Ctrl".into());
        map.insert("close_sticker".into(),               "XButton1".into());
        map.insert("thumbnail_toggle".into(),            "LButtonDbl".into());
        // Click actions. TwoFingerDbl = horizontal mirror, ThreeFingerDbl = reset inner transform.
        map.insert("mirror_click".into(),                "MButtonDbl | TwoFingerDbl".into());
        map.insert("mirror_vertical_click".into(),       "None".into());
        map.insert("rotate_90_click".into(),             "None".into());
        map.insert("rotate_ccw_90_click".into(),         "None".into());
        map.insert("reset_rotate_flip_click".into(),     "None".into());
        map.insert("reset_transform_click".into(),       "None".into());
        map.insert("reset_inner_transform_click".into(), "ThreeFingerDbl".into());
        map.insert("drag_zoom".into(),                   "LButton+Ctrl+Shift".into());
        map.insert("drag_zoom_in_window".into(),         "LButton+Ctrl+Space | MButton+Space".into());
        map.insert("drag_rotate_in_window".into(),       "LButton+Shift+Space".into());
        // Touch-only gestures (multi-finger drag / pinch). Default bindings
        // mirror what `default_pointer_bindings` in actions.rs supplies so
        // that loading a fresh config does not silently drop them.
        // pan_window now also accepts plain LButton drag (window move).
        map.insert("pan_window".into(),                       "LButton | ThreeFinger".into());
        map.insert("pinch_scale_rotate_in_window".into(),     "TwoFinger".into());
        map.insert("pinch_scale_rotate_window".into(),        "ThreeFinger".into());
        // select_sticker: pick a sticker. Default LButton click + OneFinger tap.
        map.insert("select_sticker".into(),                   "LButton | OneFinger".into());
        map
    }
}