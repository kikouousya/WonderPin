// Text annotation tool.

use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use tiny_skia::Pixmap;
use crate::drawing::tool::*;

static TEXT_FONT: OnceLock<FontRef<'static>> = OnceLock::new();

fn text_font() -> &'static FontRef<'static> {
    TEXT_FONT.get_or_init(|| {
        let font_data = include_bytes!("../../assets/msyh.ttc");
        FontRef::try_from_slice_and_index(font_data, 0).expect("failed to load text font")
    })
}

pub struct TextTool {
    placement: Option<Point>,
}

impl TextTool {
    pub fn new() -> Self { Self { placement: None } }
}

impl DrawingTool for TextTool {
    fn id(&self) -> &'static str { "text" }
    fn display_name(&self) -> &str { "Text" }
    fn icon(&self) -> char { '\u{F5F7}' } // TEXT
    fn category(&self) -> ToolCategory { ToolCategory::Text }

    fn sub_toolbar(&self) -> Vec<SubToolbarItem> {
        vec![
            SubToolbarItem::Toggle { id: "bold", icon: '\u{F5A4}', label: "Bold".into(), active: false },
            SubToolbarItem::Toggle { id: "italic", icon: '\u{F5A7}', label: "Italic".into(), active: false },
            SubToolbarItem::Separator,
            SubToolbarItem::Toggle { id: "stroke", icon: '\u{F5AE}', label: "Stroke".into(), active: false },
            SubToolbarItem::ColorSwatch { id: "stroke_c", color: 0x000000 },
            SubToolbarItem::Slider { id: "stroke_w", label: "StrokeW".into(), min: 0.5, max: 8.0, value: 1.0 },
            SubToolbarItem::Toggle { id: "shadow", icon: '\u{F5AF}', label: "Shadow".into(), active: false },
            SubToolbarItem::Separator,
            SubToolbarItem::Slider { id: "font_size", label: "Size".into(), min: 8.0, max: 256.0, value: 54.0 },
        ]
    }

    fn handle_input(&mut self, input: ToolInput, style: &ObjectStyle) -> ToolAction {
        match input {
            ToolInput::PointerDown { pos, button: PointerButton::Left } => {
                self.placement = Some(pos);
                // Create a text object with placeholder text.
                // The capture session will handle opening an inline text editor.
                let pts = vec![pos];
                let bbox = BBox {
                    x: pos.x,
                    y: pos.y,
                    w: style.font_size * 6.0,
                    h: style.font_size * 1.5,
                };
                ToolAction::ObjectCreated(DrawObject {
                    id: 0,
                    tool_id: self.id(),
                    points: pts,
                    bbox,
                    style: style.clone(),
                    text: Some(String::new()),
                    selected: false,
                })
            }
            _ => ToolAction::None,
        }
    }

    fn render_preview(&self, _pixmap: &mut Pixmap, _style: &ObjectStyle, _offset: (f32, f32)) {
        // Text preview is a cursor; actual text rendering is done in render_object.
    }

    fn render_object(&self, obj: &DrawObject, pixmap: &mut Pixmap, offset: (f32, f32)) {
        if obj.points.is_empty() { return; }
        let p = obj.points[0];
        let x = p.x - offset.0;
        let y = p.y - offset.1;
        let text = obj.text.as_deref().unwrap_or("");
        if text.is_empty() { return; }

        let font = text_font();
        let scale = PxScale::from(obj.style.font_size.max(8.0));
        let scaled = font.as_scaled(scale);
        let ascent = scaled.ascent();
        let line_gap = obj.style.font_size * 1.35;
        let opacity = obj.style.opacity.clamp(0.05, 1.0);

        // ── 1. Shadow pass ──────────────────────────────────────────
        if let Some(shadow_color) = obj.style.text_shadow_color {
            let range = obj.style.text_shadow_range.max(1.0);
            let sr = ((shadow_color >> 16) & 0xFF) as u8;
            let sg = ((shadow_color >> 8) & 0xFF) as u8;
            let sb = (shadow_color & 0xFF) as u8;
            // Draw shadow at multiple offsets for a soft shadow effect.
            let offsets: &[(f32, f32)] = if range <= 2.0 {
                &[(range, range)]
            } else {
                &[
                    (range, range),
                    (range * 0.7, range * 0.7),
                    (range, 0.0),
                    (0.0, range),
                ]
            };
            for &(dx, dy) in offsets {
                let shadow_alpha_scale = if offsets.len() > 1 { 0.4 } else { 0.6 };
                render_text_pass(
                    font, scale, &scaled, text, x + dx, y + dy, ascent, line_gap,
                    sr, sg, sb, opacity * shadow_alpha_scale, pixmap,
                );
            }
        }

        // ── 2. Stroke (outline) pass ────────────────────────────────
        if let Some(stroke_color) = obj.style.text_stroke_color {
            let sw = obj.style.text_stroke_width.max(0.5);
            let kr = ((stroke_color >> 16) & 0xFF) as u8;
            let kg = ((stroke_color >> 8) & 0xFF) as u8;
            let kb = (stroke_color & 0xFF) as u8;
            // Draw the text at sub-pixel offsets around the original position
            // to simulate an outline.
            let steps = if sw <= 1.0 { 8 } else { 12 };
            for i in 0..steps {
                let angle = std::f32::consts::TAU * (i as f32) / (steps as f32);
                let dx = angle.cos() * sw;
                let dy = angle.sin() * sw;
                render_text_pass(
                    font, scale, &scaled, text, x + dx, y + dy, ascent, line_gap,
                    kr, kg, kb, opacity, pixmap,
                );
            }
        }

        // ── 3. Main text pass ───────────────────────────────────────
        let r = ((obj.style.color >> 16) & 0xFF) as u8;
        let g = ((obj.style.color >> 8) & 0xFF) as u8;
        let b = (obj.style.color & 0xFF) as u8;
        render_text_pass(
            font, scale, &scaled, text, x, y, ascent, line_gap,
            r, g, b, opacity, pixmap,
        );
    }

