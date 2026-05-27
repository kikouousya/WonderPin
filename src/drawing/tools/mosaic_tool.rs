// Mosaic / blur tool — pixelates or blurs a dragged region.

use tiny_skia::{Color, Paint, PathBuilder, Pixmap, Stroke, Transform};
use crate::drawing::tool::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MosaicMode { Pixelate, Blur }

pub struct MosaicTool {
    start: Option<Point>,
    end: Option<Point>,
    mode: MosaicMode,
}

impl MosaicTool {
    pub fn new() -> Self { Self { start: None, end: None, mode: MosaicMode::Pixelate } }
}

impl DrawingTool for MosaicTool {
    fn id(&self) -> &'static str { "mosaic" }
    fn display_name(&self) -> &str { "Mosaic / Blur" }
    fn icon(&self) -> char { '\u{F3FC}' } // MOSAIC
    fn category(&self) -> ToolCategory { ToolCategory::Effect }

    fn sub_toolbar(&self) -> Vec<SubToolbarItem> {
        vec![
            SubToolbarItem::Dropdown {
                id: "mosaic_mode",
                label: "Mode".into(),
                options: vec!["Pixelate".into(), "Blur".into()],
                selected: match self.mode { MosaicMode::Pixelate => 0, MosaicMode::Blur => 1 },
            },
            SubToolbarItem::Separator,
            SubToolbarItem::Slider {
                id: "blur_radius",
                label: "Radius".into(),
                min: 4.0,
                max: 32.0,
                value: 8.0,
            },
        ]
    }

    fn on_sub_toolbar_change(&mut self, item_id: &str, value: SubToolbarValue) {
        if item_id == "mosaic_mode" {
            if let SubToolbarValue::Index(i) = value {
                self.mode = if i == 1 { MosaicMode::Blur } else { MosaicMode::Pixelate };
            }
        }
    }

    fn handle_input(&mut self, input: ToolInput, style: &ObjectStyle) -> ToolAction {
        match input {
            ToolInput::PointerDown { pos, button: PointerButton::Left } => {
                self.start = Some(pos);
                self.end = Some(pos);
                ToolAction::PreviewChanged
            }
            ToolInput::PointerMove { pos } => {
                if self.start.is_some() {
                    self.end = Some(pos);
                    ToolAction::PreviewChanged
                } else {
                    ToolAction::None
                }
            }
            ToolInput::PointerUp { pos, button: PointerButton::Left } => {
                if let Some(s) = self.start.take() {
                    self.end = None;
                    let pts = vec![s, pos];
                    let bbox = BBox::from_points(&pts);
                    if bbox.w > 4.0 && bbox.h > 4.0 {
                        let mut obj_style = style.clone();
                        // Tag blur mode via line_style so the renderer knows.
                        if self.mode == MosaicMode::Blur {
                            obj_style.line_style = LineStyleKind::Dotted;
                        } else {
                            obj_style.line_style = LineStyleKind::Solid;
                        }
                        ToolAction::ObjectCreated(DrawObject {
                            id: 0,
                            tool_id: self.id(),
                            points: pts,
                            bbox,
                            style: obj_style,
                            text: None,
                            selected: false,
                        })
                    } else {
                        ToolAction::None
                    }
                } else {
                    ToolAction::None
                }
            }
            _ => ToolAction::None,
        }
    }

    fn render_preview(&self, pixmap: &mut Pixmap, style: &ObjectStyle, offset: (f32, f32)) {
        if let (Some(s), Some(e)) = (self.start, self.end) {
            let mut preview_style = style.clone();
            if self.mode == MosaicMode::Blur {
                preview_style.line_style = LineStyleKind::Dotted;
            } else {
                preview_style.line_style = LineStyleKind::Solid;
            }
            render_mosaic_rect(s, e, &preview_style, pixmap, offset);
        }
    }

    fn render_object(&self, obj: &DrawObject, pixmap: &mut Pixmap, offset: (f32, f32)) {
        if obj.points.len() >= 2 {
            render_mosaic_rect(obj.points[0], obj.points[1], &obj.style, pixmap, offset);
        }
    }

    fn reset(&mut self) {
        self.start = None;
        self.end = None;
    }
}

