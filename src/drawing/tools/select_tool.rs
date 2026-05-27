// Selection tool — select, move, resize existing drawing objects.

use tiny_skia::Pixmap;
use crate::drawing::tool::*;

pub struct SelectTool {
    drag_start: Option<Point>,
    last_pos: Option<Point>,
}

impl SelectTool {
    pub fn new() -> Self {
        Self {
            drag_start: None,
            last_pos: None,
        }
    }
}

impl DrawingTool for SelectTool {
    fn id(&self) -> &'static str { "select" }
    fn display_name(&self) -> &str { "Select" }
    fn icon(&self) -> char { '\u{F2E3}' } // CURSOR
    fn category(&self) -> ToolCategory { ToolCategory::Selection }
    fn creates_selectable_objects(&self) -> bool { false }

    fn handle_input(&mut self, input: ToolInput, _style: &ObjectStyle) -> ToolAction {
        match input {
            ToolInput::PointerDown { pos, button: PointerButton::Left } => {
                self.drag_start = Some(pos);
                self.last_pos = Some(pos);
                ToolAction::Select(0)
            }
            ToolInput::PointerMove { pos } => {
                if self.drag_start.is_some() {
                    self.last_pos = Some(pos);
                    return ToolAction::PreviewChanged;
                }
                ToolAction::None
            }
            ToolInput::PointerUp { button: PointerButton::Left, .. } => {
                self.drag_start = None;
                self.last_pos = None;
                ToolAction::None
            }
            _ => ToolAction::None,
        }
    }

    fn render_preview(&self, _pixmap: &mut Pixmap, _style: &ObjectStyle, _offset: (f32, f32)) {
        // No preview for selection tool.
    }

    fn render_object(&self, _obj: &DrawObject, _pixmap: &mut Pixmap, _offset: (f32, f32)) {
        // Selection tool doesn't create objects.
    }

    fn reset(&mut self) {
        self.drag_start = None;
        self.last_pos = None;
    }
}
