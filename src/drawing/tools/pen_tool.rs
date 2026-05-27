// Freehand pen tool with smoothing.

use tiny_skia::{Color, Paint, PathBuilder, Pixmap, Stroke, Transform};
use crate::drawing::tool::*;

pub struct PenTool {
    points: Vec<Point>,
    drawing: bool,
    remembered_stroke_width: f32,
    remembered_opacity: f32,
}

impl PenTool {
    pub fn new() -> Self { Self { points: Vec::new(), drawing: false, remembered_stroke_width: 3.0, remembered_opacity: 1.0 } }
}

impl DrawingTool for PenTool {
    fn id(&self) -> &'static str { "pen" }
    fn display_name(&self) -> &str { "Pen" }
    fn icon(&self) -> char { '\u{F4CB}' } // pencil
    fn category(&self) -> ToolCategory { ToolCategory::Freehand }

    fn sub_toolbar(&self) -> Vec<SubToolbarItem> {
        vec![
            SubToolbarItem::Slider {
                id: "opacity",
                label: "Opacity".into(),
                min: 0.05,
                max: 1.0,
                value: self.remembered_opacity,
            },
        ]
    }

    fn on_sub_toolbar_change(&mut self, item_id: &str, value: SubToolbarValue) {
        if item_id == "opacity" {
            if let SubToolbarValue::Float(v) = value {
                self.remembered_opacity = v;
            }
        }
    }

    fn handle_input(&mut self, input: ToolInput, style: &ObjectStyle) -> ToolAction {
        match input {
            ToolInput::PointerDown { pos, button: PointerButton::Left } => {
                self.drawing = true;
                self.points.clear();
                self.points.push(pos);
                ToolAction::PreviewChanged
            }
            ToolInput::PointerMove { pos } => {
                if self.drawing {
                    // Keep points at moderate density for smooth Catmull-Rom splines.
                    if let Some(last) = self.points.last().copied() {
                        let dist = last.distance_to(&pos);
                        if dist < 0.5 {
                            return ToolAction::None;
                        }

                        // Interpolate extra points for fast cursor movement.
                        let steps = (dist / 2.0).floor() as i32;
                        if steps > 1 {
                            for i in 1..steps {
                                let t = i as f32 / steps as f32;
                                self.points.push(Point::new(
                                    last.x + (pos.x - last.x) * t,
                                    last.y + (pos.y - last.y) * t,
                                ));
                            }
                        }
                    }
                    self.points.push(pos);
                    ToolAction::PreviewChanged
                } else {
                    ToolAction::None
                }
            }
            ToolInput::PointerUp { pos, button: PointerButton::Left } => {
                if self.drawing {
                    self.drawing = false;
                    self.points.push(pos);
                    if self.points.len() >= 2 {
                        let bbox = BBox::from_points(&self.points);
                        let pts = std::mem::take(&mut self.points);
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
                        self.points.clear();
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
        render_pen_stroke(&self.points, style, pixmap, offset);
    }

    fn render_object(&self, obj: &DrawObject, pixmap: &mut Pixmap, offset: (f32, f32)) {
        render_pen_stroke(&obj.points, &obj.style, pixmap, offset);
    }

    fn stroke_width(&self) -> f32 { self.remembered_stroke_width }
    fn set_stroke_width(&mut self, w: f32) { self.remembered_stroke_width = w.clamp(1.0, 50.0); }

    fn reset(&mut self) {
        self.points.clear();
        self.drawing = false;
    }
}

fn render_pen_stroke(points: &[Point], style: &ObjectStyle, pixmap: &mut Pixmap, offset: (f32, f32)) {
    if points.len() < 2 { return; }

    let mut pb = PathBuilder::new();
    pb.move_to(points[0].x - offset.0, points[0].y - offset.1);

    if points.len() == 2 {
        // Just two points: draw a straight line.
        pb.line_to(points[1].x - offset.0, points[1].y - offset.1);
    } else {
        // Use Catmull-Rom spline converted to cubic bezier for smooth curves.
        // Process each segment between adjacent points.
        for i in 0..points.len() - 1 {
            let p0 = if i > 0 { &points[i - 1] } else { &points[0] };
            let p1 = &points[i];
            let p2 = &points[i + 1];
            let p3 = if i + 2 < points.len() { &points[i + 2] } else { &points[points.len() - 1] };

            // Catmull-Rom to cubic bezier control points (tension = 0, alpha = 0.5).
            let cp1x = p1.x + (p2.x - p0.x) / 6.0;
            let cp1y = p1.y + (p2.y - p0.y) / 6.0;
            let cp2x = p2.x - (p3.x - p1.x) / 6.0;
            let cp2y = p2.y - (p3.y - p1.y) / 6.0;

            pb.cubic_to(
                cp1x - offset.0, cp1y - offset.1,
                cp2x - offset.0, cp2y - offset.1,
                p2.x - offset.0, p2.y - offset.1,
            );
        }
    }

    let Some(path) = pb.finish() else { return };

    let color = color_from_u32(style.color, style.opacity);
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;

    let stroke = Stroke {
        width: style.stroke_width,
        line_cap: tiny_skia::LineCap::Round,
        line_join: tiny_skia::LineJoin::Round,
        ..Stroke::default()
    };

    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn color_from_u32(c: u32, opacity: f32) -> Color {
    let r = ((c >> 16) & 0xFF) as f32 / 255.0;
    let g = ((c >> 8) & 0xFF) as f32 / 255.0;
    let b = (c & 0xFF) as f32 / 255.0;
    Color::from_rgba(r, g, b, opacity).unwrap_or(Color::BLACK)
}