fn render_mosaic_rect(
    s: Point, e: Point,
    style: &ObjectStyle,
    pixmap: &mut Pixmap,
    offset: (f32, f32),
) {
    let x0 = s.x.min(e.x) - offset.0;
    let y0 = s.y.min(e.y) - offset.1;
    let x1 = s.x.max(e.x) - offset.0;
    let y1 = s.y.max(e.y) - offset.1;

    let block = style.blur_radius.max(4.0) as i32;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;

    let ix0 = (x0 as i32).max(0);
    let iy0 = (y0 as i32).max(0);
    let ix1 = (x1 as i32).min(pw);
    let iy1 = (y1 as i32).min(ph);

    // Determine mode by checking blur_radius: > 16 implies blur mode.
    // (The ObjectStyle stores the mode implicitly; blur_radius > 0 is always present.)
    // We use a heuristic: if corner_radius field == 1.0 it's blur mode (stored on create).
    // Better approach: always do pixelate first, then optionally box-blur.
    // For simplicity, we'll check if the line_style hint is Dotted → blur mode.
    let use_blur = style.line_style == LineStyleKind::Dotted;

    let data = pixmap.data_mut();
    let stride = (pw * 4) as usize;

    if use_blur {
        // Box blur (3-pass approximation of Gaussian blur).
        let radius = (block / 2).max(1);
        box_blur_region(data, pw, ph, ix0, iy0, ix1, iy1, radius);
        box_blur_region(data, pw, ph, ix0, iy0, ix1, iy1, radius);
        box_blur_region(data, pw, ph, ix0, iy0, ix1, iy1, radius);
    } else {
        // Pixelate in-place on the pixmap.
        let mut by = iy0;
        while by < iy1 {
            let mut bx = ix0;
            while bx < ix1 {
                let bx_end = (bx + block).min(ix1);
                let by_end = (by + block).min(iy1);

                let mut r_sum = 0u64;
                let mut g_sum = 0u64;
                let mut b_sum = 0u64;
                let mut a_sum = 0u64;
                let mut count = 0u64;

                for py in by..by_end {
                    for px in bx..bx_end {
                        let off = (py as usize) * stride + (px as usize) * 4;
                        if off + 3 < data.len() {
                            r_sum += data[off] as u64;
                            g_sum += data[off + 1] as u64;
                            b_sum += data[off + 2] as u64;
                            a_sum += data[off + 3] as u64;
                            count += 1;
                        }
                    }
                }

                if count > 0 {
                    let r = (r_sum / count) as u8;
                    let g = (g_sum / count) as u8;
                    let b = (b_sum / count) as u8;
                    let a = (a_sum / count) as u8;

                    for py in by..by_end {
                        for px in bx..bx_end {
                            let off = (py as usize) * stride + (px as usize) * 4;
                            if off + 3 < data.len() {
                                data[off] = r;
                                data[off + 1] = g;
                                data[off + 2] = b;
                                data[off + 3] = a;
                            }
                        }
                    }
                }

                bx += block;
            }
            by += block;
        }
    }

    // Draw dashed outline around the mosaic region.
    // Re-borrow pixmap after data_mut.
    let _ = data;
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y0);
    pb.line_to(x1, y1);
    pb.line_to(x0, y1);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(128, 128, 128, 200));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: 1.0,
            dash: tiny_skia::StrokeDash::new(vec![4.0, 4.0], 0.0),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

/// Horizontal then vertical box blur on a rectangular region of RGBA data.
fn box_blur_region(
    data: &mut [u8],
    pw: i32, ph: i32,
    x0: i32, y0: i32, x1: i32, y1: i32,
    radius: i32,
) {
    let stride = (pw * 4) as usize;
    let w = (x1 - x0) as usize;
    let h = (y1 - y0) as usize;
    if w == 0 || h == 0 { return; }

    // Horizontal pass.
    let mut row_buf = vec![0u8; w * 4];
    for py in y0..y1 {
        // Copy original row
        for px in 0..w {
            let src = (py as usize) * stride + ((x0 as usize + px) * 4);
            if src + 3 < data.len() {
                row_buf[px * 4]     = data[src];
                row_buf[px * 4 + 1] = data[src + 1];
                row_buf[px * 4 + 2] = data[src + 2];
                row_buf[px * 4 + 3] = data[src + 3];
            }
        }
        for px in 0..w {
            let mut r = 0u32; let mut g = 0u32; let mut b = 0u32; let mut a = 0u32;
            let mut count = 0u32;
            let lo = (px as i32 - radius).max(0) as usize;
            let hi = ((px as i32 + radius) as usize).min(w - 1);
            for kx in lo..=hi {
                r += row_buf[kx * 4] as u32;
                g += row_buf[kx * 4 + 1] as u32;
                b += row_buf[kx * 4 + 2] as u32;
                a += row_buf[kx * 4 + 3] as u32;
                count += 1;
            }
            let dst = (py as usize) * stride + ((x0 as usize + px) * 4);
            if dst + 3 < data.len() && count > 0 {
                data[dst]     = (r / count) as u8;
                data[dst + 1] = (g / count) as u8;
                data[dst + 2] = (b / count) as u8;
                data[dst + 3] = (a / count) as u8;
            }
        }
    }

    // Vertical pass.
    let mut col_buf = vec![0u8; h * 4];
    for px in x0..x1 {
        for py in 0..h {
            let src = ((y0 as usize + py) * stride) + (px as usize * 4);
            if src + 3 < data.len() {
                col_buf[py * 4]     = data[src];
                col_buf[py * 4 + 1] = data[src + 1];
                col_buf[py * 4 + 2] = data[src + 2];
                col_buf[py * 4 + 3] = data[src + 3];
            }
        }
        for py in 0..h {
            let mut r = 0u32; let mut g = 0u32; let mut b = 0u32; let mut a = 0u32;
            let mut count = 0u32;
            let lo = (py as i32 - radius).max(0) as usize;
            let hi = ((py as i32 + radius) as usize).min(h - 1);
            for ky in lo..=hi {
                r += col_buf[ky * 4] as u32;
                g += col_buf[ky * 4 + 1] as u32;
                b += col_buf[ky * 4 + 2] as u32;
                a += col_buf[ky * 4 + 3] as u32;
                count += 1;
            }
            let dst = ((y0 as usize + py) * stride) + (px as usize * 4);
            if dst + 3 < data.len() && count > 0 {
                data[dst]     = (r / count) as u8;
                data[dst + 1] = (g / count) as u8;
                data[dst + 2] = (b / count) as u8;
                data[dst + 3] = (a / count) as u8;
            }
        }
    }
}
