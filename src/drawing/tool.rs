// File: src/drawing/tool.rs
//
// Trait-based extensible drawing tool system.
// Each tool implements `DrawingTool` and is registered in the `ToolRegistry`.
// Tools have independent state, sub-toolbars, and memory of their parameters.

use serde::{Deserialize, Serialize};
use tiny_skia::Pixmap;

// ─── Core abstractions ───────────────────────────────────────────────

/// Unique identifier for a drawing object on the canvas.
pub type ObjectId = u64;

/// A point on the canvas.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub fn new(x: f32, y: f32) -> Self { Self { x, y } }

    pub fn distance_to(&self, other: &Point) -> f32 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
}

/// Axis-aligned bounding box.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct BBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl BBox {
    pub fn from_points(pts: &[Point]) -> Self {
        if pts.is_empty() {
            return Self { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
        }
        let min_x = pts.iter().map(|p| p.x).fold(f32::MAX, f32::min);
        let min_y = pts.iter().map(|p| p.y).fold(f32::MAX, f32::min);
        let max_x = pts.iter().map(|p| p.x).fold(f32::MIN, f32::max);
        let max_y = pts.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        Self {
            x: min_x,
            y: min_y,
            w: (max_x - min_x).max(1.0),
            h: (max_y - min_y).max(1.0),
        }
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x <= self.x + self.w && p.y >= self.y && p.y <= self.y + self.h
    }

    pub fn expand(&self, margin: f32) -> Self {
        Self {
            x: self.x - margin,
            y: self.y - margin,
            w: self.w + margin * 2.0,
            h: self.h + margin * 2.0,
        }
    }
}

/// A persistent drawing object on the canvas.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DrawObject {
    pub id: ObjectId,
    pub tool_id: &'static str,
    pub points: Vec<Point>,
    pub bbox: BBox,
    pub style: ObjectStyle,
    pub text: Option<String>,
    pub selected: bool,
}

/// Visual style attached to each object.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectStyle {
    pub color: u32,
    pub fill_color: Option<u32>,
    pub stroke_width: f32,
    pub opacity: f32,
    pub font_size: f32,
    pub font_family: String,
    pub font_bold: bool,
    pub font_italic: bool,
    pub text_stroke_color: Option<u32>,
    pub text_stroke_width: f32,
    pub text_shadow_color: Option<u32>,
    pub text_shadow_range: f32,
    /// Shape-specific: is filled (vs outline-only).
    pub filled: bool,
    /// Line style.
    pub line_style: LineStyleKind,
    /// Arrow head style.
    pub arrow_style: ArrowStyleKind,
    /// Blur radius (for blur/mosaic tools).
    pub blur_radius: f32,
    /// Round rect corner radius.
    pub corner_radius: f32,
}

