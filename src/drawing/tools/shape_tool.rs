// Shape tool: Rectangle / Ellipse / Round-rect.

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
use crate::drawing::tool::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeKind { Rectangle, Ellipse, RoundRect }

pub struct ShapeTool {
    kind: ShapeKind,
    /// Drag start point.
    start: Option<Point>,
    /// Current drag end point (for preview).
    end: Option<Point>,
    /// Per-tool remembered stroke width.
    remembered_stroke_width: f32,
}

impl ShapeTool {
    pub fn rectangle() -> Self { Self { kind: ShapeKind::Rectangle, start: None, end: None, remembered_stroke_width: 3.0 } }
    pub fn ellipse()   -> Self { Self { kind: ShapeKind::Ellipse,   start: None, end: None, remembered_stroke_width: 3.0 } }
    pub fn round_rect() -> Self { Self { kind: ShapeKind::RoundRect, start: None, end: None, remembered_stroke_width: 3.0 } }
}

impl DrawingTool for ShapeTool {
    fn id(&self) -> &'static str {
        match self.kind {
            ShapeKind::Rectangle => "rectangle",
            ShapeKind::Ellipse   => "ellipse",
            ShapeKind::RoundRect => "round_rect",
        }
    }

    fn display_name(&self) -> &str {
        match self.kind {
            ShapeKind::Rectangle => "Rectangle",
            ShapeKind::Ellipse   => "Ellipse",
            ShapeKind::RoundRect => "Round Rect",
        }
    }

    fn icon(&self) -> char {
        match self.kind {
            ShapeKind::Rectangle => '\u{F584}', // SQUARE
            ShapeKind::Ellipse   => '\u{F28A}', // CIRCLE
            ShapeKind::RoundRect => '\u{F584}', // SQUARE
        }
    }

    fn category(&self) -> ToolCategory { ToolCategory::Shape }

    fn sub_toolbar(&self) -> Vec<SubToolbarItem> {
        vec![
            SubToolbarItem::Toggle {
                id: "filled",
                icon: '\u{F582}', // SQUARE_FILL
                label: "Fill".into(),
                active: false,
            },
            SubToolbarItem::Separator,
            SubToolbarItem::ColorSwatch { id: "fill_color", color: 0x4488FF },
        ]
    }

    fn on_sub_toolbar_change(&mut self, _item_id: &str, _value: SubToolbarValue) {
        // style.filled / fill_color are stored in ObjectStyle, handled by canvas.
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
                    if bbox.w > 2.0 && bbox.h > 2.0 {
                        ToolAction::ObjectCreated(DrawObject {
                            id: 0,
                            tool_id: self.id(),
                            points: pts,
                            bbox,
                            style: style.clone(),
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
            render_shape(self.kind, s, e, style, pixmap, offset);
        }
    }

    fn render_object(&self, obj: &DrawObject, pixmap: &mut Pixmap, offset: (f32, f32)) {
        if obj.points.len() >= 2 {
            let kind = match obj.tool_id {
                "ellipse" => ShapeKind::Ellipse,
                "round_rect" => ShapeKind::RoundRect,
                _ => ShapeKind::Rectangle,
            };
            render_shape(kind, obj.points[0], obj.points[1], &obj.style, pixmap, offset);
        }
    }

    fn stroke_width(&self) -> f32 { self.remembered_stroke_width }
    fn set_stroke_width(&mut self, w: f32) { self.remembered_stroke_width = w.clamp(1.0, 50.0); }

    fn reset(&mut self) {
        self.start = None;
        self.end = None;
    }
}

fn render_shape(
    kind: ShapeKind,
    s: Point, e: Point,
    style: &ObjectStyle,
    pixmap: &mut Pixmap,
    offset: (f32, f32),
) {
    let x0 = s.x.min(e.x) - offset.0;
    let y0 = s.y.min(e.y) - offset.1;
    let x1 = s.x.max(e.x) - offset.0;
    let y1 = s.y.max(e.y) - offset.1;
    let w = x1 - x0;
    let h = y1 - y0;
    if w < 1.0 || h < 1.0 { return; }

    let color = color_from_u32(style.color, style.opacity);

    let path = match kind {
        ShapeKind::Rectangle => {
            let mut pb = PathBuilder::new();
            pb.move_to(x0, y0);
            pb.line_to(x1, y0);
            pb.line_to(x1, y1);
            pb.line_to(x0, y1);
            pb.close();
            pb.finish()
        }
        ShapeKind::Ellipse => {
            build_ellipse_path(x0, y0, w, h)
        }
        ShapeKind::RoundRect => {
            build_round_rect_path(x0, y0, w, h, style.corner_radius)
        }
    };

    let Some(path) = path else { return };

    if style.filled {
        let fill_c = style.fill_color.unwrap_or(style.color);
        let mut paint = Paint::default();
        paint.set_color(color_from_u32(fill_c, style.opacity * 0.3));
        paint.anti_alias = true;
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }

    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke { width: style.stroke_width, ..Stroke::default() };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn build_ellipse_path(x: f32, y: f32, w: f32, h: f32) -> Option<tiny_skia::Path> {
    let cx = x + w / 2.0;
    let cy = y + h / 2.0;
    let rx = w / 2.0;
    let ry = h / 2.0;
    // Approximate ellipse with 4 cubic beziers
    let k = 0.5522848;
    let ox = rx * k;
    let oy = ry * k;

    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - ry);
    pb.cubic_to(cx + ox, cy - ry, cx + rx, cy - oy, cx + rx, cy);
    pb.cubic_to(cx + rx, cy + oy, cx + ox, cy + ry, cx, cy + ry);
    pb.cubic_to(cx - ox, cy + ry, cx - rx, cy + oy, cx - rx, cy);
    pb.cubic_to(cx - rx, cy - oy, cx - ox, cy - ry, cx, cy - ry);
    pb.close();
    pb.finish()
}

fn build_round_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = 0.5522848 * r;

    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn color_from_u32(c: u32, opacity: f32) -> Color {
    let r = ((c >> 16) & 0xFF) as f32 / 255.0;
    let g = ((c >> 8) & 0xFF) as f32 / 255.0;
    let b = (c & 0xFF) as f32 / 255.0;
    Color::from_rgba(r, g, b, opacity).unwrap_or(Color::BLACK)
}
