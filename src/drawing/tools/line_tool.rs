// Line / Arrow tool.

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
use crate::drawing::tool::*;

pub struct LineTool {
    start: Option<Point>,
    end: Option<Point>,
    remembered_stroke_width: f32,
    arrow_style_idx: usize,
    line_style_idx: usize,
}

impl LineTool {
    pub fn new() -> Self { Self { start: None, end: None, remembered_stroke_width: 3.0, arrow_style_idx: 0, line_style_idx: 0 } }
}

impl DrawingTool for LineTool {
    fn id(&self) -> &'static str { "line" }
    fn display_name(&self) -> &str { "Line / Arrow" }
    fn icon(&self) -> char { '\u{F138}' } // ARROW_RIGHT

    fn category(&self) -> ToolCategory { ToolCategory::Line }

    fn sub_toolbar(&self) -> Vec<SubToolbarItem> {
        vec![
            SubToolbarItem::Dropdown {
                id: "arrow_style",
                label: "Arrow".into(),
                options: vec![
                    "None".into(), "Sharp".into(), "Open".into(),
                    "Reverse".into(), "Double".into(), "SharpenedTail".into(),
                ],
                selected: self.arrow_style_idx,
            },
            SubToolbarItem::Separator,
            SubToolbarItem::Dropdown {
                id: "line_style",
                label: "Line".into(),
                options: vec!["Solid".into(), "Dashed".into(), "Dotted".into()],
                selected: self.line_style_idx,
            },
        ]
    }

    fn on_sub_toolbar_change(&mut self, item_id: &str, value: SubToolbarValue) {
        if let SubToolbarValue::Index(idx) = value {
            match item_id {
                "arrow_style" => self.arrow_style_idx = idx,
                "line_style" => self.line_style_idx = idx,
                _ => {}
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
                    if s.distance_to(&pos) > 3.0 {
                        let pts = vec![s, pos];
                        let bbox = BBox::from_points(&pts);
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
            render_line_arrow(s, e, style, pixmap, offset);
        }
    }

    fn render_object(&self, obj: &DrawObject, pixmap: &mut Pixmap, offset: (f32, f32)) {
        if obj.points.len() >= 2 {
            render_line_arrow(obj.points[0], obj.points[1], &obj.style, pixmap, offset);
        }
    }

    fn stroke_width(&self) -> f32 { self.remembered_stroke_width }
    fn set_stroke_width(&mut self, w: f32) { self.remembered_stroke_width = w.clamp(1.0, 50.0); }

    fn reset(&mut self) {
        self.start = None;
        self.end = None;
    }
}

fn render_line_arrow(
    s: Point, e: Point,
    style: &ObjectStyle,
    pixmap: &mut Pixmap,
    offset: (f32, f32),
) {
    let x0 = s.x - offset.0;
    let y0 = s.y - offset.1;
    let x1 = e.x - offset.0;
    let y1 = e.y - offset.1;

    let color = color_from_u32(style.color, style.opacity);

    // Line
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;

        let mut stroke = Stroke { width: style.stroke_width, ..Stroke::default() };
        match style.line_style {
            LineStyleKind::Dashed => {
                stroke.dash = tiny_skia::StrokeDash::new(
                    vec![style.stroke_width * 3.0, style.stroke_width * 2.0], 0.0,
                );
            }
            LineStyleKind::Dotted => {
                stroke.dash = tiny_skia::StrokeDash::new(
                    vec![style.stroke_width, style.stroke_width * 2.0], 0.0,
                );
            }
            _ => {}
        }

        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    // Arrow head
    if style.arrow_style != ArrowStyleKind::None {
        draw_arrow_head(pixmap, x0, y0, x1, y1, style, color);
    }
    if matches!(style.arrow_style, ArrowStyleKind::Double | ArrowStyleKind::Reverse) {
        draw_arrow_head(pixmap, x1, y1, x0, y0, style, color);
    }
}

fn draw_arrow_head(
    pixmap: &mut Pixmap,
    _x0: f32, _y0: f32,
    x1: f32, y1: f32,
    style: &ObjectStyle,
    color: Color,
) {
    let dx = x1 - _x0;
    let dy = y1 - _y0;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 { return; }

    let arrow_len = (style.stroke_width * 4.0).max(12.0);
    let arrow_angle = 0.45_f32; // ~26 degrees

    let ux = dx / len;
    let uy = dy / len;

    let px = -uy;
    let py = ux;

    let ax = x1 - ux * arrow_len;
    let ay = y1 - uy * arrow_len;

    let p1x = ax + px * arrow_len * arrow_angle;
    let p1y = ay + py * arrow_len * arrow_angle;
    let p2x = ax - px * arrow_len * arrow_angle;
    let p2y = ay - py * arrow_len * arrow_angle;

    let mut pb = PathBuilder::new();
    pb.move_to(x1, y1);
    pb.line_to(p1x, p1y);
    pb.line_to(p2x, p2y);
    pb.close();

    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;

        match style.arrow_style {
            ArrowStyleKind::Open => {
                let stroke = Stroke { width: style.stroke_width, ..Stroke::default() };
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
            _ => {
                pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
    }
}

fn color_from_u32(c: u32, opacity: f32) -> Color {
    let r = ((c >> 16) & 0xFF) as f32 / 255.0;
    let g = ((c >> 8) & 0xFF) as f32 / 255.0;
    let b = (c & 0xFF) as f32 / 255.0;
    Color::from_rgba(r, g, b, opacity).unwrap_or(Color::BLACK)
}
