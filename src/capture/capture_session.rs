// File: src/capture/capture_session.rs
//
// Modern capture session controller:
// - multi-monitor overlay
// - UI element detection hierarchy
// - capture history
// - extensible drawing tool canvas

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use image::{DynamicImage, ImageBuffer, Rgba};

use crate::config::CaptureConfig;
use crate::drawing::tool::{DrawCanvas, Point, ResizeHandle, ToolInput};
use crate::drawing::tools;

use super::capture_renderer::{
    CaptureRenderer, RenderContext, ToolbarHit, TOOLBAR_BTN_SIZE, TOOLBAR_PADDING,
    compute_toolbar_layout, toolbar_hit_test, hit_delete_button, sub_toolbar_hit_test,
};
use super::capture_types::{
    CaptureHistory, CaptureHistoryEntry, CaptureSessionPhase, ColorDisplayMode,
    DetectedElement, PixelColor, ScreenRect,
};
use super::element_detect::ElementDetector;
use super::monitor;
use super::overlay::{CaptureOverlay, MouseButton, OverlayEvent};

use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

// ─── Pre-captured virtual desktop screenshot ─────────────────────────

pub struct ScreenCapture {
    pub bgra_data: Vec<u8>,
    pub width: i32,
    pub height: i32,
    pub virtual_x: i32,
    pub virtual_y: i32,
}

impl ScreenCapture {
    pub fn pixel_at(&self, screen_x: i32, screen_y: i32) -> PixelColor {
        let cx = screen_x - self.virtual_x;
        let cy = screen_y - self.virtual_y;
        if cx >= 0 && cx < self.width && cy >= 0 && cy < self.height {
            let i = ((cy as usize) * (self.width as usize) + (cx as usize)) * 4;
            PixelColor {
                r: self.bgra_data[i + 2],
                g: self.bgra_data[i + 1],
                b: self.bgra_data[i],
                a: self.bgra_data[i + 3],
            }
        } else {
            PixelColor::default()
        }
    }

    /// Crop a region and encode as PNG.
    fn crop_to_png(&self, rect: ScreenRect) -> CaptureResult {
        let rect = rect.normalized();
        if rect.w <= 0 || rect.h <= 0 {
            return CaptureResult::Error("empty selection".into());
        }

        let mut rgba = Vec::with_capacity((rect.w as usize) * (rect.h as usize) * 4);
        for dy in 0..rect.h {
            for dx in 0..rect.w {
                let sx = rect.x - self.virtual_x + dx;
                let sy = rect.y - self.virtual_y + dy;
                if sx >= 0 && sx < self.width && sy >= 0 && sy < self.height {
                    let i = ((sy as usize) * (self.width as usize) + (sx as usize)) * 4;
                    rgba.push(self.bgra_data[i + 2]); // R
                    rgba.push(self.bgra_data[i + 1]); // G
                    rgba.push(self.bgra_data[i]);      // B
                    rgba.push(255u8);                   // A
                } else {
                    rgba.extend_from_slice(&[0, 0, 0, 255]);
                }
            }
        }

        let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_vec(rect.w as u32, rect.h as u32, rgba)
            .unwrap_or_else(|| ImageBuffer::new(1, 1));
        encode_png(DynamicImage::ImageRgba8(img))
    }
}

#[derive(Debug, Clone)]
pub enum CaptureRequest {
    FreeRect,
    ActiveWindow,
    FullScreen,
    RepeatLast,
    Delayed(u32),
}

#[derive(Debug)]
pub enum CaptureResult {
    Captured(Vec<u8>),
    /// Text recognition result (OCR or barcode) — should be created as a text sticker.
    TextRecognized(String),
    Cancelled,
    Error(String),
}

/// Edge or corner of the locked capture rect for resize.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockedEdge {
    N, S, E, W, Nw, Ne, Sw, Se,
}

pub struct CaptureSession {
    config: CaptureConfig,
    phase: CaptureSessionPhase,
    overlay: CaptureOverlay,
    detector: ElementDetector,
    renderer: CaptureRenderer,

    canvas: DrawCanvas,
    tools: crate::drawing::tool::ToolRegistry,

    history: CaptureHistory,
    history_index: usize,

    color_mode: ColorDisplayMode,
    cursor_visible: bool,

    locked_rect: Option<ScreenRect>,
    last_rect: Option<ScreenRect>,

    result_rx: Option<mpsc::Receiver<CaptureResult>>,

    screen_capture: Option<ScreenCapture>,
    drag_start: Option<(i32, i32)>,
    cursor_pos: (i32, i32),
    locked_drag_offset: Option<(i32, i32)>,
    select_drag_last: Option<Point>,
    select_resize: Option<(ResizeHandle, Point)>,
    erasing: bool,
    active_text_object: Option<u64>,
    /// Snapshot of `active_text_object` at end of previous `pump()` so we
    /// can toggle overlay topmost on transition (for IME candidate window).
    last_active_text_object: Option<u64>,
    text_drag_start: Option<Point>,
    palette_colors: Vec<u32>,
    palette_drag_index: Option<usize>,
    /// Edge resize state for the locked capture rect: (edge, original_rect, start x, start y).
    locked_edge_resize: Option<(LockedEdge, ScreenRect, i32, i32)>,
    /// Tracks whether Shift is currently held to avoid repeat-toggle storms.
    shift_key_down: bool,
    /// When true, snap the selection to the entire monitor under the cursor
    /// (set when the user scrolls past the topmost element).
    force_monitor_rect: bool,
}

impl CaptureSession {
    pub fn new(config: CaptureConfig) -> Self {
        Self {
            config,
            phase: CaptureSessionPhase::Idle,
            overlay: CaptureOverlay::new(),
            detector: ElementDetector::new(),
            renderer: CaptureRenderer::new(),
            canvas: DrawCanvas::new(),
            tools: tools::default_registry(),
            history: CaptureHistory::new(100),
            history_index: 0,
            color_mode: ColorDisplayMode::Hex,
            cursor_visible: true,
            locked_rect: None,
            last_rect: None,
            result_rx: None,
            screen_capture: None,
            drag_start: None,
            cursor_pos: (0, 0),
            locked_drag_offset: None,
            select_drag_last: None,
            select_resize: None,
            erasing: false,
            active_text_object: None,
            last_active_text_object: None,
            text_drag_start: None,
            palette_colors: vec![
                0xFF0000, 0x00CC00, 0x0066FF, 0xFFCC00, 0xFF6600,
                0xCC00CC, 0x00CCCC, 0xFFFFFF, 0x000000, 0x808080,
                0xFF6666, 0x66CC66, 0x6699FF, 0xFFDD66, 0xFF9966,
                0xDD66DD, 0x66DDDD, 0xCCCCCC, 0x333333, 0x666666,
            ],
            palette_drag_index: None,
            locked_edge_resize: None,
            shift_key_down: false,
            force_monitor_rect: false,
        }
    }

