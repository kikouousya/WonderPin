// File: src/capture/capture_types.rs
//
// Shared type definitions for the capture subsystem.

use serde::{Deserialize, Serialize};

/// A screen-space rectangle (absolute pixel coordinates).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl ScreenRect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    /// Normalize negative width/height so origin is always top-left.
    pub fn normalized(self) -> Self {
        let (mut x, mut y, mut w, mut h) = (self.x, self.y, self.w, self.h);
        if w < 0 { x += w; w = -w; }
        if h < 0 { y += h; h = -h; }
        Self { x, y, w, h }
    }

    pub fn area(&self) -> i64 {
        self.w as i64 * self.h as i64
    }

    pub fn right(&self) -> i32 { self.x + self.w }
    pub fn bottom(&self) -> i32 { self.y + self.h }

    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    pub fn intersects(&self, other: &ScreenRect) -> bool {
        self.x < other.right() && self.right() > other.x
            && self.y < other.bottom() && self.bottom() > other.y
    }

    /// Offset by delta.
    pub fn translate(&self, dx: i32, dy: i32) -> Self {
        Self { x: self.x + dx, y: self.y + dy, ..*self }
    }
}

// ─── Color ───────────────────────────────────────────────────────────

/// Color display mode for the magnifier HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorDisplayMode {
    Rgb,
    Hex,
}

impl ColorDisplayMode {
    pub fn toggle(&self) -> Self {
        match self {
            Self::Rgb => Self::Hex,
            Self::Hex => Self::Rgb,
        }
    }
}

/// Pixel color at a screen position.
#[derive(Debug, Clone, Copy, Default)]
pub struct PixelColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl PixelColor {
    pub fn to_rgb_string(&self) -> String {
        format!("({}, {}, {})", self.r, self.g, self.b)
    }

    pub fn to_hex_string(&self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn format(&self, mode: ColorDisplayMode) -> String {
        match mode {
            ColorDisplayMode::Rgb => self.to_rgb_string(),
            ColorDisplayMode::Hex => self.to_hex_string(),
        }
    }
}

// ─── Session phase ───────────────────────────────────────────────────

/// The overall phase of the capture session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureSessionPhase {
    /// Overlay is hidden; no capture in progress.
    Idle,
    /// Overlay shown, cursor is moving and auto-detecting elements.
    Selecting,
    /// Selection rect is locked; user can drag/scroll to adjust or use toolbar.
    Locked,
    /// User is drawing annotations on the locked region.
    Annotating,
}

// ─── Detected element ────────────────────────────────────────────────

/// A UI element detected under the cursor (window or UIA).
#[derive(Debug, Clone)]
pub struct DetectedElement {
    pub rect: ScreenRect,
    pub hwnd: isize,
    pub class_name: String,
    pub depth: u32,
}

// ─── Capture history ─────────────────────────────────────────────────

/// A stored capture history entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureHistoryEntry {
    pub timestamp_ms: u64,
    pub rect: ScreenRect,
    /// PNG-encoded image data.
    pub image_data: Vec<u8>,
    pub element_info: Option<String>,
}

/// The capture history ring buffer.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CaptureHistory {
    pub entries: Vec<CaptureHistoryEntry>,
    pub max_entries: usize,
}

impl CaptureHistory {
    pub fn new(max: usize) -> Self {
        Self { entries: Vec::new(), max_entries: max }
    }

    pub fn push(&mut self, entry: CaptureHistoryEntry) {
        if self.entries.len() >= self.max_entries {
            self.entries.remove(0);
        }
        self.entries.push(entry);
    }

    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }

    pub fn get(&self, index: usize) -> Option<&CaptureHistoryEntry> {
        self.entries.get(index)
    }
}

// ─── Output actions ──────────────────────────────────────────────────

/// What the user wants to do after capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureOutputAction {
    /// Paste as sticker.
    PasteSticker,
    /// Copy to system clipboard.
    CopyToClipboard,
    /// Save to file (Ctrl+S).
    SaveToFile,
    /// Cancel / Escape.
    Cancel,
}