    fn reset(&mut self) {
        self.placement = None;
    }
}

/// Render a single pass of text (used for shadow, stroke, and main text).
fn render_text_pass(
    font: &FontRef<'_>,
    scale: PxScale,
    scaled: &ab_glyph::PxScaleFont<&FontRef<'_>>,
    text: &str,
    x: f32,
    y: f32,
    ascent: f32,
    line_gap: f32,
    r: u8,
    g: u8,
    b: u8,
    opacity: f32,
    pixmap: &mut Pixmap,
) {
    let stride = pixmap.width() as usize * 4;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();

    let mut pen_y = y + ascent;
    for line in text.split('\n') {
        let mut pen_x = x;
        let mut prev_glyph_id = None;

        for ch in line.chars() {
            let glyph_id = scaled.glyph_id(ch);
            if let Some(prev) = prev_glyph_id {
                pen_x += scaled.kern(prev, glyph_id);
            }
            prev_glyph_id = Some(glyph_id);

            let glyph = ab_glyph::Glyph {
                id: glyph_id,
                scale,
                position: ab_glyph::point(pen_x, pen_y),
            };

            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                outlined.draw(|gx, gy, coverage| {
                    let px = bounds.min.x as i32 + gx as i32;
                    let py = bounds.min.y as i32 + gy as i32;
                    if px >= 0 && px < pw && py >= 0 && py < ph {
                        let alpha = (coverage * (opacity * 255.0)) as u16;
                        if alpha == 0 {
                            return;
                        }
                        let idx = (py as usize) * stride + (px as usize) * 4;
                        let inv = 255 - alpha;
                        data[idx] = ((r as u16 * alpha + data[idx] as u16 * inv) / 255) as u8;
                        data[idx + 1] = ((g as u16 * alpha + data[idx + 1] as u16 * inv) / 255) as u8;
                        data[idx + 2] = ((b as u16 * alpha + data[idx + 2] as u16 * inv) / 255) as u8;
                        data[idx + 3] = data[idx + 3].max(alpha as u8);
                    }
                });
            }

            pen_x += scaled.h_advance(glyph_id);
        }
        pen_y += line_gap;
    }
}

/// Given a text object and a click position (in object-local coords, i.e., relative
/// to the text origin), return the char index closest to the click.
pub fn hit_test_text_char_index(obj: &DrawObject, click_x: f32, click_y: f32) -> usize {
    let text = obj.text.as_deref().unwrap_or("");
    if text.is_empty() { return 0; }

    let font = text_font();
    let scale = PxScale::from(obj.style.font_size.max(8.0));
    let scaled = font.as_scaled(scale);
    let line_gap = obj.style.font_size * 1.35;

    // Determine which line the click is on.
    let rel_y = click_y;
    let line_idx = ((rel_y / line_gap).floor() as usize).min(text.split('\n').count().saturating_sub(1));

    let mut char_offset = 0usize;
    for (li, line) in text.split('\n').enumerate() {
        if li < line_idx {
            char_offset += line.chars().count() + 1; // +1 for the '\n'
            continue;
        }
        // This is the target line. Find the char position by x.
        let mut pen_x: f32 = 0.0;
        let mut prev_glyph_id = None;
        let mut best_idx = 0;
        let mut best_dist = f32::MAX;

        // Check position before the first character.
        let dist = (click_x - pen_x).abs();
        if dist < best_dist {
            best_dist = dist;
            best_idx = 0;
        }

        for (ci, ch) in line.chars().enumerate() {
            let glyph_id = scaled.glyph_id(ch);
            if let Some(prev) = prev_glyph_id {
                pen_x += scaled.kern(prev, glyph_id);
            }
            prev_glyph_id = Some(glyph_id);

            let advance = scaled.h_advance(glyph_id);
            let char_mid = pen_x + advance * 0.5;

            // If click is before the midpoint, cursor goes before this char.
            // If click is after the midpoint, cursor goes after this char.
            if click_x <= char_mid {
                let d = (click_x - pen_x).abs();
                if d < best_dist {
                    best_dist = d;
                    best_idx = ci;
                }
            } else {
                let d = (click_x - (pen_x + advance)).abs();
                if d < best_dist {
                    best_dist = d;
                    best_idx = ci + 1;
                }
            }
            pen_x += advance;
        }

        // Also check after the last character.
        let d = (click_x - pen_x).abs();
        if d < best_dist {
            best_idx = line.chars().count();
        }

        return char_offset + best_idx;
    }
    text.chars().count()
}

