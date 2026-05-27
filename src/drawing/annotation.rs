
use serde::{Deserialize, Serialize};

// ─── Types ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum AnnotationTool {
    Rectangle,
    Ellipse,
    RoundRect,
    Line,
    Polyline,
    Arrow,
    DoubleArrow,
    ReverseArrow,
    Pen,
    Highlighter,
    Mosaic,
    Blur,
    Text,
    Eraser,
    NumberStamp,
    Magnifier,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum LineStyle {
    Solid,
    Dashed,
    Dotted,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ArrowStyle {
    Standard,
    Filled,
    Open,
    Diamond,
    Circle,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ShapeStyle {
    Rectangle,
    Ellipse,
    Circle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnotationStyle {
    pub color: u32,
    pub fill_color: Option<u32>,
    pub stroke_width: f32,
    pub opacity: f32,
    pub line_style: LineStyle,
    pub arrow_style: ArrowStyle,
    pub font_size: f32,
    pub font_family: String,
    pub text_fill_bg: bool,
    pub text_stroke_color: Option<u32>,
    pub text_stroke_width: f32,
    pub pen_tips: u8,
    pub mosaic_shape: ShapeStyle,
    pub blur_radius: f32,
    pub round_rect_radius: f32,
    pub rotation_deg: f32,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: 0xFF0000,
            fill_color: None,
            stroke_width: 2.0,
            opacity: 1.0,
            line_style: LineStyle::Solid,
            arrow_style: ArrowStyle::Standard,
            font_size: 16.0,
            font_family: "Segoe UI".to_string(),
            text_fill_bg: false,
            text_stroke_color: None,
            text_stroke_width: 0.0,
            pen_tips: 1,
            mosaic_shape: ShapeStyle::Rectangle,
            blur_radius: 8.0,
            round_rect_radius: 8.0,
            rotation_deg: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnotationElement {
    pub id: u64,
    pub tool: AnnotationTool,
    pub style: AnnotationStyle,
    pub points: Vec<(f32, f32)>,
    pub text: Option<String>,
    pub bounds: (f32, f32, f32, f32), // x, y, w, h
    pub selected: bool,
    pub number: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColorPalette {
    pub colors: Vec<u32>,
    pub tool_colors: std::collections::HashMap<String, u32>,
}

impl Default for ColorPalette {
    fn default() -> Self {
        Self {
            colors: vec![
                0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0xFFFFFF, 0x000000,
                0xFF6600, 0x6600FF, 0x00FF66, 0xFF0066,
            ],
            tool_colors: std::collections::HashMap::new(),
        }
    }
}

impl ColorPalette {
    pub fn get_color_for_tool(&self, tool: AnnotationTool) -> u32 {
        let key = format!("{:?}", tool);
        self.tool_colors.get(&key).copied().unwrap_or(self.colors[0])
    }

    pub fn set_color_for_tool(&mut self, tool: AnnotationTool, color: u32) {
        let key = format!("{:?}", tool);
        self.tool_colors.insert(key, color);
    }

    pub fn reorder(&mut self, from: usize, to: usize) {
        if from < self.colors.len() && to < self.colors.len() {
            let color = self.colors.remove(from);
            self.colors.insert(to, color);
        }
    }
}

// ─── Canvas ──────────────────────────────────────────────────────────

pub struct AnnotationCanvas {
    pub width: i32,
    pub height: i32,
    pub elements: Vec<AnnotationElement>,
    pub active_tool: AnnotationTool,
    pub style: AnnotationStyle,
    pub palette: ColorPalette,
    pub is_whiteboard: bool,
    pub transparent_bg: bool,
    next_id: u64,
    next_number: u32,
    drawing: bool,
    current_points: Vec<(f32, f32)>,
    selected_ids: Vec<u64>,
    undo_stack: Vec<Vec<AnnotationElement>>,
    redo_stack: Vec<Vec<AnnotationElement>>,
}

impl AnnotationCanvas {
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            elements: Vec::new(),
            active_tool: AnnotationTool::Rectangle,
            style: AnnotationStyle::default(),
            palette: ColorPalette::default(),
            is_whiteboard: false,
            transparent_bg: false,
            next_id: 1,
            next_number: 1,
            drawing: false,
            current_points: Vec::new(),
            selected_ids: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn new_whiteboard(width: i32, height: i32, transparent: bool) -> Self {
        let mut canvas = Self::new(width, height);
        canvas.is_whiteboard = true;
        canvas.transparent_bg = transparent;
        canvas
    }

    pub fn set_tool(&mut self, tool: AnnotationTool) {
        self.active_tool = tool;
        self.style.color = self.palette.get_color_for_tool(tool);
    }

    pub fn set_color(&mut self, color: u32) {
        self.style.color = color;
        self.palette.set_color_for_tool(self.active_tool, color);
    }

    pub fn set_opacity_scroll(&mut self, delta: f32) {
        self.style.opacity = (self.style.opacity + delta * 0.05).clamp(0.05, 1.0);
    }

    pub fn begin_draw(&mut self, x: f32, y: f32) {
        self.save_undo();
        self.drawing = true;
        self.current_points.clear();
        self.current_points.push((x, y));
    }

    pub fn continue_draw(&mut self, x: f32, y: f32) {
        if self.drawing {
            self.current_points.push((x, y));
        }
    }

    pub fn end_draw(&mut self, x: f32, y: f32) {
        if !self.drawing {
            return;
        }
        self.current_points.push((x, y));
        self.drawing = false;

        if self.current_points.len() < 2 {
            return;
        }

        let bounds = compute_bounds(&self.current_points);
        let (bx, by, bw, bh) = bounds;

        // For shapes, we only need start and end points
        let element = AnnotationElement {
            id: self.next_id,
            tool: self.active_tool,
            style: self.style.clone(),
            points: self.current_points.clone(),
            text: None,
            bounds,
            selected: false,
            number: if matches!(self.active_tool, AnnotationTool::NumberStamp) {
                let n = self.next_number;
                self.next_number += 1;
                Some(n)
            } else {
                None
            },
        };

        self.next_id += 1;
        self.elements.push(element);
        self.current_points.clear();
        self.redo_stack.clear();
    }

    pub fn add_text(&mut self, x: f32, y: f32, text: String) {
        self.save_undo();

        let estimated_w = text.len() as f32 * self.style.font_size * 0.6;
        let estimated_h = self.style.font_size * 1.4;

        let element = AnnotationElement {
            id: self.next_id,
            tool: AnnotationTool::Text,
            style: self.style.clone(),
            points: vec![(x, y)],
            text: Some(text),
            bounds: (x, y, estimated_w, estimated_h),
            selected: false,
            number: None,
        };

        self.next_id += 1;
        self.elements.push(element);
        self.redo_stack.clear();
    }

    pub fn select_at(&mut self, x: f32, y: f32) -> Option<u64> {
        self.selected_ids.clear();
        for elem in self.elements.iter_mut().rev() {
            let (bx, by, bw, bh) = elem.bounds;
            if x >= bx && x <= bx + bw && y >= by && y <= by + bh {
                elem.selected = true;
                self.selected_ids.push(elem.id);
                return Some(elem.id);
            }
            elem.selected = false;
        }
        None
    }

    pub fn move_selected(&mut self, dx: f32, dy: f32) {
        for elem in &mut self.elements {
            if self.selected_ids.contains(&elem.id) {
                for pt in &mut elem.points {
                    pt.0 += dx;
                    pt.1 += dy;
                }
                elem.bounds.0 += dx;
                elem.bounds.1 += dy;
            }
        }
    }

    pub fn rotate_selected(&mut self, deg: f32) {
        for elem in &mut self.elements {
            if self.selected_ids.contains(&elem.id) {
                elem.style.rotation_deg += deg;
            }
        }
    }

    pub fn delete_selected(&mut self) {
        self.save_undo();
        self.elements
            .retain(|e| !self.selected_ids.contains(&e.id));
        self.selected_ids.clear();
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) {
        if let Some(state) = self.undo_stack.pop() {
            self.redo_stack.push(self.elements.clone());
            self.elements = state;
        }
    }

    pub fn redo(&mut self) {
        if let Some(state) = self.redo_stack.pop() {
            self.undo_stack.push(self.elements.clone());
            self.elements = state;
        }
    }

    fn save_undo(&mut self) {
        self.undo_stack.push(self.elements.clone());
        if self.undo_stack.len() > 100 {
            self.undo_stack.remove(0);
        }
    }

    /// Composite annotations onto a capture buffer.
    /// Returns the final PNG-ready BGRA buffer.
    pub fn composite_onto(&self, base: &[u8], w: i32, h: i32) -> Vec<u8> {
        // For now, return base as-is. Full rasterization would use a 2D renderer.
        // This provides the architecture for annotation compositing.
        let mut output = base.to_vec();

        for elem in &self.elements {
            match elem.tool {
                AnnotationTool::Rectangle | AnnotationTool::RoundRect => {
                    let (bx, by, bw, bh) = elem.bounds;
                    draw_rect_outline(
                        &mut output,
                        w as u32,
                        h as u32,
                        bx as i32,
                        by as i32,
                        bw as i32,
                        bh as i32,
                        elem.style.color,
                        elem.style.stroke_width as i32,
                    );
                }
                AnnotationTool::Line | AnnotationTool::Arrow => {
                    if elem.points.len() >= 2 {
                        let start = elem.points[0];
                        let end = elem.points[elem.points.len() - 1];
                        draw_line(
                            &mut output,
                            w as u32,
                            h as u32,
                            start.0 as i32,
                            start.1 as i32,
                            end.0 as i32,
                            end.1 as i32,
                            elem.style.color,
                            elem.style.stroke_width as i32,
                        );
                    }
                }
                AnnotationTool::Pen | AnnotationTool::Highlighter => {
                    for window in elem.points.windows(2) {
                        draw_line(
                            &mut output,
                            w as u32,
                            h as u32,
                            window[0].0 as i32,
                            window[0].1 as i32,
                            window[1].0 as i32,
                            window[1].1 as i32,
                            elem.style.color,
                            elem.style.stroke_width as i32,
                        );
                    }
                }
                AnnotationTool::Mosaic => {
                    let (bx, by, bw, bh) = elem.bounds;
                    apply_mosaic(
                        &mut output,
                        w as u32,
                        h as u32,
                        bx as i32,
                        by as i32,
                        bw as i32,
                        bh as i32,
                        8,
                    );
                }
                AnnotationTool::Blur => {
                    let (bx, by, bw, bh) = elem.bounds;
                    apply_box_blur(
                        &mut output,
                        w as u32,
                        h as u32,
                        bx as i32,
                        by as i32,
                        bw as i32,
                        bh as i32,
                        elem.style.blur_radius as i32,
                    );
                }
                AnnotationTool::NumberStamp => {
                    if let Some(n) = elem.number {
                        let (bx, by, _, _) = elem.bounds;
                        draw_number_stamp(
                            &mut output,
                            w as u32,
                            h as u32,
                            bx as i32,
                            by as i32,
                            n,
                            elem.style.color,
                        );
                    }
                }
                AnnotationTool::Eraser => {
                    // Eraser path: set alpha to 0 along the path
                    for pt in &elem.points {
                        let r = (elem.style.stroke_width / 2.0) as i32;
                        for dy in -r..=r {
                            for dx in -r..=r {
                                let px = pt.0 as i32 + dx;
                                let py = pt.1 as i32 + dy;
                                if px >= 0 && py >= 0 && px < w && py < h {
                                    let idx = ((py * w + px) * 4) as usize;
                                    if idx + 3 < output.len() {
                                        output[idx] = 0;
                                        output[idx + 1] = 0;
                                        output[idx + 2] = 0;
                                        output[idx + 3] = 0;
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        output
    }
}

// ─── Drawing primitives ──────────────────────────────────────────────

fn compute_bounds(points: &[(f32, f32)]) -> (f32, f32, f32, f32) {
    let min_x = points.iter().map(|p| p.0).fold(f32::MAX, f32::min);
    let min_y = points.iter().map(|p| p.1).fold(f32::MAX, f32::min);
    let max_x = points.iter().map(|p| p.0).fold(f32::MIN, f32::max);
    let max_y = points.iter().map(|p| p.1).fold(f32::MIN, f32::max);
    (min_x, min_y, (max_x - min_x).max(1.0), (max_y - min_y).max(1.0))
}

fn draw_rect_outline(
    buf: &mut [u8],
    w: u32,
    h: u32,
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
    color: u32,
    thickness: i32,
) {
    let r = ((color >> 16) & 0xFF) as u8;
    let g = ((color >> 8) & 0xFF) as u8;
    let b = (color & 0xFF) as u8;

    for t in 0..thickness {
        // Top and bottom edges
        for x in (rx - t)..=(rx + rw + t) {
            set_pixel(buf, w, h, x, ry - t, b, g, r, 255);
            set_pixel(buf, w, h, x, ry + rh + t, b, g, r, 255);
        }
        // Left and right edges
        for y in (ry - t)..=(ry + rh + t) {
            set_pixel(buf, w, h, rx - t, y, b, g, r, 255);
            set_pixel(buf, w, h, rx + rw + t, y, b, g, r, 255);
        }
    }
}

fn draw_line(
    buf: &mut [u8],
    w: u32,
    h: u32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: u32,
    thickness: i32,
) {
    let r = ((color >> 16) & 0xFF) as u8;
    let g = ((color >> 8) & 0xFF) as u8;
    let b = (color & 0xFF) as u8;

    // Bresenham's
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx: i32 = if x0 < x1 { 1 } else { -1 };
    let sy: i32 = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let mut cx = x0;
    let mut cy = y0;

    loop {
        let half = thickness / 2;
        for ty in -half..=half {
            for tx in -half..=half {
                set_pixel(buf, w, h, cx + tx, cy + ty, b, g, r, 255);
            }
        }

        if cx == x1 && cy == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            cx += sx;
        }
        if e2 <= dx {
            err += dx;
            cy += sy;
        }
    }
}

fn apply_mosaic(buf: &mut [u8], w: u32, h: u32, rx: i32, ry: i32, rw: i32, rh: i32, block: i32) {
    let block = block.max(2);
    for by in (ry.max(0)..=(ry + rh).min(h as i32 - 1)).step_by(block as usize) {
        for bx in (rx.max(0)..=(rx + rw).min(w as i32 - 1)).step_by(block as usize) {
            // Average color in block
            let mut sum_r: u32 = 0;
            let mut sum_g: u32 = 0;
            let mut sum_b: u32 = 0;
            let mut count: u32 = 0;
            for dy in 0..block {
                for dx in 0..block {
                    let px = bx + dx;
                    let py = by + dy;
                    if px >= 0 && py >= 0 && px < w as i32 && py < h as i32 {
                        let idx = ((py * w as i32 + px) * 4) as usize;
                        sum_b += buf[idx] as u32;
                        sum_g += buf[idx + 1] as u32;
                        sum_r += buf[idx + 2] as u32;
                        count += 1;
                    }
                }
            }
            if count > 0 {
                let avg_r = (sum_r / count) as u8;
                let avg_g = (sum_g / count) as u8;
                let avg_b = (sum_b / count) as u8;
                for dy in 0..block {
                    for dx in 0..block {
                        set_pixel(buf, w, h, bx + dx, by + dy, avg_b, avg_g, avg_r, 255);
                    }
                }
            }
        }
    }
}

fn apply_box_blur(
    buf: &mut [u8],
    w: u32,
    h: u32,
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
    radius: i32,
) {
    let radius = radius.max(1);

    // Simple box blur within region
    let mut temp = buf.to_vec();

    for y in ry.max(0)..=(ry + rh).min(h as i32 - 1) {
        for x in rx.max(0)..=(rx + rw).min(w as i32 - 1) {
            let mut sum_r: u32 = 0;
            let mut sum_g: u32 = 0;
            let mut sum_b: u32 = 0;
            let mut count: u32 = 0;

            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    let px = x + dx;
                    let py = y + dy;
                    if px >= 0 && py >= 0 && px < w as i32 && py < h as i32 {
                        let idx = ((py * w as i32 + px) * 4) as usize;
                        sum_b += temp[idx] as u32;
                        sum_g += temp[idx + 1] as u32;
                        sum_r += temp[idx + 2] as u32;
                        count += 1;
                    }
                }
            }

            if count > 0 {
                let idx = ((y * w as i32 + x) * 4) as usize;
                buf[idx] = (sum_b / count) as u8;
                buf[idx + 1] = (sum_g / count) as u8;
                buf[idx + 2] = (sum_r / count) as u8;
            }
        }
    }
}

fn draw_number_stamp(buf: &mut [u8], w: u32, h: u32, x: i32, y: i32, number: u32, color: u32) {
    let r_val = ((color >> 16) & 0xFF) as u8;
    let g_val = ((color >> 8) & 0xFF) as u8;
    let b_val = (color & 0xFF) as u8;

    // Draw a filled circle
    let radius = 12;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if dx * dx + dy * dy <= radius * radius {
                set_pixel(buf, w, h, x + dx, y + dy, b_val, g_val, r_val, 255);
            }
        }
    }
}

fn set_pixel(buf: &mut [u8], w: u32, h: u32, x: i32, y: i32, b: u8, g: u8, r: u8, a: u8) {
    if x >= 0 && y >= 0 && x < w as i32 && y < h as i32 {
        let idx = ((y as u32 * w + x as u32) * 4) as usize;
        if idx + 3 < buf.len() {
            buf[idx] = b;
            buf[idx + 1] = g;
            buf[idx + 2] = r;
            buf[idx + 3] = a;
        }
    }
}