    pub fn start(&mut self, request: CaptureRequest) {
        match request {
            CaptureRequest::Delayed(ms) => {
                let (tx, rx) = mpsc::channel();
                self.result_rx = Some(rx);
                let config = self.config.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(ms as u64));
                    let _ = tx.send(capture_full_screen(&config));
                });
            }
            CaptureRequest::RepeatLast => {
                if let Some(rect) = self.last_rect {
                    let (tx, rx) = mpsc::channel();
                    self.result_rx = Some(rx);
                    let config = self.config.clone();
                    thread::spawn(move || {
                        let _ = tx.send(capture_region(&config, rect));
                    });
                } else {
                    self.start(CaptureRequest::FullScreen);
                }
            }
            CaptureRequest::FullScreen => {
                let (tx, rx) = mpsc::channel();
                self.result_rx = Some(rx);
                let config = self.config.clone();
                thread::spawn(move || {
                    let _ = tx.send(capture_full_screen(&config));
                });
            }
            CaptureRequest::ActiveWindow => {
                // Placeholder behavior: capture screen. Active-window crop can be
                // attached to ElementDetector's currently focused top-level element.
                let (tx, rx) = mpsc::channel();
                self.result_rx = Some(rx);
                let config = self.config.clone();
                thread::spawn(move || {
                    let _ = tx.send(capture_full_screen(&config));
                });
            }
            CaptureRequest::FreeRect => {
                // Reset annotation/text state from any prior session so a new
                // capture starts with a clean canvas (no stale text boxes).
                self.canvas = DrawCanvas::new();
                self.active_text_object = None;
                self.text_drag_start = None;
                self.locked_rect = None;
                self.locked_drag_offset = None;
                self.locked_edge_resize = None;
                self.select_drag_last = None;
                self.select_resize = None;
                self.erasing = false;

                self.screen_capture = capture_virtual_screen();
                self.phase = CaptureSessionPhase::Selecting;
                self.drag_start = None;
                self.shift_key_down = false;
                self.force_monitor_rect = false;
                self.overlay.show();
                self.detector.set_ignore_hwnds(self.overlay.overlay_hwnds());
                self.render_overlay(None, None);
            }
        }
    }

    pub fn poll_result(&mut self) -> Option<CaptureResult> {
        let rx = self.result_rx.as_ref()?;
        match rx.try_recv() {
            Ok(result) => {
                self.result_rx = None;
                if let CaptureResult::Captured(ref data) = result {
                    let rect = self.last_rect.unwrap_or(ScreenRect::new(0, 0, 0, 0));
                    self.push_history(data.clone(), rect, None);
                }
                Some(result)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.result_rx = None;
                Some(CaptureResult::Error("capture thread disconnected".into()))
            }
        }
    }

    pub fn phase(&self) -> CaptureSessionPhase {
        self.phase
    }

    /// The last capture rectangle (screen coordinates), if any.
    pub fn last_rect(&self) -> Option<ScreenRect> {
        self.last_rect
    }

    /// Whether the capture overlay is currently visible on screen.
    pub fn is_overlay_active(&self) -> bool {
        self.overlay.is_active()
    }

    /// Raise the overlay windows above all other topmost windows.
    /// Should be called after sticker z-order reapply.
    pub fn raise_overlay(&self) {
        self.overlay.raise_to_top();
    }

    /// Set sticker/group window HWNDs that should be made hit-test transparent
    /// during element detection, so the detector sees through them to the
    /// desktop windows behind.
    ///
    /// The overlay HWNDs are also included, otherwise UIA/WindowFromPoint will
    /// keep hitting the overlay itself and element capture appears "broken".
    pub fn set_passthrough_hwnds(&mut self, hwnds: Vec<isize>) {
        let mut all = hwnds;
        for hwnd in self.overlay.overlay_hwnds() {
            if !all.contains(&hwnd) {
                all.push(hwnd);
            }
        }
        self.detector.set_passthrough_hwnds(all);
    }

    pub fn cancel(&mut self) {
        self.phase = CaptureSessionPhase::Idle;
        self.overlay.hide();
        self.detector.reset();
        self.locked_rect = None;
        self.drag_start = None;
        self.locked_drag_offset = None;
        self.locked_edge_resize = None;
        self.select_drag_last = None;
        self.select_resize = None;
        self.erasing = false;
        self.active_text_object = None;
        self.text_drag_start = None;
        self.shift_key_down = false;
        self.screen_capture = None;
        self.force_monitor_rect = false;
        // Clear all annotations when cancelling.
        self.canvas = DrawCanvas::new();
    }

    pub fn handle_mouse_move(&mut self, x: i32, y: i32) {
        if self.phase != CaptureSessionPhase::Selecting {
            return;
        }

        self.detector.detect_at(x, y);
        let rect = self.selecting_rect_at(x, y);
        self.render_overlay(rect, Some((x, y)));
    }

    pub fn handle_scroll(&mut self, delta: i32, x: i32, y: i32) {
        if self.phase != CaptureSessionPhase::Selecting {
            return;
        }

        if delta > 0 {
            // Scroll up = parent. If already at the topmost element, snap
            // to the entire monitor under the cursor.
            if !self.detector.select_parent() {
                self.force_monitor_rect = true;
            }
        } else if delta < 0 {
            if self.force_monitor_rect {
                self.force_monitor_rect = false;
            } else {
                self.detector.select_child();
            }
        }

        let rect = self.selecting_rect_at(x, y);
        self.render_overlay(rect, Some((x, y)));
    }

    pub fn lock_current_selection(&mut self) {
        if self.phase != CaptureSessionPhase::Selecting {
            return;
        }

        let (x, y) = self.cursor_pos;
        let rect = self.selecting_rect_at(x, y);
        self.locked_rect = rect;
        self.phase = CaptureSessionPhase::Locked;
        self.render_overlay(rect, None);
    }

    pub fn confirm_locked_capture(&mut self) {
        let Some(rect) = self.locked_rect else { return };
        self.last_rect = Some(rect);

        // Crop from pre-captured screen data.
        let result = if let Some(ref capture) = self.screen_capture {
            capture.crop_to_png(rect)
        } else {
            // Fallback: hide overlay then take a fresh screenshot.
            self.overlay.hide();
            thread::sleep(Duration::from_millis(50));
            capture_region(&self.config, rect)
        };

        let (tx, rx) = mpsc::channel();
        self.result_rx = Some(rx);
        let _ = tx.send(result);

        self.overlay.hide();
        self.screen_capture = None;
        self.drag_start = None;
        self.phase = CaptureSessionPhase::Idle;
    }

    pub fn begin_annotating(&mut self) {
        if self.phase == CaptureSessionPhase::Locked {
            self.phase = CaptureSessionPhase::Annotating;
        }
    }

    pub fn active_rect(&self) -> Option<ScreenRect> {
        self.locked_rect.or_else(|| {
            let (x, y) = self.cursor_pos;
            self.selecting_rect_at(x, y)
        })
    }

    /// Rect to highlight while in the Selecting phase at cursor (x, y).
    /// Falls back to the monitor under the cursor when no element is
    /// detected, or when the user scrolled past the topmost element.
    fn selecting_rect_at(&self, x: i32, y: i32) -> Option<ScreenRect> {
        if self.force_monitor_rect {
            if let Some(mon) = monitor::monitor_at(x, y) {
                return Some(ScreenRect::new(mon.x, mon.y, mon.w, mon.h));
            }
        }
        if let Some(r) = self.detector.current_rect() {
            return Some(r);
        }
        monitor::monitor_at(x, y).map(|mon| ScreenRect::new(mon.x, mon.y, mon.w, mon.h))
    }

    pub fn current_element(&self) -> Option<&DetectedElement> {
        self.detector.current()
    }

    pub fn history_prev(&mut self) -> Option<&CaptureHistoryEntry> {
        if self.history.is_empty() {
            return None;
        }
        if self.history_index > 0 {
            self.history_index -= 1;
        }
        self.history.get(self.history_index)
    }

    pub fn history_next(&mut self) -> Option<&CaptureHistoryEntry> {
        if self.history.is_empty() {
            return None;
        }
        if self.history_index + 1 < self.history.len() {
            self.history_index += 1;
        }
        self.history.get(self.history_index)
    }

    pub fn toggle_color_mode(&mut self) {
        self.color_mode = self.color_mode.toggle();
    }

    pub fn toggle_cursor_visibility(&mut self) {
        self.cursor_visible = !self.cursor_visible;
    }

    pub fn canvas(&self) -> &DrawCanvas {
        &self.canvas
    }

    pub fn canvas_mut(&mut self) -> &mut DrawCanvas {
        &mut self.canvas
    }

    pub fn on_pointer_down(&mut self, x: f32, y: f32) {
        let style = self.canvas.style.clone();
        let action = self.tools.active_mut().handle_input(
            ToolInput::PointerDown { pos: Point::new(x, y), button: crate::drawing::tool::PointerButton::Left },
            &style,
        );
        self.apply_tool_action(action, Some(Point::new(x, y)));
    }

    pub fn on_pointer_move(&mut self, x: f32, y: f32) {
        let style = self.canvas.style.clone();
        let action = self.tools.active_mut().handle_input(
            ToolInput::PointerMove { pos: Point::new(x, y) },
            &style,
        );
        self.apply_tool_action(action, Some(Point::new(x, y)));
    }

    pub fn on_pointer_up(&mut self, x: f32, y: f32) {
        let style = self.canvas.style.clone();
        let action = self.tools.active_mut().handle_input(
            ToolInput::PointerUp { pos: Point::new(x, y), button: crate::drawing::tool::PointerButton::Left },
            &style,
        );
        self.apply_tool_action(action, Some(Point::new(x, y)));
    }

    fn apply_tool_action(&mut self, action: crate::drawing::tool::ToolAction, cursor: Option<Point>) {
        match action {
            crate::drawing::tool::ToolAction::ObjectCreated(obj) => {
                let tool_id = obj.tool_id;
                let id = self.canvas.add_object(obj);
                if tool_id == "text" {
                    self.active_text_object = Some(id);
                    self.canvas.begin_edit();
                    self.update_ime_position(id);
                }
            }
            crate::drawing::tool::ToolAction::Select(_) => {
                // Select at cursor position.
                if let Some(pos) = cursor {
                    self.canvas.select_at(pos);
                }
            }
            crate::drawing::tool::ToolAction::ObjectDeleted(id) => {
                self.canvas.objects.retain(|o| o.id != id);
            }
            _ => {}
        }
    }

    /// Handle a click on a sub-toolbar item.
    fn handle_sub_toolbar_click(&mut self, item_id: &str, rel_x: i32, items: &[crate::drawing::tool::SubToolbarItem]) {
        use crate::drawing::tool::SubToolbarItem as STI;
        // Find the clicked item to determine its type.
        let item = items.iter().find(|it| match it {
            STI::Toggle { id, .. } => *id == item_id,
            STI::Dropdown { id, .. } => *id == item_id,
            STI::Slider { id, .. } => *id == item_id,
            STI::ColorSwatch { id, .. } => *id == item_id,
            STI::Separator => false,
        });
        let Some(item) = item else { return };
        match item {
            STI::Toggle { id, .. } => {
                match *id {
                    "filled" => {
                        self.canvas.style.filled = !self.canvas.style.filled;
                        if self.canvas.style.filled && self.canvas.style.fill_color.is_none() {
                            self.canvas.style.fill_color = Some(self.canvas.style.color);
                        }
                    }
                    "bold" => self.canvas.style.font_bold = !self.canvas.style.font_bold,
                    "italic" => self.canvas.style.font_italic = !self.canvas.style.font_italic,
                    "stroke" => {
                        if self.canvas.style.text_stroke_color.is_some() {
                            self.canvas.style.text_stroke_color = None;
                            self.canvas.style.text_stroke_width = 0.0;
                        } else {
                            self.canvas.style.text_stroke_color = Some(0x000000);
                            self.canvas.style.text_stroke_width = 1.0;
                        }
                    }
                    "shadow" => {
                        if self.canvas.style.text_shadow_color.is_some() {
                            self.canvas.style.text_shadow_color = None;
                            self.canvas.style.text_shadow_range = 0.0;
                        } else {
                            self.canvas.style.text_shadow_color = Some(0x000000);
                            self.canvas.style.text_shadow_range = 3.0;
                        }
                    }
                    _ => {}
                }
                // Apply toggle to selected objects too.
                let sel: Vec<u64> = self.canvas.selected_ids().to_vec();
                let active_text = self.active_text_object;
                for obj in &mut self.canvas.objects {
                    if sel.contains(&obj.id) || Some(obj.id) == active_text {
                        match *id {
                            "filled" => {
                                obj.style.filled = self.canvas.style.filled;
                                if obj.style.filled && obj.style.fill_color.is_none() {
                                    obj.style.fill_color = Some(self.canvas.style.color);
                                }
                            }
                            "bold" => obj.style.font_bold = self.canvas.style.font_bold,
                            "italic" => obj.style.font_italic = self.canvas.style.font_italic,
                            "stroke" => {
                                obj.style.text_stroke_color = self.canvas.style.text_stroke_color;
                                obj.style.text_stroke_width = self.canvas.style.text_stroke_width;
                            }
                            "shadow" => {
                                obj.style.text_shadow_color = self.canvas.style.text_shadow_color;
                                obj.style.text_shadow_range = self.canvas.style.text_shadow_range;
                            }
                            _ => {}
                        }
                    }
                }
            }
            STI::Dropdown { id, options, selected, .. } => {
                // Cycle to next option on click.
                let next = (*selected + 1) % options.len();
                match *id {
                    "arrow_style" => {
                        use crate::drawing::tool::ArrowStyleKind;
                        self.canvas.style.arrow_style = match next {
                            0 => ArrowStyleKind::None,
                            1 => ArrowStyleKind::Sharp,
                            2 => ArrowStyleKind::Open,
                            3 => ArrowStyleKind::Reverse,
                            4 => ArrowStyleKind::Double,
                            5 => ArrowStyleKind::SharpenedTail,
                            _ => ArrowStyleKind::None,
                        };
                    }
                    "line_style" => {
                        use crate::drawing::tool::LineStyleKind;
                        self.canvas.style.line_style = match next {
                            0 => LineStyleKind::Solid,
                            1 => LineStyleKind::Dashed,
                            2 => LineStyleKind::Dotted,
                            _ => LineStyleKind::Solid,
                        };
                    }
                    _ => {}
                }
                // Update selected index in the tool's sub-toolbar state.
                self.tools.active_mut().on_sub_toolbar_change(
                    id,
                    crate::drawing::tool::SubToolbarValue::Index(next),
                );
            }
            STI::Slider { id, min, max, .. } => {
                // Map click position within slider to value.
                let slider_w = 80i32 - 4; // SUB_TOOLBAR_SLIDER_W - padding
                let t = ((rel_x - 2) as f32 / slider_w as f32).clamp(0.0, 1.0);
                let value = min + t * (max - min);
                match *id {
                    "opacity" => self.canvas.style.opacity = value,
                    "font_size" => self.canvas.style.font_size = value.round().max(8.0),
                    "stroke_w" => {
                        self.canvas.style.text_stroke_width = value.max(0.0);
                        // Auto-enable stroke if user is adjusting width.
                        if self.canvas.style.text_stroke_color.is_none() && value > 0.0 {
                            self.canvas.style.text_stroke_color = Some(0x000000);
                        }
                    }
                    _ => {}
                }
                self.tools.active_mut().on_sub_toolbar_change(
                    id,
                    crate::drawing::tool::SubToolbarValue::Float(value),
                );
                // Apply to selected objects + the active (currently editing) text object.
                let sel: Vec<u64> = self.canvas.selected_ids().to_vec();
                let active_text = self.active_text_object;
                for obj in &mut self.canvas.objects {
                    if sel.contains(&obj.id) || Some(obj.id) == active_text {
                        match *id {
                            "opacity" => obj.style.opacity = value,
                            "font_size" => obj.style.font_size = value.round().max(8.0),
                            "stroke_w" => {
                                obj.style.text_stroke_width = self.canvas.style.text_stroke_width;
                                obj.style.text_stroke_color = self.canvas.style.text_stroke_color;
                            }
                            _ => {}
                        }
                    }
                }
            }
            STI::ColorSwatch { id, .. } => {
                match *id {
                    "stroke_c" => {
                        // Cycle stroke color through palette.
                        let cur = self.canvas.style.text_stroke_color.unwrap_or(0x000000);
                        let palette = &self.palette_colors;
                        let pos = palette.iter().position(|c| *c == cur).unwrap_or(usize::MAX);
                        let next = if pos == usize::MAX || palette.is_empty() {
                            0
                        } else {
                            (pos + 1) % palette.len()
                        };
                        let new_color = palette.get(next).copied().unwrap_or(0x000000);
                        self.canvas.style.text_stroke_color = Some(new_color);
                        if self.canvas.style.text_stroke_width <= 0.0 {
                            self.canvas.style.text_stroke_width = 1.0;
                        }
                        // Apply to selected + currently editing text.
                        let sel: Vec<u64> = self.canvas.selected_ids().to_vec();
                        let active_text = self.active_text_object;
                        for obj in &mut self.canvas.objects {
                            if sel.contains(&obj.id) || Some(obj.id) == active_text {
                                obj.style.text_stroke_color = Some(new_color);
                                if obj.style.text_stroke_width <= 0.0 {
                                    obj.style.text_stroke_width = 1.0;
                                }
                            }
                        }
                    }
                    _ => {
                        // Set fill color to current drawing color.
                        self.canvas.style.fill_color = Some(self.canvas.style.color);
                    }
                }
            }
            STI::Separator => {}
        }
    }

    /// Capture mouse input on the overlay window at the given position
    /// so that drag events are not lost even if the cursor briefly crosses
    /// a window boundary.
    fn capture_mouse(&self, x: i32, y: i32) {
        if let Some(hwnd) = self.overlay.hwnd_at(x, y) {
            unsafe { windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd); }
        }
    }

    /// Release a previous mouse capture.
    fn release_mouse(&self) {
        unsafe { let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture(); }
    }

    /// Update the overlay cursor based on the current phase and context.
    fn update_cursor(&self, x: i32, y: i32) {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let cursor = match self.phase {
            CaptureSessionPhase::Idle => IDC_ARROW,
            CaptureSessionPhase::Selecting => IDC_CROSS,
            CaptureSessionPhase::Locked => {
                if let Some(rect) = self.locked_rect {
                    // Check if on toolbar
                    if let Some(mon) = monitor::monitor_at(x, y) {
                        let layout = compute_toolbar_layout(rect, mon.x, mon.y, mon.w, mon.h, mon.scale);
                        let hit = toolbar_hit_test(&layout, x - mon.x, y - mon.y, self.tools.len());
                        if hit != ToolbarHit::None {
                            return super::overlay::set_overlay_cursor(IDC_HAND);
                        }
                    }
                    // Check if on locked rect edge for resize
                    let edge = self.hit_locked_rect_edge(x, y);
                    if let Some(edge) = edge {
                        locked_edge_to_cursor(edge)
                    } else if rect.contains(x, y) {
                        IDC_SIZEALL
                    } else {
                        IDC_CROSS
                    }
                } else {
                    IDC_CROSS
                }
            }
            CaptureSessionPhase::Annotating => {
                if let Some(rect) = self.locked_rect {
                    // Check if on toolbar
                    if let Some(mon) = monitor::monitor_at(x, y) {
                        let layout = compute_toolbar_layout(rect, mon.x, mon.y, mon.w, mon.h, mon.scale);
                        let hit = toolbar_hit_test(&layout, x - mon.x, y - mon.y, self.tools.len());
                        if hit != ToolbarHit::None {
                            return super::overlay::set_overlay_cursor(IDC_HAND);
                        }
                    }
                    let fx = x as f32 - rect.x as f32;
                    let fy = y as f32 - rect.y as f32;
                    let p = Point::new(fx, fy);
                    // Check resize handles
                    if let Some((_id, handle)) = self.canvas.hit_selected_resize_handle(p, 8.0) {
                        resize_handle_to_cursor(handle)
                    } else {
                        let tool_id = self.tools.active().id();
                        match tool_id {
                            "select" => {
                                // Show move cursor if hovering over an object
                                if self.canvas.objects.iter().rev().any(|o| o.bbox.expand(4.0).contains(p)) {
                                    IDC_SIZEALL
                                } else {
                                    IDC_ARROW
                                }
                            }
                            "eraser" => IDC_CROSS,
                            "text" => {
                                // Show I-beam but if hovering existing text, show arrow
                                if self.canvas.objects.iter().rev().any(|o| o.tool_id == "text" && o.bbox.expand(4.0).contains(p)) {
                                    IDC_IBEAM
                                } else {
                                    IDC_IBEAM
                                }
                            }
                            _ => {
                                // For non-select tools: if hovering an object bbox (non-handle area),
                                // show move cursor to allow drag-to-move.
                                if self.canvas.objects.iter().rev().any(|o| o.selected && o.bbox.expand(4.0).contains(p)) {
                                    IDC_SIZEALL
                                } else {
                                    IDC_CROSS
                                }
                            }
                        }
                    }
                } else {
                    IDC_CROSS
                }
            }
        };
        super::overlay::set_overlay_cursor(cursor);
    }

    fn render_overlay(&self, selection: Option<ScreenRect>, cursor: Option<(i32, i32)>) {
        if !self.overlay.is_active() {
            return;
        }

        let pixel = cursor.and_then(|(x, y)| {
            self.screen_capture.as_ref().map(|c| c.pixel_at(x, y))
        });
        let show_magnifier = match self.phase {
            CaptureSessionPhase::Annotating => false,
            _ => self.config.show_magnifier,
        };
        let ctx = RenderContext {
            selection,
            cursor,
            pixel,
            color_mode: self.color_mode,
            screen_capture: self.screen_capture.as_ref(),
            phase: self.phase,
            show_magnifier,
            magnifier_size: self.config.magnifier_size,
            cursor_visible: self.cursor_visible,
            canvas: Some(&self.canvas),
            tools: Some(&self.tools),
            active_tool_index: self.tools.active_index(),
            draw_style: Some(&self.canvas.style),
            palette: Some(&self.palette_colors),
            active_text_id: self.active_text_object,
            dpi_scale: 1.0, // per-monitor scale applied in render_to_overlay
        };
        self.renderer.render_to_overlay(&self.overlay, &ctx);
    }

    fn adjust_stroke_width(&mut self, delta: f32) {
        let new_val = (self.canvas.style.stroke_width + delta).clamp(1.0, 50.0);
        self.canvas.style.stroke_width = new_val;
        self.tools.active_mut().set_stroke_width(new_val);
    }

    fn move_palette_color(&mut self, from: usize, to: usize) {
        if from >= self.palette_colors.len() || to >= self.palette_colors.len() || from == to {
            return;
        }
        let color = self.palette_colors.remove(from);
        self.palette_colors.insert(to, color);
    }

    fn push_history(&mut self, image_data: Vec<u8>, rect: ScreenRect, element_info: Option<String>) {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        self.history.push(CaptureHistoryEntry {
            timestamp_ms: ts,
            rect,
            image_data,
            element_info,
        });

        if !self.history.is_empty() {
            self.history_index = self.history.len() - 1;
        }
    }

    /// Poll overlay input events and dispatch them.
    /// Must be called every frame from the main loop while the overlay is active.
    pub fn pump(&mut self) {
        if !self.overlay.is_active() {
            return;
        }

        // Ensure physical-pixel coordinates for GetCursorPos in the overlay wndproc
        // and for element detection calls within the event handlers.
        let old_dpi_ctx = unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        };

        // Pump Win32 messages for overlay windows so the wndproc fires.
        self.overlay.pump_messages();

        let events = self.overlay.poll_events();

        // Batch consecutive MouseMove events to reduce render & detect calls.
        // In Annotating phase we still need every intermediate point for tools
        // like the pen, so we process them inline; in other phases we just
        // collapse to the final cursor position.  This keeps the input
        // pipeline drained quickly even when the slow UI-Automation
        // `detect_at` (50–200 ms per call) would otherwise pile up and make
        // it impossible to start a drag without the cursor first sitting
        // still long enough for detection to catch up.
        //
        // Additionally we set `defer_detect` to true if any MouseDown follows
        // a MouseMove, so that the slow UIA call is skipped this frame and
        // the click can be processed immediately.
        let has_pending_button = events.iter().any(|e| matches!(
            e,
            OverlayEvent::MouseDown { .. } | OverlayEvent::MouseUp { .. }
        ));
        let mut batched_events: Vec<OverlayEvent> = Vec::with_capacity(events.len());
        {
            let mut iter = events.into_iter().peekable();
            while let Some(event) = iter.next() {
                if let OverlayEvent::MouseMove { .. } = &event {
                    if self.phase == CaptureSessionPhase::Annotating {
                        // Peek ahead: if the next event is also a MouseMove, skip rendering for this one.
                        // We still process pointer input but mark it as "batched".
                        let mut last_move = event;
                        while let Some(OverlayEvent::MouseMove { .. }) = iter.peek() {
                            // Process the intermediate move for tool input (pen points)
                            if let OverlayEvent::MouseMove { x, y } = &last_move {
                                let x = *x;
                                let y = *y;
                                self.cursor_pos = (x, y);
                                self.update_cursor(x, y);
                                if let Some(rect) = self.locked_rect {
                                    let fx = x as f32 - rect.x as f32;
                                    let fy = y as f32 - rect.y as f32;
                                    if self.erasing {
                                        let radius = (self.tools.active().stroke_width() * 0.5).max(2.0);
                                        let _ = self.canvas.erase_at(Point::new(fx, fy), radius);
                                    } else if let Some((handle, last)) = self.select_resize {
                                        let dx = fx - last.x;
                                        let dy = fy - last.y;
                                        if dx.abs() > 0.0 || dy.abs() > 0.0 {
                                            self.canvas.resize_selected_from_handle(handle, dx, dy);
                                            self.select_resize = Some((handle, Point::new(fx, fy)));
                                        }
                                    } else if let Some(last) = self.select_drag_last {
                                        let dx = fx - last.x;
                                        let dy = fy - last.y;
                                        if dx.abs() > 0.0 || dy.abs() > 0.0 {
                                            self.canvas.move_selected(dx, dy);
                                            self.select_drag_last = Some(Point::new(fx, fy));
                                        }
                                    } else {
                                        self.on_pointer_move(fx, fy);
                                    }
                                }
                            }
                            last_move = iter.next().unwrap();
                        }
                        batched_events.push(last_move);
                        continue;
                    } else {
                        // Non-annotating phases: collapse a run of MouseMove
                        // events down to just the most recent one so the slow
                        // UIA detect_at on every move can't back up the queue.
                        let mut last_move = event;
                        while let Some(OverlayEvent::MouseMove { .. }) = iter.peek() {
                            last_move = iter.next().unwrap();
                        }
                        batched_events.push(last_move);
                        continue;
                    }
                }
                batched_events.push(event);
            }
        }

        for event in batched_events {
            match event {
                OverlayEvent::MouseMove { x, y } => {
                    self.cursor_pos = (x, y);
                    self.update_cursor(x, y);
                    if self.phase == CaptureSessionPhase::Annotating {
                        if let Some(from_idx) = self.palette_drag_index {
                            if let Some(rect) = self.locked_rect {
                                if let Some(mon) = monitor::monitor_at(x, y) {
                                    let layout = compute_toolbar_layout(rect, mon.x, mon.y, mon.w, mon.h, mon.scale);
                                    let hit = toolbar_hit_test(&layout, x - mon.x, y - mon.y, self.tools.len());
                                    if let ToolbarHit::Color(to_idx) = hit {
                                        if to_idx < self.palette_colors.len() && to_idx != from_idx {
                                            self.move_palette_color(from_idx, to_idx);
                                            self.palette_drag_index = Some(to_idx);
                                            self.canvas.style.color = self.palette_colors[to_idx];
                                        }
                                    }
                                }
                            }
                            self.render_overlay(self.locked_rect, Some((x, y)));
                            continue;
                        }

                        if let Some(rect) = self.locked_rect {
                            let fx = x as f32 - rect.x as f32;
                            let fy = y as f32 - rect.y as f32;

                            if self.erasing {
                                let radius = (self.tools.active().stroke_width() * 0.5).max(2.0);
                                let _ = self.canvas.erase_at(Point::new(fx, fy), radius);
                            } else if let Some((handle, last)) = self.select_resize {
                                let dx = fx - last.x;
                                let dy = fy - last.y;
                                if dx.abs() > 0.0 || dy.abs() > 0.0 {
                                    self.canvas.resize_selected_from_handle(handle, dx, dy);
                                    self.select_resize = Some((handle, Point::new(fx, fy)));
                                }
                            } else if let Some(last) = self.select_drag_last {
                                let dx = fx - last.x;
                                let dy = fy - last.y;
                                if dx.abs() > 0.0 || dy.abs() > 0.0 {
                                    self.canvas.move_selected(dx, dy);
                                    self.select_drag_last = Some(Point::new(fx, fy));
                                }
                            } else if self.text_drag_start.is_some() && self.active_text_object.is_some() {
                                // Text drag: extend selection.
                                if let Some(text_id) = self.active_text_object {
                                    if let Some(obj) = self.canvas.objects.iter().find(|o| o.id == text_id) {
                                        let local_x = fx - obj.points.first().map(|pt| pt.x).unwrap_or(0.0);
                                        let local_y = fy - obj.points.first().map(|pt| pt.y).unwrap_or(0.0);
                                        let char_idx = crate::drawing::tools::hit_test_text_char_index(obj, local_x, local_y);
                                        self.canvas.extend_text_selection(char_idx);
                                    }
                                }
                            } else {
                                self.on_pointer_move(fx, fy);
                            }
                        }
                        self.render_overlay(self.locked_rect, Some((x, y)));
                    } else if let Some(start) = self.drag_start {
                        // Selecting phase: dragging a free-rect.
                        let rect = ScreenRect::new(
                            start.0.min(x), start.1.min(y),
                            (x - start.0).abs(), (y - start.1).abs(),
                        );
                        self.render_overlay(Some(rect), Some((x, y)));
                    } else if let Some(offset) = self.locked_drag_offset {
                        // Locked phase: dragging the locked rect.
                        if let Some(r) = self.locked_rect {
                            self.locked_rect = Some(ScreenRect::new(
                                x - offset.0, y - offset.1, r.w, r.h,
                            ));
                        }
                        self.render_overlay(self.locked_rect, Some((x, y)));
                    } else if self.locked_edge_resize.is_some() {
                        // Locked phase: edge-drag resize the locked rect.
                        self.apply_locked_edge_resize(x, y);
                        self.render_overlay(self.locked_rect, Some((x, y)));
                    } else if self.phase == CaptureSessionPhase::Selecting {
                        // Skip slow UIA detection while the user is mid-drag
                        // — the live drag rect is rendered above and the
                        // detector result would just be discarded.
                        // Also skip if a button event is queued this frame so
                        // the click reaches its handler with zero added
                        // latency.
                        if self.drag_start.is_none() && !has_pending_button {
                            // UIA can take 50-200ms. Capture mouse during the
                            // call so button events won't fall through to
                            // underlying windows while overlay hit-testing is
                            // temporarily transparent.
                            self.capture_mouse(x, y);
                            self.detector.detect_at(x, y);
                            self.release_mouse();
                        }
                        let rect = self.selecting_rect_at(x, y);
                        self.render_overlay(rect, Some((x, y)));
                    } else if self.phase == CaptureSessionPhase::Locked {
                        // Cursor moves after lock — just update crosshair/HUD.
                        self.render_overlay(self.locked_rect, Some((x, y)));
                    }
                }
                OverlayEvent::MouseDown { x, y, button: MouseButton::Left } => {
                    self.cursor_pos = (x, y);
                    self.update_cursor(x, y);
                    if self.phase == CaptureSessionPhase::Annotating {
                        self.capture_mouse(x, y);
                        // Check toolbar hit first.
                        if let Some(rect) = self.locked_rect {
                            let mon = monitor::monitor_at(x, y);
                            if let Some(mon) = mon {
                                let layout = compute_toolbar_layout(rect, mon.x, mon.y, mon.w, mon.h, mon.scale);
                                let local_x = x - mon.x;
                                let local_y = y - mon.y;
                                let hit = toolbar_hit_test(&layout, local_x, local_y, self.tools.len());
                                let scaled_btn = (TOOLBAR_BTN_SIZE as f32 * mon.scale).round() as i32;
                                let scaled_pad = (TOOLBAR_PADDING as f32 * mon.scale).round() as i32;
                                match hit {
                                    ToolbarHit::BrushSize => {
                                        let button_left = layout.x + scaled_pad;
                                        let local_in_btn = local_x - button_left;
                                        let delta = if local_in_btn < scaled_btn / 2 { -1.0 } else { 1.0 };
                                        self.adjust_stroke_width(delta);
                                        self.render_overlay(self.locked_rect, Some((x, y)));
                                        continue;
                                    }
                                    ToolbarHit::Tool(idx) => {
                                        self.tools.set_active(idx);
                                        self.canvas.style.stroke_width = self.tools.active().stroke_width();
                                        self.active_text_object = None;
                                        self.render_overlay(self.locked_rect, Some((x, y)));
                                        continue;
                                    }
                                    ToolbarHit::Undo => {
                                        self.canvas.undo();
                                        self.render_overlay(self.locked_rect, Some((x, y)));
                                        continue;
                                    }
                                    ToolbarHit::Redo => {
                                        self.canvas.redo();
                                        self.render_overlay(self.locked_rect, Some((x, y)));
                                        continue;
                                    }
                                    ToolbarHit::Pin => {
                                        self.pin_as_sticker();
                                        continue;
                                    }
                                    ToolbarHit::Save => {
                                        self.save_to_file();
                                        continue;
                                    }
                                    ToolbarHit::Copy => {
                                        self.copy_image_to_clipboard();
                                        continue;
                                    }
                                    ToolbarHit::Ocr => {
                                        self.perform_ocr();
                                        continue;
                                    }
                                    ToolbarHit::QrCode => {
                                        self.perform_barcode_scan();
                                        continue;
                                    }
                                    ToolbarHit::Delete => {
                                        self.canvas.delete_selected();
                                        self.render_overlay(self.locked_rect, Some((x, y)));
                                        continue;
                                    }
                                    ToolbarHit::Confirm => {
                                        self.copy_image_to_clipboard();
                                        continue;
                                    }
                                    ToolbarHit::Cancel => {
                                        self.cancel();
                                        continue;
                                    }
                                    ToolbarHit::Color(idx) => {
                                        if idx < self.palette_colors.len() {
                                            let new_color = self.palette_colors[idx];
                                            self.canvas.style.color = new_color;
                                            self.palette_drag_index = Some(idx);
                                            // Apply to selected objects + the
                                            // currently editing text object so
                                            // color changes are immediately
                                            // visible while typing.
                                            let sel: Vec<u64> = self.canvas.selected_ids().to_vec();
                                            let active_text = self.active_text_object;
                                            for obj in &mut self.canvas.objects {
                                                if sel.contains(&obj.id) || Some(obj.id) == active_text {
                                                    obj.style.color = new_color;
                                                }
                                            }
                                        }
                                        self.render_overlay(self.locked_rect, Some((x, y)));
                                        continue;
                                    }
                                    ToolbarHit::None => {
                                        // Check sub-toolbar area.
                                        let sub_items = self.tools.active().sub_toolbar();
                                        if !sub_items.is_empty() {
                                            let sub_hit = sub_toolbar_hit_test(&layout, local_x, local_y, &sub_items);
                                            if let ToolbarHit::SubToolbarItem(item_id, rel_x) = sub_hit {
                                                self.handle_sub_toolbar_click(item_id, rel_x, &sub_items);
                                                self.render_overlay(self.locked_rect, Some((x, y)));
                                                continue;
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            let fx = x as f32 - rect.x as f32;
                            let fy = y as f32 - rect.y as f32;

                            // Check delete button on selected objects first.
                            if let Some(del_id) = hit_delete_button(&self.canvas.objects, fx, fy) {
                                self.canvas.begin_edit();
                                self.canvas.objects.retain(|o| o.id != del_id);
                                self.render_overlay(self.locked_rect, Some((x, y)));
                                continue;
                            }

                            let active_tool = self.tools.active().id();

                            // Priority: If clicking on a selected object's resize handle,
                            // temporarily act as selection tool regardless of active tool.
                            let p = Point::new(fx, fy);
                            if let Some((id, handle)) = self.canvas.hit_selected_resize_handle(p, 8.0) {
                                let _ = self.canvas.select_object(id);
                                self.canvas.begin_edit();
                                self.select_resize = Some((handle, p));
                                self.select_drag_last = None;
                            } else if active_tool == "select" {
                                if self.canvas.select_at(p).is_some() {
                                    self.canvas.begin_edit();
                                    self.select_drag_last = Some(p);
                                    self.select_resize = None;
                                    self.active_text_object = self
                                        .canvas
                                        .selected_ids()
                                        .first()
                                        .copied()
                                        .and_then(|id| self.canvas.objects.iter().find(|o| o.id == id && o.tool_id == "text").map(|_| id));
                                } else {
                                    self.select_drag_last = None;
                                    self.select_resize = None;
                                    self.active_text_object = None;
                                }
                            } else if active_tool == "eraser" {
                                self.erasing = true;
                                self.canvas.begin_edit();
                                let radius = (self.tools.active().stroke_width() * 0.5).max(2.0);
                                let _ = self.canvas.erase_at(Point::new(fx, fy), radius);
                            } else if active_tool == "text" {
                                // Text tool: if clicking on an existing text object, edit it
                                // instead of creating a new one.
                                let hit_text = self.canvas.objects.iter().rev()
                                    .find(|o| o.tool_id == "text" && o.bbox.expand(4.0).contains(p))
                                    .map(|o| o.id);
                                if let Some(text_id) = hit_text {
                                    let _ = self.canvas.select_object(text_id);
                                    self.canvas.begin_edit();
                                    self.active_text_object = Some(text_id);
                                    // Position cursor at click point within the text.
                                    if let Some(obj) = self.canvas.objects.iter().find(|o| o.id == text_id) {
                                        let local_x = fx - obj.points.first().map(|pt| pt.x).unwrap_or(0.0);
                                        let local_y = fy - obj.points.first().map(|pt| pt.y).unwrap_or(0.0);
                                        let char_idx = crate::drawing::tools::hit_test_text_char_index(obj, local_x, local_y);
                                        // Set cursor and begin potential drag-selection.
                                        self.canvas.begin_text_selection(char_idx);
                                    }
                                    // Track drag start for text selection.
                                    self.text_drag_start = Some(p);
                                    self.update_ime_position(text_id);
                                } else {
                                    self.on_pointer_down(fx, fy);
                                }
                            } else {
                                // For other tools: if clicking on a selected object's expanded bbox,
                                // initiate drag-to-move instead of dispatching to the tool.
                                let hit_selected = self.canvas.objects.iter().rev()
                                    .find(|o| o.selected && o.bbox.expand(4.0).contains(p))
                                    .map(|o| o.id);
                                if hit_selected.is_some() {
                                    self.canvas.begin_edit();
                                    self.select_drag_last = Some(p);
                                    self.select_resize = None;
                                } else {
                                    self.on_pointer_down(fx, fy);
                                }
                            }
                            self.render_overlay(self.locked_rect, Some((x, y)));
                        }
                    } else if self.phase == CaptureSessionPhase::Locked {
                        // Check toolbar hit first.
                        if let Some(rect) = self.locked_rect {
                            let mon = monitor::monitor_at(x, y);
                            if let Some(mon) = mon {
                                let layout = compute_toolbar_layout(rect, mon.x, mon.y, mon.w, mon.h, mon.scale);
                                let local_x = x - mon.x;
                                let local_y = y - mon.y;
                                let hit = toolbar_hit_test(&layout, local_x, local_y, self.tools.len());
                                let scaled_btn = (TOOLBAR_BTN_SIZE as f32 * mon.scale).round() as i32;
                                let scaled_pad = (TOOLBAR_PADDING as f32 * mon.scale).round() as i32;
                                match hit {
                                    ToolbarHit::BrushSize => {
                                        self.phase = CaptureSessionPhase::Annotating;
                                        let button_left = layout.x + scaled_pad;
                                        let local_in_btn = local_x - button_left;
                                        let delta = if local_in_btn < scaled_btn / 2 { -1.0 } else { 1.0 };
                                        self.adjust_stroke_width(delta);
                                        self.render_overlay(self.locked_rect, Some((x, y)));
                                        continue;
                                    }
                                    ToolbarHit::Tool(idx) => {
                                        // Clicking a tool in locked phase enters annotating.
                                        self.phase = CaptureSessionPhase::Annotating;
                                        self.tools.set_active(idx);
                                        self.canvas.style.stroke_width = self.tools.active().stroke_width();
                                        self.active_text_object = None;
                                        self.render_overlay(self.locked_rect, Some((x, y)));
                                        continue;
                                    }
                                    ToolbarHit::Pin => {
                                        self.pin_as_sticker();
                                        continue;
                                    }
                                    ToolbarHit::Save => {
                                        self.save_to_file();
                                        continue;
                                    }
                                    ToolbarHit::Copy => {
                                        self.copy_image_to_clipboard();
                                        continue;
                                    }
                                    ToolbarHit::Ocr => {
                                        self.perform_ocr();
                                        continue;
                                    }
                                    ToolbarHit::QrCode => {
                                        self.perform_barcode_scan();
                                        continue;
                                    }
                                    ToolbarHit::Delete => {
                                        self.phase = CaptureSessionPhase::Annotating;
                                        self.canvas.delete_selected();
                                        self.render_overlay(self.locked_rect, Some((x, y)));
                                        continue;
                                    }
                                    ToolbarHit::Confirm => {
                                        self.copy_image_to_clipboard();
                                        continue;
                                    }
                                    ToolbarHit::Cancel => {
                                        self.cancel();
                                        continue;
                                    }
                                    ToolbarHit::Color(idx) => {
                                        self.phase = CaptureSessionPhase::Annotating;
                                        if idx < self.palette_colors.len() {
                                            self.canvas.style.color = self.palette_colors[idx];
                                            self.palette_drag_index = Some(idx);
                                        }
                                        self.render_overlay(self.locked_rect, Some((x, y)));
                                        continue;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        // Locked behavior: edge-drag resizes, interior-drag moves, outside starts new selection.
                        self.capture_mouse(x, y);
                        if let Some(edge) = self.hit_locked_rect_edge(x, y) {
                            if let Some(r) = self.locked_rect {
                                self.locked_edge_resize = Some((edge, r, x, y));
                            }
                        } else if let Some(r) = self.locked_rect {
                            let in_rect = x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h;
                            if in_rect {
                                self.locked_drag_offset = Some((x - r.x, y - r.y));
                            }
                            // Clicking outside the locked rect is ignored.
                            // Use right-click to go back to selecting phase to create a new one.
                        }
                    } else if self.phase == CaptureSessionPhase::Selecting {
                        // Don't run UIA detection here — it has already been
                        // performed for this position by the most recent
                        // MouseMove (which is coalesced to the latest one).
                        // Doing it again on click adds 50–200 ms of latency
                        // before the drag actually starts.
                        self.capture_mouse(x, y);
                        self.drag_start = Some((x, y));
                    }
                }
                OverlayEvent::MouseUp { x, y, button: MouseButton::Left } => {
                    self.cursor_pos = (x, y);
                    self.update_cursor(x, y);
                    self.release_mouse();
                    if self.phase == CaptureSessionPhase::Annotating {
                        if self.palette_drag_index.take().is_some() {
                            self.render_overlay(self.locked_rect, Some((x, y)));
                            continue;
                        }
                        if let Some(rect) = self.locked_rect {
                            let fx = x as f32 - rect.x as f32;
                            let fy = y as f32 - rect.y as f32;

                            if self.erasing {
                                let radius = (self.tools.active().stroke_width() * 0.5).max(2.0);
                                let _ = self.canvas.erase_at(Point::new(fx, fy), radius);
                                self.erasing = false;
                            } else if self.text_drag_start.take().is_some() {
                                // Text drag selection completed.
                                // If cursor equals anchor, it was just a click — clear selection.
                                if let Some(anchor) = self.canvas.text_selection_anchor {
                                    if anchor == self.canvas.text_cursor {
                                        self.canvas.text_selection_anchor = None;
                                    }
                                }
                            } else if self.select_drag_last.is_some() || self.select_resize.is_some() {
                                self.select_drag_last = None;
                                self.select_resize = None;
                            } else {
                                self.on_pointer_up(fx, fy);
                                self.active_text_object = self
                                    .canvas
                                    .selected_ids()
                                    .first()
                                    .copied()
                                    .and_then(|id| self.canvas.objects.iter().find(|o| o.id == id && o.tool_id == "text").map(|_| id));
                            }
                            self.render_overlay(self.locked_rect, Some((x, y)));
                        }
                    } else if self.locked_drag_offset.is_some() {
                        // End locked rect drag.
                        self.locked_drag_offset = None;
                    } else if self.locked_edge_resize.is_some() {
                        // End locked rect edge resize.
                        self.apply_locked_edge_resize(x, y);
                        self.locked_edge_resize = None;
                        self.render_overlay(self.locked_rect, Some((x, y)));
                    } else if let Some(start) = self.drag_start.take() {
                        let rect = ScreenRect::new(
                            start.0.min(x), start.1.min(y),
                            (x - start.0).abs(), (y - start.1).abs(),
                        );
                        if rect.w > 5 && rect.h > 5 {
                            self.locked_rect = Some(rect);
                            self.phase = CaptureSessionPhase::Locked;
                            self.render_overlay(Some(rect), Some((x, y)));
                        } else {
                            // Click without meaningful drag → lock auto-detected element.
                            self.detector.detect_at(x, y);
                            self.lock_current_selection();
                        }
                    }
                }
                OverlayEvent::MouseUp { button: MouseButton::Right, .. } => {
                    if self.phase == CaptureSessionPhase::Annotating {
                        // In annotating phase, right click goes back to locked phase.
                        self.phase = CaptureSessionPhase::Locked;
                        self.tools.active_mut().reset();
                        self.select_drag_last = None;
                        self.select_resize = None;
                        self.erasing = false;
                        self.active_text_object = None;
                        self.text_drag_start = None;
                        self.palette_drag_index = None;
                        self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                    } else if self.phase == CaptureSessionPhase::Locked {
                        self.locked_rect = None;
                        self.drag_start = None;
                        self.locked_drag_offset = None;
                        self.select_drag_last = None;
                        self.select_resize = None;
                        self.erasing = false;
                        self.active_text_object = None;
                        self.text_drag_start = None;
                        self.palette_drag_index = None;
                        // Clear annotations when going back to selecting.
                        self.canvas = DrawCanvas::new();
                        self.phase = CaptureSessionPhase::Selecting;
                        self.force_monitor_rect = false;
                        let (x, y) = self.cursor_pos;
                        self.detector.detect_at(x, y);
                        self.render_overlay(self.selecting_rect_at(x, y), Some(self.cursor_pos));
                    } else {
                        self.cancel();
                    }
                }
                OverlayEvent::MouseDown { button: MouseButton::Right, .. } => {
                    // Handled on MouseUp to avoid double-fire.
                }
                OverlayEvent::MouseDown { button: MouseButton::Middle, .. } => {
                    // Middle-click: quick pin as sticker.
                    if self.phase == CaptureSessionPhase::Locked
                        || self.phase == CaptureSessionPhase::Annotating
                    {
                        self.pin_as_sticker();
                        continue;
                    }
                }
                OverlayEvent::MouseUp { button: MouseButton::Middle, .. } => {
                    // Consumed by MouseDown handler above.
                }
                OverlayEvent::Scroll { delta, x, y } => {
                    let ctrl_held = unsafe {
                        windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x11) as u16 & 0x8000 != 0
                    };
                    let shift_held = unsafe {
                        windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x10) as u16 & 0x8000 != 0
                    };

                    if self.phase == CaptureSessionPhase::Annotating {
                        if let Some(rect) = self.locked_rect {
                            if let Some(mon) = monitor::monitor_at(x, y) {
                                let layout = compute_toolbar_layout(rect, mon.x, mon.y, mon.w, mon.h, mon.scale);
                                let hit = toolbar_hit_test(&layout, x - mon.x, y - mon.y, self.tools.len());
                                if matches!(hit, ToolbarHit::BrushSize | ToolbarHit::Tool(_)) {
                                    let delta_val = if delta > 0 { 1.0 } else { -1.0 };
                                    self.adjust_stroke_width(delta_val);
                                    self.render_overlay(self.locked_rect, Some((x, y)));
                                    continue;
                                }
                            }
                        }

                        if ctrl_held {
                            // Ctrl+Scroll: adjust stroke thickness of selected AND current brush size.
                            let delta_val = if delta > 0 { 1.0 } else { -1.0 };
                            self.adjust_stroke_width(delta_val);
                            if self.canvas.has_selected() {
                                self.canvas.scroll_stroke_width(delta_val);
                            }
                        } else if shift_held {
                            // Shift+Scroll: adjust opacity of current style and selected objects.
                            let delta_val = if delta > 0 { 0.05 } else { -0.05 };
                            self.canvas.style.opacity = (self.canvas.style.opacity + delta_val).clamp(0.05, 1.0);
                            if self.canvas.has_selected() {
                                let sel_ids = self.canvas.selected_ids().to_vec();
                                for obj in &mut self.canvas.objects {
                                    if sel_ids.contains(&obj.id) {
                                        obj.style.opacity = (obj.style.opacity + delta_val).clamp(0.05, 1.0);
                                    }
                                }
                            }
                        } else if self.canvas.has_selected() {
                            // Check if selected objects are text — if so, adjust font size.
                            let sel_ids = self.canvas.selected_ids().to_vec();
                            let all_text = sel_ids.iter().all(|id| {
                                self.canvas.objects.iter().any(|o| o.id == *id && o.tool_id == "text")
                            });
                            if all_text && !sel_ids.is_empty() {
                                let delta_val = if delta > 0 { 1.0 } else { -1.0 };
                                for obj in &mut self.canvas.objects {
                                    if sel_ids.contains(&obj.id) {
                                        obj.style.font_size = (obj.style.font_size + delta_val).clamp(8.0, 96.0);
                                        // Recalculate bbox based on text content and new font size.
                                        let text = obj.text.as_deref().unwrap_or("");
                                        let lines: Vec<&str> = text.split('\n').collect();
                                        let max_cols = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32;
                                        let line_count = lines.len().max(1) as f32;
                                        obj.bbox.w = (max_cols * obj.style.font_size * 0.62).max(obj.style.font_size * 0.9);
                                        obj.bbox.h = (line_count * obj.style.font_size * 1.35).max(obj.style.font_size * 1.2);
                                    }
                                }
                            } else {
                                // Normal scroll on selected objects: zoom/scale at focus point.
                                if let Some(rect) = self.locked_rect {
                                    let fx = x as f32 - rect.x as f32;
                                    let fy = y as f32 - rect.y as f32;
                                    let factor = if delta > 0 { 1.08 } else { 1.0 / 1.08 };
                                    self.canvas.scale_selected_at(Point::new(fx, fy), factor);
                                }
                            }
                        } else {
                            // Normal scroll without selection: adjust current brush size.
                            let delta_val = if delta > 0 { 1.0 } else { -1.0 };
                            self.adjust_stroke_width(delta_val);
                        }
                        self.render_overlay(self.locked_rect, Some((x, y)));
                    } else if self.phase == CaptureSessionPhase::Locked {
                        self.resize_locked_at_focus(delta, x, y);
                        self.render_overlay(self.locked_rect, Some((x, y)));
                    } else {
                        self.handle_scroll(delta, x, y);
                    }
                }
                OverlayEvent::KeyDown { vk } => {
                    // Check modifier keys
                    let ctrl = unsafe {
                        windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x11) as u16 & 0x8000 != 0
                    };
                    let shift = unsafe {
                        windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x10) as u16 & 0x8000 != 0
                    };

                    if vk == 0x10 {
                        if !self.shift_key_down {
                            self.shift_key_down = true;
                            if !(self.phase == CaptureSessionPhase::Annotating
                                && self.active_text_object.is_some())
                            {
                                self.toggle_color_mode();
                                self.render_overlay(
                                    self.locked_rect.or(self.detector.current_rect()),
                                    Some(self.cursor_pos),
                                );
                            }
                        }
                        continue;
                    }

                    // Annotating-phase key handling.
                    if self.phase == CaptureSessionPhase::Annotating {
                        if let Some(text_id) = self.active_text_object {
                            match vk {
                                0x08 => {
                                    // Backspace
                                    let _ = self.canvas.backspace_text(text_id);
                                    self.update_ime_position(text_id);
                                    self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                                    continue;
                                }
                                0x2E => {
                                    // Delete key: delete forward
                                    let _ = self.canvas.delete_forward_text(text_id);
                                    self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                                    continue;
                                }
                                0x0D => {
                                    // Enter inserts newline while editing text.
                                    let _ = self.canvas.append_text_char(text_id, '\n');
                                    self.update_ime_position(text_id);
                                    self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                                    continue;
                                }
                                0x25 => {
                                    // Left arrow: move cursor left
                                    self.canvas.move_cursor_left(text_id, shift);
                                    self.update_ime_position(text_id);
                                    self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                                    continue;
                                }
                                0x27 => {
                                    // Right arrow: move cursor right
                                    self.canvas.move_cursor_right(text_id, shift);
                                    self.update_ime_position(text_id);
                                    self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                                    continue;
                                }
                                0x24 => {
                                    // Home: move cursor to beginning
                                    self.canvas.move_cursor_home(text_id, shift);
                                    self.update_ime_position(text_id);
                                    self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                                    continue;
                                }
                                0x23 => {
                                    // End: move cursor to end
                                    self.canvas.move_cursor_end(text_id, shift);
                                    self.update_ime_position(text_id);
                                    self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                                    continue;
                                }
                                0x41 if ctrl => {
                                    // Ctrl+A: select all text
                                    self.canvas.select_all_text(text_id);
                                    self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                                    continue;
                                }
                                0x1B => {
                                    // Exit text editing first.
                                    self.active_text_object = None;
                                    self.text_drag_start = None;
                                    self.canvas.text_selection_anchor = None;
                                    self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                                    continue;
                                }
                                _ => {
                                    // While editing text, consume most key events to prevent
                                    // them from triggering annotating shortcuts (like Delete)
                                    // CharInput will handle the actual character insertion.
                                    if !ctrl {
                                        continue;
                                    }
                                }
                            }
                        }

                        match vk {
                            0x1B => {
                                // ESC in annotating → back to locked.
                                self.phase = CaptureSessionPhase::Locked;
                                self.tools.active_mut().reset();
                                self.select_drag_last = None;
                                self.select_resize = None;
                                self.erasing = false;
                                self.active_text_object = None;
                                self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                            }
                            0x5A if ctrl && shift => {
                                // Ctrl+Shift+Z → redo.
                                self.canvas.redo();
                                self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                            }
                            0x5A if ctrl => {
                                // Ctrl+Z → undo.
                                self.canvas.undo();
                                self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                            }
                            0x59 if ctrl => {
                                // Ctrl+Y → redo.
                                self.canvas.redo();
                                self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                            }
                            0x43 if ctrl => {
                                // Ctrl+C → copy image to clipboard.
                                self.copy_image_to_clipboard();
                            }
                            0x53 if ctrl => {
                                // Ctrl+S → save to file.
                                self.save_to_file();
                            }
                            0x2E => {
                                // Delete → delete selected objects.
                                self.canvas.delete_selected();
                                self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                            }
                            0x0D => {
                                // Enter → confirm capture.
                                self.confirm_locked_capture();
                            }
                            0x46 if !ctrl => {
                                // F → toggle fill mode for shapes.
                                self.canvas.style.filled = !self.canvas.style.filled;
                                // Also toggle fill on selected objects.
                                let sel: Vec<u64> = self.canvas.selected_ids().to_vec();
                                let filled = self.canvas.style.filled;
                                let color = self.canvas.style.color;
                                for obj in &mut self.canvas.objects {
                                    if sel.contains(&obj.id) {
                                        obj.style.filled = filled;
                                        if obj.style.filled && obj.style.fill_color.is_none() {
                                            obj.style.fill_color = Some(color);
                                        }
                                    }
                                }
                                self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                            }
                            _ => {}
                        }
                        continue;
                    }

                    match vk {
                        0x1B => self.cancel(),  // VK_ESCAPE
                        0x0D => {               // VK_RETURN
                            if self.phase == CaptureSessionPhase::Locked {
                                self.confirm_locked_capture();
                            }
                        }
                        // Ctrl+Shift+Z / Ctrl+Z / Ctrl+Y in locked phase (for undo/redo if any annotations)
                        0x5A if ctrl && shift && self.phase == CaptureSessionPhase::Locked => {
                            self.canvas.redo();
                            self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                        }
                        0x5A if ctrl && self.phase == CaptureSessionPhase::Locked => {
                            self.canvas.undo();
                            self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                        }
                        0x59 if ctrl && self.phase == CaptureSessionPhase::Locked => {
                            self.canvas.redo();
                            self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                        }
                        // WASD — move cursor 1 pixel
                        0x57 if !ctrl => self.move_cursor(0, -1),  // W
                        0x41 if !ctrl => self.move_cursor(-1, 0), // A (not Ctrl+A)
                        0x53 if !ctrl => self.move_cursor(0, 1),   // S (not Ctrl+S)
                        0x44 if !ctrl => self.move_cursor(1, 0),   // D
                        // Arrow keys — move locked rect 1 pixel
                        0x25 => self.move_locked_rect(-1, 0), // VK_LEFT
                        0x26 => self.move_locked_rect(0, -1), // VK_UP
                        0x27 => self.move_locked_rect(1, 0),  // VK_RIGHT
                        0x28 => self.move_locked_rect(0, 1),  // VK_DOWN
                        // Ctrl+A — set full-screen selection
                        0x41 if ctrl => self.set_fullscreen_selection(),
                        // Backtick — toggle cursor visibility
                        0xC0 => {
                            self.toggle_cursor_visibility();
                            self.render_overlay(
                                self.locked_rect.or(self.detector.current_rect()),
                                Some(self.cursor_pos),
                            );
                        }
                        // C — copy color to clipboard
                        0x43 if !ctrl => self.copy_color_to_clipboard(),
                        // Ctrl+C — copy captured image to clipboard
                        0x43 if ctrl => self.copy_image_to_clipboard(),
                        // Ctrl+S — save captured image to file
                        0x53 if ctrl => self.save_to_file(),
                        // T — OCR text recognition
                        0x54 if !ctrl && self.phase == CaptureSessionPhase::Locked => {
                            self.perform_ocr();
                        }
                        // Q — QR / barcode scan
                        0x51 if !ctrl && self.phase == CaptureSessionPhase::Locked => {
                            self.perform_barcode_scan();
                        }
                        // R — history region prev/next
                        0x52 => {
                            if shift {
                                if let Some(entry) = self.history_next().cloned() {
                                    self.apply_history_rect(&entry);
                                }
                            } else if let Some(entry) = self.history_prev().cloned() {
                                self.apply_history_rect(&entry);
                            }
                        }
                        // , / . — switch capture history entries
                        0xBC => { // VK_OEM_COMMA
                            if let Some(entry) = self.history_prev().cloned() {
                                self.apply_history_rect(&entry);
                            }
                        }
                        0xBE => { // VK_OEM_PERIOD
                            if let Some(entry) = self.history_next().cloned() {
                                self.apply_history_rect(&entry);
                            }
                        }
                        _ => {}
                    }
                }
                OverlayEvent::KeyUp { vk } => {
                    if vk == 0x10 {
                        self.shift_key_down = false;
                    }
                }
                OverlayEvent::CharInput { ch } => {
                    if self.phase == CaptureSessionPhase::Annotating {
                        if let Some(text_id) = self.active_text_object {
                            if !ch.is_control() {
                                let _ = self.canvas.append_text_char(text_id, ch);
                                self.update_ime_position(text_id);
                                self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                            }
                        }
                    }
                }
            }
        }

        unsafe { SetThreadDpiAwarenessContext(old_dpi_ctx); }

        // ── Toggle overlay topmost on text-edit transitions. ────────
        // While editing text, lower the overlay out of the topmost band
        // so the IME candidate window (owned by TextInputHost / IMM, also
        // topmost) renders on top of the overlay instead of being hidden
        // beneath it.  Restore topmost as soon as text editing ends.
        if self.active_text_object.is_some() != self.last_active_text_object.is_some() {
            self.overlay.set_topmost(self.active_text_object.is_none());
            self.last_active_text_object = self.active_text_object;
        }
    }

    // ─── Locked-state helpers ────────────────────────────────────────

    /// Hit-test the edges/corners of the locked rect. Returns `Some(edge)` if within threshold.
    fn hit_locked_rect_edge(&self, x: i32, y: i32) -> Option<LockedEdge> {
        let r = self.locked_rect?;
        let threshold = 6;
        let on_left   = (x - r.x).abs() <= threshold;
        let on_right  = (x - (r.x + r.w)).abs() <= threshold;
        let on_top    = (y - r.y).abs() <= threshold;
        let on_bottom = (y - (r.y + r.h)).abs() <= threshold;
        let in_h = y >= r.y - threshold && y <= r.y + r.h + threshold;
        let in_w = x >= r.x - threshold && x <= r.x + r.w + threshold;

        if on_top && on_left     { return Some(LockedEdge::Nw); }
        if on_top && on_right    { return Some(LockedEdge::Ne); }
        if on_bottom && on_left  { return Some(LockedEdge::Sw); }
        if on_bottom && on_right { return Some(LockedEdge::Se); }
        if on_top && in_w        { return Some(LockedEdge::N); }
        if on_bottom && in_w     { return Some(LockedEdge::S); }
        if on_left && in_h       { return Some(LockedEdge::W); }
        if on_right && in_h      { return Some(LockedEdge::E); }
        None
    }

    /// Apply edge resize drag to the locked rect.
    fn apply_locked_edge_resize(&mut self, x: i32, y: i32) {
        let Some((edge, orig, sx, sy)) = self.locked_edge_resize else { return };
        let dx = x - sx;
        let dy = y - sy;
        let mut nx = orig.x;
        let mut ny = orig.y;
        let mut nw = orig.w;
        let mut nh = orig.h;
        match edge {
            LockedEdge::N  => { ny += dy; nh -= dy; }
            LockedEdge::S  => { nh += dy; }
            LockedEdge::W  => { nx += dx; nw -= dx; }
            LockedEdge::E  => { nw += dx; }
            LockedEdge::Nw => { nx += dx; nw -= dx; ny += dy; nh -= dy; }
            LockedEdge::Ne => { nw += dx; ny += dy; nh -= dy; }
            LockedEdge::Sw => { nx += dx; nw -= dx; nh += dy; }
            LockedEdge::Se => { nw += dx; nh += dy; }
        }
        if nw < 4 { let d = 4 - nw; nw = 4; if matches!(edge, LockedEdge::W | LockedEdge::Nw | LockedEdge::Sw) { nx -= d; } }
        if nh < 4 { let d = 4 - nh; nh = 4; if matches!(edge, LockedEdge::N | LockedEdge::Nw | LockedEdge::Ne) { ny -= d; } }
        self.locked_rect = Some(ScreenRect::new(nx, ny, nw, nh));
    }

    fn resize_locked_at_focus(&mut self, delta: i32, focus_x: i32, focus_y: i32) {
        let Some(r) = self.locked_rect else { return };
        let factor = if delta > 0 { 1.05 } else { 1.0 / 1.05 };
        let new_w = ((r.w as f64) * factor).round() as i32;
        let new_h = ((r.h as f64) * factor).round() as i32;
        if new_w < 4 || new_h < 4 { return; }
        // Keep focus point at same relative position in rect.
        let fx = (focus_x - r.x) as f64 / r.w.max(1) as f64;
        let fy = (focus_y - r.y) as f64 / r.h.max(1) as f64;
        let new_x = focus_x - (new_w as f64 * fx) as i32;
        let new_y = focus_y - (new_h as f64 * fy) as i32;
        self.locked_rect = Some(ScreenRect::new(new_x, new_y, new_w, new_h));
    }

    fn move_locked_rect(&mut self, dx: i32, dy: i32) {
        if let Some(ref mut r) = self.locked_rect {
            r.x += dx;
            r.y += dy;
            let cursor = self.cursor_pos;
            self.render_overlay(self.locked_rect, Some(cursor));
        }
    }

    fn move_cursor(&mut self, dx: i32, dy: i32) {
        let (cx, cy) = self.cursor_pos;
        let nx = cx + dx;
        let ny = cy + dy;
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetCursorPos(nx, ny);
        }
        self.cursor_pos = (nx, ny);
        self.render_overlay(
            self.locked_rect.or(self.detector.current_rect()),
            Some((nx, ny)),
        );
    }

    /// Refresh cached cursor position from the system cursor.
    fn sync_cursor_pos(&mut self) {
        let mut pt = windows::Win32::Foundation::POINT::default();
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
        }
        self.cursor_pos = (pt.x, pt.y);
    }

    fn set_fullscreen_selection(&mut self) {
        // Use live cursor position in case cross-monitor movement happened
        // without a queued MouseMove reaching this session yet.
        self.sync_cursor_pos();
        // Find the monitor containing the cursor and set selection to its bounds.
        let (cx, cy) = self.cursor_pos;
        if let Some(mon) = monitor::monitor_at(cx, cy) {
            let rect = ScreenRect::new(mon.x, mon.y, mon.w, mon.h);
            self.locked_rect = Some(rect);
            self.phase = CaptureSessionPhase::Locked;
            self.render_overlay(Some(rect), Some(self.cursor_pos));
        }
    }

    fn copy_color_to_clipboard(&self) {
        let (cx, cy) = self.cursor_pos;
        let pixel = self.screen_capture.as_ref().map(|c| c.pixel_at(cx, cy))
            .unwrap_or_default();
        let text = pixel.format(self.color_mode);
        copy_text_to_clipboard(&text);
    }

    /// Update the IME composition window position to near the active text object's caret.
    fn update_ime_position(&self, text_id: u64) {
        if let Some(obj) = self.canvas.objects.iter().find(|o| o.id == text_id && o.tool_id == "text") {
            if let Some(rect) = self.locked_rect {
                let (cx, cy, _) = crate::drawing::tools::cursor_x_for_char_index(obj, self.canvas.text_cursor);
                let origin_x = obj.points.first().map(|p| p.x).unwrap_or(0.0);
                let origin_y = obj.points.first().map(|p| p.y).unwrap_or(0.0);
                let caret_x = rect.x + (origin_x + cx) as i32;
                let caret_y = rect.y + (origin_y + cy) as i32 + obj.style.font_size as i32;
                // Find which monitor contains this point and convert to monitor-local coords.
                if let Some(mon) = monitor::monitor_at(caret_x, caret_y) {
                    super::overlay::set_ime_caret_position(caret_x - mon.x, caret_y - mon.y);
                }
            }
        }
    }

    fn copy_image_to_clipboard(&mut self) {
        let Some(rect) = self.locked_rect else { return };
        let Some(ref capture) = self.screen_capture else { return };
        let rect = rect.normalized();
        if rect.w <= 0 || rect.h <= 0 { return; }

        if self.canvas.objects.is_empty() {
            copy_bgra_to_clipboard(capture, rect);
        } else {
            // Composite annotations onto the cropped image.
            if let Some(data) = self.composite_capture_with_annotations(rect) {
                copy_png_to_clipboard(&data, rect.w, rect.h);
            } else {
                copy_bgra_to_clipboard(capture, rect);
            }
        }

        self.overlay.hide();
        self.screen_capture = None;
        self.drag_start = None;
        self.phase = CaptureSessionPhase::Idle;
    }

    /// Run OCR on the selected region and emit result as a text sticker.
    fn perform_ocr(&mut self) {
        let Some(rect) = self.locked_rect else { return };
        let Some(ref capture) = self.screen_capture else { return };

        match super::recognition::recognize_text(capture, rect) {
            Ok(text) if !text.is_empty() => {
                // Also copy to clipboard for convenience.
                copy_text_to_clipboard(&text);
                // Emit as text sticker via capture result channel.
                let (tx, rx) = mpsc::channel();
                self.result_rx = Some(rx);
                let _ = tx.send(CaptureResult::TextRecognized(text));
                self.last_rect = Some(rect);
                self.overlay.hide();
                self.screen_capture = None;
                self.drag_start = None;
                self.phase = CaptureSessionPhase::Idle;
            }
            Ok(_) => {
                // Empty result – nothing found.
            }
            Err(_e) => {
                // OCR failed – silently ignore.
            }
        }
    }

    /// Scan the selected region for QR/barcodes and emit result as a text sticker.
    fn perform_barcode_scan(&mut self) {
        let Some(rect) = self.locked_rect else { return };
        let Some(ref capture) = self.screen_capture else { return };

        match super::recognition::decode_barcodes(capture, rect) {
            Ok(results) if !results.is_empty() => {
                let text = results.join("\n");
                // Also copy to clipboard for convenience.
                copy_text_to_clipboard(&text);
                // Emit as text sticker via capture result channel.
                let (tx, rx) = mpsc::channel();
                self.result_rx = Some(rx);
                let _ = tx.send(CaptureResult::TextRecognized(text));
                self.last_rect = Some(rect);
                self.overlay.hide();
                self.screen_capture = None;
                self.drag_start = None;
                self.phase = CaptureSessionPhase::Idle;
            }
            Ok(_) => {
                // No barcode found.
            }
            Err(_e) => {
                // Decode failed – silently ignore.
            }
        }
    }

    fn save_to_file(&mut self) {
        let Some(rect) = self.locked_rect else { return };
        let Some(ref capture) = self.screen_capture else { return };

        let result = if self.canvas.objects.is_empty() {
            capture.crop_to_png(rect)
        } else {
            // Composite annotations onto the capture.
            match self.composite_capture_with_annotations(rect.normalized()) {
                Some(rgba_data) => {
                    let nr = rect.normalized();
                    let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_vec(
                        nr.w as u32, nr.h as u32, rgba_data,
                    ).unwrap_or_else(|| ImageBuffer::new(1, 1));
                    encode_png(DynamicImage::ImageRgba8(img))
                }
                None => capture.crop_to_png(rect),
            }
        };

        if let CaptureResult::Captured(data) = result {
            self.overlay.hide();

            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let default_name = format!("WonderPin_{ts}.png");

            if let Some(path) = show_save_file_dialog(&default_name) {
                let _ = std::fs::write(&path, &data);
            } else {
                self.overlay.show();
                self.overlay.raise_to_top();
                self.render_overlay(self.locked_rect, Some(self.cursor_pos));
                return;
            }
        }
        self.overlay.hide();
        self.screen_capture = None;
        self.drag_start = None;
        self.phase = CaptureSessionPhase::Idle;
    }

    fn pin_as_sticker(&mut self) {
        let Some(rect) = self.locked_rect else { return };

        let result = if self.canvas.objects.is_empty() {
            if let Some(ref capture) = self.screen_capture {
                capture.crop_to_png(rect)
            } else {
                return;
            }
        } else {
            // Composite annotations onto the capture for the sticker.
            match self.composite_capture_with_annotations(rect.normalized()) {
                Some(rgba_data) => {
                    let nr = rect.normalized();
                    let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_vec(
                        nr.w as u32, nr.h as u32, rgba_data,
                    ).unwrap_or_else(|| ImageBuffer::new(1, 1));
                    encode_png(DynamicImage::ImageRgba8(img))
                }
                None => {
                    if let Some(ref capture) = self.screen_capture {
                        capture.crop_to_png(rect)
                    } else {
                        return;
                    }
                }
            }
        };

        let (tx, rx) = mpsc::channel();
        self.result_rx = Some(rx);
        let _ = tx.send(result);

        self.last_rect = Some(rect);
        self.overlay.hide();
        self.screen_capture = None;
        self.drag_start = None;
        self.phase = CaptureSessionPhase::Idle;
    }

    /// Composite annotations onto the cropped screen capture, returning RGBA pixel data.
    fn composite_capture_with_annotations(&self, rect: ScreenRect) -> Option<Vec<u8>> {
        let capture = self.screen_capture.as_ref()?;
        let rect = rect.normalized();
        if rect.w <= 0 || rect.h <= 0 { return None; }

        let w = rect.w as u32;
        let h = rect.h as u32;
        let mut pixmap = tiny_skia::Pixmap::new(w, h)?;

        // Blit cropped screen capture (BGRA → premultiplied RGBA).
        {
            let data = pixmap.data_mut();
            for dy in 0..rect.h {
                for dx in 0..rect.w {
                    let sx = rect.x - capture.virtual_x + dx;
                    let sy = rect.y - capture.virtual_y + dy;
                    let dst_idx = ((dy as usize) * (rect.w as usize) + (dx as usize)) * 4;
                    if sx >= 0 && sx < capture.width && sy >= 0 && sy < capture.height {
                        let src_idx = ((sy as usize) * (capture.width as usize) + (sx as usize)) * 4;
                        // BGRA → RGBA premultiplied
                        let b = capture.bgra_data[src_idx];
                        let g = capture.bgra_data[src_idx + 1];
                        let r = capture.bgra_data[src_idx + 2];
                        let a = 255u8;
                        data[dst_idx]     = r;
                        data[dst_idx + 1] = g;
                        data[dst_idx + 2] = b;
                        data[dst_idx + 3] = a;
                    }
                }
            }
        }

        // Render all annotation objects onto the pixmap.
        let offset = (0.0f32, 0.0f32); // Objects are already in rect-local coordinates.
        for obj in &self.canvas.objects {
            self.renderer.render_draw_object(obj, &self.tools, &mut pixmap, offset);
        }

        Some(pixmap.data().to_vec())
    }

    fn apply_history_rect(&mut self, entry: &CaptureHistoryEntry) {
        self.locked_rect = Some(entry.rect);
        self.phase = CaptureSessionPhase::Locked;
        self.render_overlay(Some(entry.rect), Some(self.cursor_pos));
    }
}

fn capture_virtual_screen() -> Option<ScreenCapture> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Graphics::Gdi::{
            BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
            GetDC, GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
            BI_RGB, DIB_RGB_COLORS, SRCCOPY,
        };
        use windows::Win32::UI::HiDpi::{
            SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
            SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        };

        unsafe {
            // Use Per-Monitor V2 DPI awareness so that GetSystemMetrics returns
            // physical pixel dimensions, matching the overlay window coordinates.
            let old_dpi_ctx =
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);

            if vw <= 0 || vh <= 0 {
                SetThreadDpiAwarenessContext(old_dpi_ctx);
                return None;
            }

            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmp = CreateCompatibleBitmap(screen_dc, vw, vh);
            let old = SelectObject(mem_dc, bmp.into());

            let _ = BitBlt(mem_dc, 0, 0, vw, vh, Some(screen_dc), vx, vy, SRCCOPY);

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: vw,
                biHeight: -vh, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };

            let mut bgra = vec![0u8; (vw as usize) * (vh as usize) * 4];
            let _ = GetDIBits(
                mem_dc,
                bmp,
                0,
                vh as u32,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );

            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            SetThreadDpiAwarenessContext(old_dpi_ctx);

            Some(ScreenCapture {
                bgra_data: bgra,
                width: vw,
                height: vh,
                virtual_x: vx,
                virtual_y: vy,
            })
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Map a locked rect edge to the appropriate directional resize cursor.
fn locked_edge_to_cursor(edge: LockedEdge) -> windows::core::PCWSTR {
    use windows::Win32::UI::WindowsAndMessaging::*;
    match edge {
        LockedEdge::N | LockedEdge::S => IDC_SIZENS,
        LockedEdge::E | LockedEdge::W => IDC_SIZEWE,
        LockedEdge::Nw | LockedEdge::Se => IDC_SIZENWSE,
        LockedEdge::Ne | LockedEdge::Sw => IDC_SIZENESW,
    }
}