/// Compute the X pixel coordinate of the cursor at a given char index
/// within a text object (relative to the text origin x).
pub fn cursor_x_for_char_index(obj: &DrawObject, char_idx: usize) -> (f32, f32, usize) {
    let text = obj.text.as_deref().unwrap_or("");
    let font = text_font();
    let scale = PxScale::from(obj.style.font_size.max(8.0));
    let scaled = font.as_scaled(scale);
    let line_gap = obj.style.font_size * 1.35;

    let mut offset = 0usize;
    for (li, line) in text.split('\n').enumerate() {
        let line_char_count = line.chars().count();
        if char_idx <= offset + line_char_count {
            // Cursor is on this line.
            let pos_in_line = char_idx - offset;
            let mut pen_x: f32 = 0.0;
            let mut prev_glyph_id = None;
            for (ci, ch) in line.chars().enumerate() {
                if ci >= pos_in_line { break; }
                let glyph_id = scaled.glyph_id(ch);
                if let Some(prev) = prev_glyph_id {
                    pen_x += scaled.kern(prev, glyph_id);
                }
                prev_glyph_id = Some(glyph_id);
                pen_x += scaled.h_advance(glyph_id);
            }
            return (pen_x, li as f32 * line_gap, li);
        }
        offset += line_char_count + 1; // +1 for '\n'
    }
    // Past the end: return end of last line.
    let line_count = text.split('\n').count().max(1);
    let last_line = text.split('\n').last().unwrap_or("");
    let mut pen_x: f32 = 0.0;
    let mut prev_glyph_id = None;
    for ch in last_line.chars() {
        let glyph_id = scaled.glyph_id(ch);
        if let Some(prev) = prev_glyph_id {
            pen_x += scaled.kern(prev, glyph_id);
        }
        prev_glyph_id = Some(glyph_id);
        pen_x += scaled.h_advance(glyph_id);
    }
    (pen_x, (line_count - 1) as f32 * line_gap, line_count - 1)
}

