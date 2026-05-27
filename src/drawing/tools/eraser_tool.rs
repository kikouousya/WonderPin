// Eraser tool — removes objects that the stroke path intersects.

use tiny_skia::Pixmap;
use crate::drawing::tool::*;

pub struct EraserTool {
    points: Vec<Point>,
    drawing: bool,
    remembered_stroke_width: f32,
}

impl EraserTool {
    pub fn new() -> Self { Self { points: Vec::new(), drawing: false, remembered_stroke_width: 20.0 } }
}

impl DrawingTool for EraserTool {
    fn id(&self) -> &'static str { "eraser" }
    fn display_name(&self) -> &str { "Eraser" }
    fn icon(&self) -> char { '\u{F331}' } // ERASER
    fn category(&self) -> ToolCategory { ToolCategory::Effect }

    fn creates_selectable_objects(&self) -> bool { false }

    fn handle_input(&mut self, input: ToolInput, _style: &ObjectStyle) -> ToolAction {
        match input {
            ToolInput::PointerDown { pos, button: PointerButton::Left } => {
                self.drawing = true;
                self.points.clear();
                self.points.push(pos);
                ToolAction::PreviewChanged
            }
            ToolInput::PointerMove { pos } => {
                if self.drawing {
                    self.points.push(pos);
                    ToolAction::PreviewChanged
                } else {
                    ToolAction::None
                }
            }
            ToolInput::PointerUp { pos, .. } => {
                if self.drawing {
                    self.drawing = false;
                    self.points.push(pos);
                    // The canvas will check which objects intersect with these points.
                    self.points.clear();
                }
                ToolAction::None
            }
            _ => ToolAction::None,
        }
    }

    fn render_preview(&self, _pixmap: &mut Pixmap, _style: &ObjectStyle, _offset: (f32, f32)) {
        // Eraser preview is just the cursor circle (handled elsewhere).
    }

    fn render_object(&self, _obj: &DrawObject, _pixmap: &mut Pixmap, _offset: (f32, f32)) {
        // Eraser doesn't create persistent objects.
    }

    fn stroke_width(&self) -> f32 { self.remembered_stroke_width }
    fn set_stroke_width(&mut self, w: f32) { self.remembered_stroke_width = w.clamp(4.0, 60.0); }

    fn reset(&mut self) {
        self.points.clear();
        self.drawing = false;
    }
}
