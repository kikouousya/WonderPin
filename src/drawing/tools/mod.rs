// Concrete drawing tool implementations.

mod select_tool;
mod shape_tool;
mod line_tool;
mod pen_tool;
mod eraser_tool;
mod mosaic_tool;
mod text_tool;

pub use select_tool::SelectTool;
pub use shape_tool::ShapeTool;
pub use line_tool::LineTool;
pub use pen_tool::PenTool;
pub use eraser_tool::EraserTool;
pub use mosaic_tool::MosaicTool;
pub use text_tool::TextTool;
pub use text_tool::{hit_test_text_char_index, cursor_x_for_char_index, render_text_cursor_and_selection};

use super::tool::*;

/// Create a default `ToolRegistry` with all built-in tools.
pub fn default_registry() -> ToolRegistry {
    let mut reg = ToolRegistry::new();
    // Index 0: select tool (always first)
    reg.register(Box::new(SelectTool::new()));
    reg.register(Box::new(ShapeTool::rectangle()));
    reg.register(Box::new(ShapeTool::ellipse()));
    reg.register(Box::new(ShapeTool::round_rect()));
    reg.register(Box::new(LineTool::new()));
    reg.register(Box::new(PenTool::new()));
    reg.register(Box::new(EraserTool::new()));
    reg.register(Box::new(MosaicTool::new()));
    reg.register(Box::new(TextTool::new()));
    reg
}