/// Render the text cursor (blinking caret) and selection highlight onto a pixmap.
/// `obj` is the text DrawObject, `cursor_pos` is the char index, `selection`
/// is an optional (start, end) char range. `offset` is the render viewport offset.
/// `blink_on` controls whether the cursor is visible (for blinking).
pub fn render_text_cursor_and_selection(
    obj: &DrawObject,
    cursor_pos: usize,
    selection: Option<(usize, usize)>,
    pixmap: &mut Pixmap,
    offset: (f32, f32),
    blink_on: bool,
) {
    if obj.points.is_empty() { return; }
    let p = obj.points[0];
    let base_x = p.x - offset.0;
    let base_y = p.y - offset.1;
    let line_gap = obj.style.font_size * 1.35;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let stride = pixmap.width() as usize * 4;

    // ── Selection highlight ─────────────────────────────────────
    if let Some((sel_start, sel_end)) = selection {
        if sel_start < sel_end {
            let (sx, sy, _) = cursor_x_for_char_index(obj, sel_start);
            let (ex, ey, _) = cursor_x_for_char_index(obj, sel_end);

            let text = obj.text.as_deref().unwrap_or("");
            let start_line = {
                let mut off = 0;
                let mut li = 0;
                for (i, line) in text.split('\n').enumerate() {
                    if sel_start <= off + line.chars().count() { li = i; break; }
                    off += line.chars().count() + 1;
                }
                li
            };
            let end_line = {
                let mut off = 0;
                let mut li = 0;
                for (i, line) in text.split('\n').enumerate() {
                    if sel_end <= off + line.chars().count() { li = i; break; }
                    off += line.chars().count() + 1;
                    li = i + 1;
                }
                li.min(text.split('\n').count().saturating_sub(1))
            };

            // Highlight color: semi-transparent blue.
            let sel_r: u8 = 80;
            let sel_g: u8 = 130;
            let sel_b: u8 = 220;
            let sel_a: u16 = 80;
            let data = pixmap.data_mut();

            if start_line == end_line {
                // Single line selection.
                let rx1 = (base_x + sx) as i32;
                let rx2 = (base_x + ex) as i32;
                let ry1 = (base_y + sy) as i32;
                let ry2 = (base_y + sy + line_gap) as i32;
                fill_rect_blend(data, stride, pw, ph, rx1, ry1, rx2, ry2, sel_r, sel_g, sel_b, sel_a);
            } else {
                // Multi-line: highlight each line segment.
                // First line: from sel_start to end of line.
                let font = text_font();
                let scale = PxScale::from(obj.style.font_size.max(8.0));
                let scaled = font.as_scaled(scale);
                let mut char_off = 0usize;
                for (li, line) in text.split('\n').enumerate() {
                    let line_chars = line.chars().count();
                    if li >= start_line && li <= end_line {
                        let line_y = base_y + li as f32 * line_gap;
                        let start_in_line = if li == start_line {
                            sel_start.saturating_sub(char_off)
                        } else {
                            0
                        };
                        let end_in_line = if li == end_line {
                            sel_end.saturating_sub(char_off).min(line_chars)
                        } else {
                            line_chars
                        };
                        // Compute x positions for start_in_line and end_in_line.
                        let lx1 = char_x_in_line(line, start_in_line, &scaled);
                        let lx2 = char_x_in_line(line, end_in_line, &scaled);
                        let rx1 = (base_x + lx1) as i32;
                        let rx2 = (base_x + lx2) as i32;
                        let ry1 = line_y as i32;
                        let ry2 = (line_y + line_gap) as i32;
                        fill_rect_blend(data, stride, pw, ph, rx1, ry1, rx2, ry2, sel_r, sel_g, sel_b, sel_a);
                    }
                    char_off += line_chars + 1;
                }
            }
        }
    }

    // ── Cursor caret ────────────────────────────────────────────
    if blink_on {
        let (cx, cy, _) = cursor_x_for_char_index(obj, cursor_pos);
        let caret_x = (base_x + cx) as i32;
        let caret_y1 = (base_y + cy) as i32;
        let caret_y2 = (base_y + cy + line_gap) as i32;

        // Draw 2px wide cursor.
        let data = pixmap.data_mut();
        for y in caret_y1..caret_y2 {
            for dx in 0..2i32 {
                let px = caret_x + dx;
                if px >= 0 && px < pw && y >= 0 && y < ph {
                    let idx = (y as usize) * stride + (px as usize) * 4;
                    // Invert the background for visibility.
                    data[idx] = 255 - data[idx];
                    data[idx + 1] = 255 - data[idx + 1];
                    data[idx + 2] = 255 - data[idx + 2];
                    data[idx + 3] = 255;
                }
            }
        }
    }
}

fn char_x_in_line(line: &str, char_pos: usize, scaled: &ab_glyph::PxScaleFont<&FontRef<'_>>) -> f32 {
    let mut pen_x: f32 = 0.0;
    let mut prev_glyph_id = None;
    for (ci, ch) in line.chars().enumerate() {
        if ci >= char_pos { break; }
        let glyph_id = scaled.glyph_id(ch);
        if let Some(prev) = prev_glyph_id {
            pen_x += scaled.kern(prev, glyph_id);
        }
        prev_glyph_id = Some(glyph_id);
        pen_x += scaled.h_advance(glyph_id);
    }
    pen_x
}

fn fill_rect_blend(
    data: &mut [u8],
    stride: usize,
    pw: i32,
    ph: i32,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    r: u8,
    g: u8,
    b: u8,
    alpha: u16,
) {
    let x1 = x1.max(0);
    let y1 = y1.max(0);
    let x2 = x2.min(pw);
    let y2 = y2.min(ph);
    let inv = 255 - alpha;
    for y in y1..y2 {
        for x in x1..x2 {
            let idx = (y as usize) * stride + (x as usize) * 4;
            data[idx] = ((r as u16 * alpha + data[idx] as u16 * inv) / 255) as u8;
            data[idx + 1] = ((g as u16 * alpha + data[idx + 1] as u16 * inv) / 255) as u8;
            data[idx + 2] = ((b as u16 * alpha + data[idx + 2] as u16 * inv) / 255) as u8;
            data[idx + 3] = data[idx + 3].max(alpha as u8);
        }
    }
}