/// Map a resize handle to the appropriate directional resize cursor.
fn resize_handle_to_cursor(handle: ResizeHandle) -> windows::core::PCWSTR {
    use windows::Win32::UI::WindowsAndMessaging::*;
    match handle {
        ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
        ResizeHandle::E | ResizeHandle::W => IDC_SIZEWE,
        ResizeHandle::Nw | ResizeHandle::Se => IDC_SIZENWSE,
        ResizeHandle::Ne | ResizeHandle::Sw => IDC_SIZENESW,
    }
}

fn capture_full_screen(_config: &CaptureConfig) -> CaptureResult {
    let img = screenshot_image();
    encode_png(img)
}

fn capture_region(_config: &CaptureConfig, rect: ScreenRect) -> CaptureResult {
    let full = screenshot_image();

    if rect.w <= 0 || rect.h <= 0 {
        return encode_png(full);
    }

    let x = rect.x.max(0) as u32;
    let y = rect.y.max(0) as u32;
    let w = rect.w.max(1) as u32;
    let h = rect.h.max(1) as u32;

    let bounded_w = w.min(full.width().saturating_sub(x));
    let bounded_h = h.min(full.height().saturating_sub(y));

    let cropped = full.crop_imm(x, y, bounded_w.max(1), bounded_h.max(1));
    encode_png(cropped)
}