impl Default for ObjectStyle {
    fn default() -> Self {
        Self {
            color: 0xFF0000,
            fill_color: None,
            stroke_width: 3.0,
            opacity: 1.0,
            font_size: 54.0,
            font_family: "Segoe UI".into(),
            font_bold: false,
            font_italic: false,
            text_stroke_color: None,
            text_stroke_width: 0.0,
            text_shadow_color: None,
            text_shadow_range: 0.0,
            filled: false,
            line_style: LineStyleKind::Solid,
            arrow_style: ArrowStyleKind::None,
            blur_radius: 8.0,
            corner_radius: 8.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineStyleKind {
    Solid,
    Dashed,
    Dotted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArrowStyleKind {
    None,
    Sharp,
    Open,
    Reverse,
    Double,
    SharpenedTail,
}

// ─── Tool input events ──────────────────────────────────────────────

/// Input event dispatched to the active tool.
#[derive(Debug, Clone)]
pub enum ToolInput {
    PointerDown { pos: Point, button: PointerButton },
    PointerMove { pos: Point },
    PointerUp { pos: Point, button: PointerButton },
    Scroll { delta: f32, pos: Point },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// Result returned by a tool after handling input.
pub enum ToolAction {
    /// Nothing happened.
    None,
    /// A new object was created.
    ObjectCreated(DrawObject),
    /// The in-progress preview changed (tool should re-render preview).
    PreviewChanged,
    /// The tool wants to select an existing object.
    Select(ObjectId),
    /// An existing object was modified.
    ObjectModified(ObjectId),
    /// An existing object should be deleted.
    ObjectDeleted(ObjectId),
}

// ─── Sub-toolbar descriptor ─────────────────────────────────────────

/// Describes one item in a tool's sub-toolbar.
#[derive(Debug, Clone)]
pub enum SubToolbarItem {
    /// A toggle button with icon codepoint and label.
    Toggle { id: &'static str, icon: char, label: String, active: bool },
    /// A dropdown selector.
    Dropdown { id: &'static str, label: String, options: Vec<String>, selected: usize },
    /// A slider control.
    Slider { id: &'static str, label: String, min: f32, max: f32, value: f32 },
    /// A color swatch.
    ColorSwatch { id: &'static str, color: u32 },
    /// Separator line.
    Separator,
}

// ─── The DrawingTool trait ───────────────────────────────────────────

/// Trait that every drawing tool must implement.
pub trait DrawingTool: Send {
    /// Unique string ID (e.g., "rectangle", "pen", "text").
    fn id(&self) -> &'static str;

    /// Display name for UI.
    fn display_name(&self) -> &str;

    /// Bootstrap icon codepoint for the toolbar button.
    fn icon(&self) -> char;

    /// Category for toolbar grouping.
    fn category(&self) -> ToolCategory;

    /// Items for the tool's sub-toolbar (shown when tool is active).
    fn sub_toolbar(&self) -> Vec<SubToolbarItem> { Vec::new() }

    /// Handle a sub-toolbar item being changed.
    fn on_sub_toolbar_change(&mut self, _item_id: &str, _value: SubToolbarValue) {}

    /// Handle input and return an action.
    fn handle_input(&mut self, input: ToolInput, style: &ObjectStyle) -> ToolAction;

    /// Render a preview of the in-progress stroke onto the pixmap.
    fn render_preview(&self, pixmap: &mut Pixmap, style: &ObjectStyle, offset: (f32, f32));

    /// Render a committed object onto the pixmap.
    fn render_object(&self, obj: &DrawObject, pixmap: &mut Pixmap, offset: (f32, f32));

    /// Current stroke width (for cursor preview circle).
    fn stroke_width(&self) -> f32 { 3.0 }

    /// Set the tool's remembered stroke width.
    fn set_stroke_width(&mut self, _w: f32) {}

    /// Whether this tool creates objects that can be selected afterwards.
    fn creates_selectable_objects(&self) -> bool { true }

    /// Reset transient drawing state (called on tool switch).
    fn reset(&mut self) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCategory {
    Selection,
    Shape,
    Line,
    Freehand,
    Effect,
    Text,
}

/// Value type for sub-toolbar changes.
#[derive(Debug, Clone)]
pub enum SubToolbarValue {
    Bool(bool),
    Index(usize),
    Float(f32),
    Color(u32),
}

// ─── Tool registry ───────────────────────────────────────────────────

/// Holds all registered tools and the currently active tool index.
pub struct ToolRegistry {
    tools: Vec<Box<dyn DrawingTool>>,
    active_index: usize,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            tools: Vec::new(),
            active_index: 0,
        }
    }

    /// Register a tool. Returns its index.
    pub fn register(&mut self, tool: Box<dyn DrawingTool>) -> usize {
        let idx = self.tools.len();
        self.tools.push(tool);
        idx
    }

    /// Set active tool by index.
    pub fn set_active(&mut self, index: usize) {
        if index < self.tools.len() {
            // Reset previous tool's transient state
            self.tools[self.active_index].reset();
            self.active_index = index;
        }
    }

    /// Set active tool by id.
    pub fn set_active_by_id(&mut self, id: &str) {
        if let Some(idx) = self.tools.iter().position(|t| t.id() == id) {
            self.set_active(idx);
        }
    }

    /// Get immutable ref to the active tool.
    pub fn active(&self) -> &dyn DrawingTool {
        &*self.tools[self.active_index]
    }

    /// Get mutable ref to the active tool.
    pub fn active_mut(&mut self) -> &mut dyn DrawingTool {
        &mut *self.tools[self.active_index]
    }

    /// Get the active tool index.
    pub fn active_index(&self) -> usize {
        self.active_index
    }

    /// Iterate all tools (for rendering toolbar).
    pub fn iter(&self) -> impl Iterator<Item = (usize, &dyn DrawingTool)> {
        self.tools.iter().enumerate().map(|(i, t)| (i, &**t))
    }

    pub fn len(&self) -> usize { self.tools.len() }
}

// ─── Drawing canvas (object store + undo/redo) ──────────────────────

pub struct DrawCanvas {
    pub objects: Vec<DrawObject>,
    pub style: ObjectStyle,
    next_id: ObjectId,
    undo_stack: Vec<Vec<DrawObject>>,
    redo_stack: Vec<Vec<DrawObject>>,
    selected_ids: Vec<ObjectId>,
    /// Text editing: cursor position as a char index within the active text object.
    pub text_cursor: usize,
    /// Text editing: selection anchor (start of selection) as a char index.
    /// When Some, the selection range is [anchor..cursor] or [cursor..anchor].
    pub text_selection_anchor: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    Nw,
    Ne,
    Sw,
    Se,
    N,
    S,
    E,
    W,
}

impl DrawCanvas {
    pub fn new() -> Self {
        Self {
            objects: Vec::new(),
            style: ObjectStyle::default(),
            next_id: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            selected_ids: Vec::new(),
            text_cursor: 0,
            text_selection_anchor: None,
        }
    }

    pub fn add_object(&mut self, mut obj: DrawObject) -> ObjectId {
        self.save_undo();
        obj.id = self.next_id;
        self.next_id += 1;
        let id = obj.id;
        obj.selected = true;
        // Deselect all others
        for o in &mut self.objects {
            o.selected = false;
        }
        self.selected_ids = vec![id];
        self.objects.push(obj);
        self.redo_stack.clear();
        id
    }

    pub fn select_at(&mut self, p: Point) -> Option<ObjectId> {
        for o in &mut self.objects { o.selected = false; }
        self.selected_ids.clear();

        // Reverse order: topmost first
        for obj in self.objects.iter_mut().rev() {
            if obj.bbox.expand(4.0).contains(p) {
                obj.selected = true;
                self.selected_ids.push(obj.id);
                return Some(obj.id);
            }
        }
        None
    }

    pub fn move_selected(&mut self, dx: f32, dy: f32) {
        for obj in &mut self.objects {
            if self.selected_ids.contains(&obj.id) {
                for pt in &mut obj.points {
                    pt.x += dx;
                    pt.y += dy;
                }
                obj.bbox.x += dx;
                obj.bbox.y += dy;
            }
        }
    }

    pub fn begin_edit(&mut self) {
        self.save_undo();
        self.redo_stack.clear();
    }

    pub fn select_object(&mut self, id: ObjectId) -> bool {
        let mut found = false;
        for obj in &mut self.objects {
            if obj.id == id {
                obj.selected = true;
                found = true;
            } else {
                obj.selected = false;
            }
        }
        if found {
            self.selected_ids.clear();
            self.selected_ids.push(id);
        } else {
            self.selected_ids.clear();
        }
        found
    }

    pub fn hit_selected_resize_handle(&self, p: Point, radius: f32) -> Option<(ObjectId, ResizeHandle)> {
        let r2 = radius * radius;
        for obj in self.objects.iter().rev() {
            if !obj.selected {
                continue;
            }
            let b = obj.bbox;

            // Corner handles (highest priority).
            let corners = [
                (b.x, b.y, ResizeHandle::Nw),
                (b.x + b.w, b.y, ResizeHandle::Ne),
                (b.x, b.y + b.h, ResizeHandle::Sw),
                (b.x + b.w, b.y + b.h, ResizeHandle::Se),
            ];
            for (cx, cy, handle) in corners {
                let dx = p.x - cx;
                let dy = p.y - cy;
                if dx * dx + dy * dy <= r2 {
                    return Some((obj.id, handle));
                }
            }

            // Edge handles (midpoints of edges).
            let edge_r2 = (radius * 1.5) * (radius * 1.5);
            let edges = [
                (b.x + b.w / 2.0, b.y, ResizeHandle::N),
                (b.x + b.w / 2.0, b.y + b.h, ResizeHandle::S),
                (b.x + b.w, b.y + b.h / 2.0, ResizeHandle::E),
                (b.x, b.y + b.h / 2.0, ResizeHandle::W),
            ];
            for (cx, cy, handle) in edges {
                let dx = p.x - cx;
                let dy = p.y - cy;
                if dx * dx + dy * dy <= edge_r2 {
                    return Some((obj.id, handle));
                }
            }
        }
        None
    }

    pub fn resize_selected_from_handle(&mut self, handle: ResizeHandle, dx: f32, dy: f32) {
        for obj in &mut self.objects {
            if !self.selected_ids.contains(&obj.id) {
                continue;
            }

            let old = obj.bbox;
            let mut nx = old.x;
            let mut ny = old.y;
            let mut nw = old.w;
            let mut nh = old.h;

            match handle {
                ResizeHandle::Nw => {
                    nx += dx;
                    ny += dy;
                    nw -= dx;
                    nh -= dy;
                }
                ResizeHandle::Ne => {
                    ny += dy;
                    nw += dx;
                    nh -= dy;
                }
                ResizeHandle::Sw => {
                    nx += dx;
                    nw -= dx;
                    nh += dy;
                }
                ResizeHandle::Se => {
                    nw += dx;
                    nh += dy;
                }
                ResizeHandle::N => {
                    ny += dy;
                    nh -= dy;
                }
                ResizeHandle::S => {
                    nh += dy;
                }
                ResizeHandle::E => {
                    nw += dx;
                }
                ResizeHandle::W => {
                    nx += dx;
                    nw -= dx;
                }
            }

            if nw < 4.0 {
                let diff = 4.0 - nw;
                nw = 4.0;
                if matches!(handle, ResizeHandle::Nw | ResizeHandle::Sw | ResizeHandle::W) {
                    nx -= diff;
                }
            }
            if nh < 4.0 {
                let diff = 4.0 - nh;
                nh = 4.0;
                if matches!(handle, ResizeHandle::Nw | ResizeHandle::Ne | ResizeHandle::N) {
                    ny -= diff;
                }
            }

            let sx = if old.w.abs() < f32::EPSILON { 1.0 } else { nw / old.w };
            let sy = if old.h.abs() < f32::EPSILON { 1.0 } else { nh / old.h };

            for pt in &mut obj.points {
                pt.x = nx + (pt.x - old.x) * sx;
                pt.y = ny + (pt.y - old.y) * sy;
            }

            if obj.points.is_empty() {
                obj.points.push(Point::new(nx, ny));
            }

            if obj.tool_id == "text" {
                let scale = ((sx.abs() + sy.abs()) * 0.5).clamp(0.5, 2.0);
                obj.style.font_size = (obj.style.font_size * scale).clamp(8.0, 128.0);
            }

            obj.bbox = BBox { x: nx, y: ny, w: nw, h: nh };
        }
    }

    pub fn erase_at(&mut self, p: Point, radius: f32) -> bool {
        let mut changed = false;
        let r2 = radius * radius;
        self.objects.retain(|obj| {
            if !obj.bbox.expand(radius).contains(p) {
                return true;
            }

            let mut hit = false;
            for pt in &obj.points {
                let dx = pt.x - p.x;
                let dy = pt.y - p.y;
                if dx * dx + dy * dy <= r2 {
                    hit = true;
                    break;
                }
            }

            if !hit {
                let b = obj.bbox;
                let cx = p.x.clamp(b.x, b.x + b.w);
                let cy = p.y.clamp(b.y, b.y + b.h);
                let dx = cx - p.x;
                let dy = cy - p.y;
                hit = dx * dx + dy * dy <= r2;
            }

            if hit {
                changed = true;
                false
            } else {
                true
            }
        });

        if changed {
            self.selected_ids.retain(|id| self.objects.iter().any(|o| o.id == *id));
            for o in &mut self.objects {
                o.selected = self.selected_ids.contains(&o.id);
            }
        }

        changed
    }

    pub fn set_text(&mut self, id: ObjectId, text: String) -> bool {
        if let Some(obj) = self.objects.iter_mut().find(|o| o.id == id && o.tool_id == "text") {
            obj.text = Some(text.clone());
            let lines: Vec<&str> = text.split('\n').collect();
            let max_cols = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32;
            let line_count = lines.len().max(1) as f32;
            obj.bbox.w = (max_cols * obj.style.font_size * 0.62).max(obj.style.font_size * 0.9);
            obj.bbox.h = (line_count * obj.style.font_size * 1.35).max(obj.style.font_size * 1.2);
            // Clamp cursor to text length.
            let char_count = text.chars().count();
            if self.text_cursor > char_count {
                self.text_cursor = char_count;
            }
            true
        } else {
            false
        }
    }

    pub fn append_text_char(&mut self, id: ObjectId, ch: char) -> bool {
        let mut s = self.objects
            .iter()
            .find(|o| o.id == id && o.tool_id == "text")
            .and_then(|o| o.text.clone())
            .unwrap_or_default();

        // Delete selection first, if any.
        if let Some(anchor) = self.text_selection_anchor.take() {
            let start = anchor.min(self.text_cursor);
            let end = anchor.max(self.text_cursor);
            let chars: Vec<char> = s.chars().collect();
            let start = start.min(chars.len());
            let end = end.min(chars.len());
            s = chars[..start].iter().chain(chars[end..].iter()).collect();
            self.text_cursor = start;
        }

        // Insert at cursor position.
        let chars: Vec<char> = s.chars().collect();
        let pos = self.text_cursor.min(chars.len());
        let mut new_s = String::with_capacity(s.len() + ch.len_utf8());
        new_s.extend(chars[..pos].iter());
        new_s.push(ch);
        new_s.extend(chars[pos..].iter());
        self.text_cursor = pos + 1;
        self.set_text(id, new_s)
    }

    pub fn backspace_text(&mut self, id: ObjectId) -> bool {
        let mut s = self.objects
            .iter()
            .find(|o| o.id == id && o.tool_id == "text")
            .and_then(|o| o.text.clone())
            .unwrap_or_default();

        // Delete selection if any.
        if let Some(anchor) = self.text_selection_anchor.take() {
            let start = anchor.min(self.text_cursor);
            let end = anchor.max(self.text_cursor);
            let chars: Vec<char> = s.chars().collect();
            let start = start.min(chars.len());
            let end = end.min(chars.len());
            s = chars[..start].iter().chain(chars[end..].iter()).collect();
            self.text_cursor = start;
            return self.set_text(id, s);
        }

        // Delete char before cursor.
        if self.text_cursor == 0 {
            return false;
        }
        let chars: Vec<char> = s.chars().collect();
        let pos = self.text_cursor.min(chars.len());
        if pos == 0 { return false; }
        let new_s: String = chars[..pos - 1].iter().chain(chars[pos..].iter()).collect();
        self.text_cursor = pos - 1;
        self.set_text(id, new_s)
    }

    /// Delete the character at (after) the cursor position (Delete key).
    pub fn delete_forward_text(&mut self, id: ObjectId) -> bool {
        let mut s = self.objects
            .iter()
            .find(|o| o.id == id && o.tool_id == "text")
            .and_then(|o| o.text.clone())
            .unwrap_or_default();

        // Delete selection if any.
        if let Some(anchor) = self.text_selection_anchor.take() {
            let start = anchor.min(self.text_cursor);
            let end = anchor.max(self.text_cursor);
            let chars: Vec<char> = s.chars().collect();
            let start = start.min(chars.len());
            let end = end.min(chars.len());
            s = chars[..start].iter().chain(chars[end..].iter()).collect();
            self.text_cursor = start;
            return self.set_text(id, s);
        }

        let chars: Vec<char> = s.chars().collect();
        let pos = self.text_cursor.min(chars.len());
        if pos >= chars.len() { return false; }
        let new_s: String = chars[..pos].iter().chain(chars[pos + 1..].iter()).collect();
        self.set_text(id, new_s)
    }

    /// Move the text cursor left by one character.
    pub fn move_cursor_left(&mut self, id: ObjectId, extend_selection: bool) {
        if extend_selection && self.text_selection_anchor.is_none() {
            self.text_selection_anchor = Some(self.text_cursor);
        } else if !extend_selection {
            // If there's a selection, collapse to the start.
            if let Some(anchor) = self.text_selection_anchor.take() {
                self.text_cursor = anchor.min(self.text_cursor);
                return;
            }
        }
        if self.text_cursor > 0 {
            self.text_cursor -= 1;
        }
    }

    /// Move the text cursor right by one character.
    pub fn move_cursor_right(&mut self, id: ObjectId, extend_selection: bool) {
        let char_count = self.objects
            .iter()
            .find(|o| o.id == id && o.tool_id == "text")
            .and_then(|o| o.text.as_ref())
            .map(|t| t.chars().count())
            .unwrap_or(0);

        if extend_selection && self.text_selection_anchor.is_none() {
            self.text_selection_anchor = Some(self.text_cursor);
        } else if !extend_selection {
            if let Some(anchor) = self.text_selection_anchor.take() {
                self.text_cursor = anchor.max(self.text_cursor);
                return;
            }
        }
        if self.text_cursor < char_count {
            self.text_cursor += 1;
        }
    }

    /// Move the text cursor to the beginning of the text.
    pub fn move_cursor_home(&mut self, _id: ObjectId, extend_selection: bool) {
        if extend_selection && self.text_selection_anchor.is_none() {
            self.text_selection_anchor = Some(self.text_cursor);
        } else if !extend_selection {
            self.text_selection_anchor = None;
        }
        self.text_cursor = 0;
    }

    /// Move the text cursor to the end of the text.
    pub fn move_cursor_end(&mut self, id: ObjectId, extend_selection: bool) {
        let char_count = self.objects
            .iter()
            .find(|o| o.id == id && o.tool_id == "text")
            .and_then(|o| o.text.as_ref())
            .map(|t| t.chars().count())
            .unwrap_or(0);

        if extend_selection && self.text_selection_anchor.is_none() {
            self.text_selection_anchor = Some(self.text_cursor);
        } else if !extend_selection {
            self.text_selection_anchor = None;
        }
        self.text_cursor = char_count;
    }

    /// Select all text in the given text object.
    pub fn select_all_text(&mut self, id: ObjectId) {
        let char_count = self.objects
            .iter()
            .find(|o| o.id == id && o.tool_id == "text")
            .and_then(|o| o.text.as_ref())
            .map(|t| t.chars().count())
            .unwrap_or(0);
        self.text_selection_anchor = Some(0);
        self.text_cursor = char_count;
    }

    /// Get the selected text range (start, end) as char indices, if any.
    pub fn text_selection_range(&self) -> Option<(usize, usize)> {
        self.text_selection_anchor.map(|anchor| {
            let start = anchor.min(self.text_cursor);
            let end = anchor.max(self.text_cursor);
            (start, end)
        })
    }

    /// Set cursor position to a specific char index and clear selection.
    pub fn set_text_cursor(&mut self, pos: usize) {
        self.text_cursor = pos;
        self.text_selection_anchor = None;
    }

    /// Begin a text selection (anchor at pos, cursor at pos).
    pub fn begin_text_selection(&mut self, pos: usize) {
        self.text_selection_anchor = Some(pos);
        self.text_cursor = pos;
    }

    /// Extend a text selection to a new cursor position.
    pub fn extend_text_selection(&mut self, pos: usize) {
        if self.text_selection_anchor.is_none() {
            self.text_selection_anchor = Some(self.text_cursor);
        }
        self.text_cursor = pos;
    }

    pub fn delete_selected(&mut self) {
        if self.selected_ids.is_empty() { return; }
        self.save_undo();
        self.objects.retain(|o| !self.selected_ids.contains(&o.id));
        self.selected_ids.clear();
        self.redo_stack.clear();
    }

    pub fn resize_selected(&mut self, dx: f32, dy: f32) {
        for obj in &mut self.objects {
            if self.selected_ids.contains(&obj.id) {
                obj.bbox.w = (obj.bbox.w + dx).max(4.0);
                obj.bbox.h = (obj.bbox.h + dy).max(4.0);
            }
        }
    }

    pub fn scroll_stroke_width(&mut self, delta: f32) {
        for obj in &mut self.objects {
            if self.selected_ids.contains(&obj.id) {
                obj.style.stroke_width = (obj.style.stroke_width + delta).clamp(1.0, 50.0);
            }
        }
    }

    /// Scale selected objects at a focus point (zoom in/out).
    pub fn scale_selected_at(&mut self, focus: Point, factor: f32) {
        for obj in &mut self.objects {
            if !self.selected_ids.contains(&obj.id) {
                continue;
            }

            // Scale all points relative to the focus.
            for pt in &mut obj.points {
                pt.x = focus.x + (pt.x - focus.x) * factor;
                pt.y = focus.y + (pt.y - focus.y) * factor;
            }

            // Scale and reposition bbox.
            let new_x = focus.x + (obj.bbox.x - focus.x) * factor;
            let new_y = focus.y + (obj.bbox.y - focus.y) * factor;
            obj.bbox.x = new_x;
            obj.bbox.y = new_y;
            obj.bbox.w = (obj.bbox.w * factor).max(4.0);
            obj.bbox.h = (obj.bbox.h * factor).max(4.0);

            // Scale font size for text objects.
            if obj.tool_id == "text" {
                obj.style.font_size = (obj.style.font_size * factor).clamp(8.0, 128.0);
            }
        }
    }

    pub fn undo(&mut self) {
        if let Some(state) = self.undo_stack.pop() {
            self.redo_stack.push(self.objects.clone());
            self.objects = state;
            self.selected_ids.clear();
        }
    }

    pub fn redo(&mut self) {
        if let Some(state) = self.redo_stack.pop() {
            self.undo_stack.push(self.objects.clone());
            self.objects = state;
            self.selected_ids.clear();
        }
    }

    fn save_undo(&mut self) {
        self.undo_stack.push(self.objects.clone());
        if self.undo_stack.len() > 100 {
            self.undo_stack.remove(0);
        }
    }

    pub fn has_selected(&self) -> bool { !self.selected_ids.is_empty() }
    pub fn selected_ids(&self) -> &[ObjectId] { &self.selected_ids }

    pub fn can_undo(&self) -> bool { !self.undo_stack.is_empty() }
    pub fn can_redo(&self) -> bool { !self.redo_stack.is_empty() }
}