fn screenshot_image() -> DynamicImage {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Graphics::Gdi::{
            BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
            GetDC, GetDIBits, GetDeviceCaps, ReleaseDC, SelectObject, BITMAPINFO,
            BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HORZRES, SRCCOPY, VERTRES,
        };
        use windows::Win32::UI::HiDpi::{
            SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };

        unsafe {
            // Use Per-Monitor V2 DPI awareness so GetDeviceCaps returns physical pixels.
            let old_dpi_ctx = SetThreadDpiAwarenessContext(
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );

            let screen_dc = GetDC(None);
            let w = GetDeviceCaps(Some(screen_dc), HORZRES);
            let h = GetDeviceCaps(Some(screen_dc), VERTRES);

            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, bmp.into());

            let _ = BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), 0, 0, SRCCOPY);

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };

            let mut bgra = vec![0u8; (w * h * 4) as usize];
            let _ = GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );

            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            SetThreadDpiAwarenessContext(old_dpi_ctx);

            // Convert BGRA -> RGBA
            let mut rgba = vec![0u8; bgra.len()];
            for i in (0..bgra.len()).step_by(4) {
                rgba[i] = bgra[i + 2];
                rgba[i + 1] = bgra[i + 1];
                rgba[i + 2] = bgra[i];
                rgba[i + 3] = bgra[i + 3];
            }

            let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_vec(w as u32, h as u32, rgba)
                .unwrap_or_else(|| ImageBuffer::<Rgba<u8>, Vec<u8>>::new(1, 1));
            DynamicImage::ImageRgba8(img)
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        DynamicImage::ImageRgba8(ImageBuffer::<Rgba<u8>, Vec<u8>>::new(1, 1))
    }
}

fn encode_png(img: DynamicImage) -> CaptureResult {
    let mut out = Vec::<u8>::new();
    let mut cursor = std::io::Cursor::new(&mut out);

    if let Err(e) = img.write_to(&mut cursor, image::ImageFormat::Png) {
        return CaptureResult::Error(format!("png encode failed: {e}"));
    }

    CaptureResult::Captured(out)
}

fn copy_text_to_clipboard(text: &str) {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
        use windows::Win32::System::Ole::CF_UNICODETEXT;

        unsafe {
            if !OpenClipboard(None).is_ok() {
                return;
            }
            let _ = EmptyClipboard();

            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let byte_len = wide.len() * 2;

            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
                let ptr = GlobalLock(hmem);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr as *mut u16, wide.len());
                    let _ = GlobalUnlock(hmem);
                }
                let _ = SetClipboardData(
                    CF_UNICODETEXT.0 as u32,
                    Some(windows::Win32::Foundation::HANDLE(hmem.0)),
                );
            }
            let _ = CloseClipboard();
        }
    }
}

/// Copy a rectangular region from the screen capture as a CF_DIB bitmap to the clipboard.
fn copy_bgra_to_clipboard(capture: &ScreenCapture, rect: ScreenRect) {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Graphics::Gdi::BITMAPINFOHEADER;
        use windows::Win32::Graphics::Gdi::BI_RGB;
        use windows::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
        use windows::Win32::System::Ole::CF_DIB;

        let w = rect.w as usize;
        let h = rect.h as usize;
        if w == 0 || h == 0 { return; }

        let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
        let pixel_size = w * h * 4;
        let total_size = header_size + pixel_size;

        unsafe {
            if !OpenClipboard(None).is_ok() { return; }
            let _ = EmptyClipboard();

            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, total_size) {
                let ptr = GlobalLock(hmem);
                if !ptr.is_null() {
                    // Write BITMAPINFOHEADER (bottom-up DIB).
                    let header = BITMAPINFOHEADER {
                        biSize: header_size as u32,
                        biWidth: w as i32,
                        biHeight: h as i32, // positive = bottom-up
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    };
                    std::ptr::copy_nonoverlapping(
                        &header as *const _ as *const u8,
                        ptr as *mut u8,
                        header_size,
                    );

                    // Write pixel data (bottom-up, BGRA).
                    let pixel_ptr = (ptr as *mut u8).add(header_size);
                    let src = &capture.bgra_data;
                    let src_stride = capture.width as usize * 4;
                    let cap_ox = rect.x - capture.virtual_x;
                    let cap_oy = rect.y - capture.virtual_y;

                    for row in 0..h {
                        // Bottom-up: row 0 in DIB = bottom row of image.
                        let src_y = cap_oy + (h - 1 - row) as i32;
                        let dst_offset = row * w * 4;
                        for col in 0..w {
                            let src_x = cap_ox + col as i32;
                            if src_x >= 0 && src_x < capture.width
                                && src_y >= 0 && src_y < capture.height
                            {
                                let si = src_y as usize * src_stride + src_x as usize * 4;
                                let di = dst_offset + col * 4;
                                // BGRA stays BGRA for CF_DIB.
                                std::ptr::copy_nonoverlapping(
                                    src.as_ptr().add(si),
                                    pixel_ptr.add(di),
                                    4,
                                );
                            }
                        }
                    }

                    let _ = GlobalUnlock(hmem);
                }
                let _ = SetClipboardData(
                    CF_DIB.0 as u32,
                    Some(windows::Win32::Foundation::HANDLE(hmem.0)),
                );
            }
            let _ = CloseClipboard();
        }
    }
}

/// Copy RGBA pixel data to clipboard as CF_DIB for annotated captures.
fn copy_png_to_clipboard(rgba: &[u8], w: i32, h: i32) {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
        use windows::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
        use windows::Win32::System::Ole::CF_DIB;

        let wu = w as usize;
        let hu = h as usize;
        if wu == 0 || hu == 0 { return; }

        let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
        let pixel_size = wu * hu * 4;
        let total_size = header_size + pixel_size;

        unsafe {
            if !OpenClipboard(None).is_ok() { return; }
            let _ = EmptyClipboard();

            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, total_size) {
                let ptr = GlobalLock(hmem);
                if !ptr.is_null() {
                    let header = BITMAPINFOHEADER {
                        biSize: header_size as u32,
                        biWidth: w,
                        biHeight: h, // positive = bottom-up
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    };
                    std::ptr::copy_nonoverlapping(
                        &header as *const _ as *const u8,
                        ptr as *mut u8,
                        header_size,
                    );

                    // Write pixel data (bottom-up, RGBA → BGRA).
                    let pixel_ptr = (ptr as *mut u8).add(header_size);
                    for row in 0..hu {
                        let src_y = hu - 1 - row; // bottom-up
                        for col in 0..wu {
                            let si = (src_y * wu + col) * 4;
                            let di = (row * wu + col) * 4;
                            // RGBA → BGRA
                            *pixel_ptr.add(di)     = rgba[si + 2]; // B
                            *pixel_ptr.add(di + 1) = rgba[si + 1]; // G
                            *pixel_ptr.add(di + 2) = rgba[si];     // R
                            *pixel_ptr.add(di + 3) = rgba[si + 3]; // A
                        }
                    }

                    let _ = GlobalUnlock(hmem);
                }
                let _ = SetClipboardData(
                    CF_DIB.0 as u32,
                    Some(windows::Win32::Foundation::HANDLE(hmem.0)),
                );
            }
            let _ = CloseClipboard();
        }
    }
}

/// Show a Windows file save dialog and return the selected path, or None if cancelled.
fn show_save_file_dialog(default_name: &str) -> Option<std::path::PathBuf> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
        use windows::Win32::UI::Shell::{
            FileSaveDialog, IFileSaveDialog,
            SIGDN_FILESYSPATH,
        };
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize,
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
        };
        use windows::core::PCWSTR;

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

            let dialog: IFileSaveDialog = match CoCreateInstance(
                &FileSaveDialog,
                None,
                CLSCTX_INPROC_SERVER,
            ) {
                Ok(d) => d,
                Err(_) => {
                    CoUninitialize();
                    return None;
                }
            };

            // Set file type filter: PNG files.
            let png_name: Vec<u16> = "PNG Image (*.png)\0".encode_utf16().collect();
            let png_ext: Vec<u16> = "*.png\0".encode_utf16().collect();
            let all_name: Vec<u16> = "All Files (*.*)\0".encode_utf16().collect();
            let all_ext: Vec<u16> = "*.*\0".encode_utf16().collect();
            let filters = [
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(png_name.as_ptr()),
                    pszSpec: PCWSTR(png_ext.as_ptr()),
                },
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(all_name.as_ptr()),
                    pszSpec: PCWSTR(all_ext.as_ptr()),
                },
            ];
            let _ = dialog.SetFileTypes(&filters);
            let _ = dialog.SetFileTypeIndex(1);
            let _ = dialog.SetDefaultExtension(&windows::core::HSTRING::from("png"));

            // Set default file name.
            let hname = windows::core::HSTRING::from(default_name);
            let _ = dialog.SetFileName(&hname);

            // Set default folder to Pictures.
            if let Some(pic_dir) = dirs::picture_dir() {
                use windows::Win32::UI::Shell::{SHCreateItemFromParsingName, IShellItem};
                let wide_path: Vec<u16> = pic_dir.to_string_lossy()
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let item: Result<IShellItem, _> = SHCreateItemFromParsingName(
                    PCWSTR(wide_path.as_ptr()),
                    None,
                );
                if let Ok(item) = item {
                    let _ = dialog.SetDefaultFolder(&item);
                }
            }

            let result = dialog.Show(None);
            if result.is_err() {
                CoUninitialize();
                return None;
            }

            let item = match dialog.GetResult() {
                Ok(i) => i,
                Err(_) => {
                    CoUninitialize();
                    return None;
                }
            };

            let path_pwstr = match item.GetDisplayName(SIGDN_FILESYSPATH) {
                Ok(p) => p,
                Err(_) => {
                    CoUninitialize();
                    return None;
                }
            };

            let path_str = path_pwstr.to_string().ok();
            windows::Win32::System::Com::CoTaskMemFree(Some(path_pwstr.0 as *const _));

            CoUninitialize();

            path_str.map(std::path::PathBuf::from)
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = default_name;
        None
    }
}
