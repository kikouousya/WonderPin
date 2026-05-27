// File: src/capture/capture_renderer.rs
//
// tiny-skia based renderer for capture overlay UI.

use std::cell::RefCell;
use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::components::icon_font as icon_font_mod;
use crate::t;
use crate::components::icon_font::icons;
use crate::drawing::tool::{DrawCanvas, DrawObject, ObjectStyle, SubToolbarItem, ToolRegistry};

use super::capture_session::ScreenCapture;
use super::capture_types::{CaptureSessionPhase, ColorDisplayMode, PixelColor, ScreenRect};
use super::overlay::CaptureOverlay;

// ─── Render context ──────────────────────────────────────────────────

pub struct RenderContext<'a> {
    pub selection: Option<ScreenRect>,
    pub cursor: Option<(i32, i32)>,
    pub pixel: Option<PixelColor>,
    pub color_mode: ColorDisplayMode,
    pub screen_capture: Option<&'a ScreenCapture>,
    pub phase: CaptureSessionPhase,
    pub show_magnifier: bool,
    pub magnifier_size: u32,
    pub cursor_visible: bool,
    /// Drawing canvas reference (for annotating phase).
    pub canvas: Option<&'a DrawCanvas>,
    /// Tool registry reference (for toolbar rendering).
    pub tools: Option<&'a ToolRegistry>,
    /// Currently active tool index.
    pub active_tool_index: usize,
    /// Current drawing style (for brush preview).
    pub draw_style: Option<&'a ObjectStyle>,
    pub palette: Option<&'a [u32]>,
    /// Currently active text object being edited (for caret rendering).
    pub active_text_id: Option<u64>,
    /// DPI scale of the monitor being rendered (1.0 = 96 DPI, 1.5 = 144 DPI, etc).
    pub dpi_scale: f32,
}

// ─── Font loading ────────────────────────────────────────────────────

static UI_FONT: OnceLock<FontRef<'static>> = OnceLock::new();
static ICON_FONT: OnceLock<FontRef<'static>> = OnceLock::new();
static ICON_FONT_DATA: OnceLock<Vec<u8>> = OnceLock::new();

fn ui_font() -> &'static FontRef<'static> {
    UI_FONT.get_or_init(|| {
        let font_data = include_bytes!("../assets/msyh.ttc");
        FontRef::try_from_slice_and_index(font_data, 0).expect("failed to load UI font")
    })
}

fn icon_font() -> &'static FontRef<'static> {
    ICON_FONT.get_or_init(|| {
        let data = ICON_FONT_DATA.get_or_init(|| {
            let woff_data = include_bytes!("../assets/bootstrap-icons.woff");
            icon_font_mod::woff_to_sfnt(woff_data).expect("failed to decode bootstrap-icons WOFF")
        });
        FontRef::try_from_slice(data).expect("failed to load icon font")
    })
}

// ─── Pixel-level drawing helpers ─────────────────────────────────────

fn fill_rect_raw(data: &mut [u8], pw: i32, ph: i32, x: i32, y: i32, w: i32, h: i32, r: u8, g: u8, b: u8, a: u8) {
    let stride = pw as usize;
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(pw);
    let y1 = (y + h).min(ph);
    for py in y0..y1 {
        for px in x0..x1 {
            let idx = (py as usize * stride + px as usize) * 4;
            data[idx]     = r;
            data[idx + 1] = g;
            data[idx + 2] = b;
            data[idx + 3] = a;
        }
    }
}

/// Render text using ab_glyph into a raw pixel buffer. Returns the drawn width.
fn draw_text(
    data: &mut [u8], pw: i32, ph: i32,
    text: &str, x: i32, y: i32,
    font_size: f32,
    r: u8, g: u8, b: u8,
    font: &FontRef,
) -> i32 {
    let scale = PxScale::from(font_size);
    let scaled = font.as_scaled(scale);
    let ascent = scaled.ascent();
    let stride = pw as usize;
    let mut cursor_x = x as f32;
    let mut prev_glyph_id = None;

    for ch in text.chars() {
        let glyph_id = scaled.glyph_id(ch);
        if let Some(prev) = prev_glyph_id {
            cursor_x += scaled.kern(prev, glyph_id);
        }
        prev_glyph_id = Some(glyph_id);

        let glyph = ab_glyph::Glyph {
            id: glyph_id,
            scale,
            position: ab_glyph::point(cursor_x, y as f32 + ascent),
        };

        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                if px >= 0 && px < pw && py >= 0 && py < ph {
                    let alpha = (coverage * 255.0) as u16;
                    if alpha == 0 { return; }
                    let idx = (py as usize * stride + px as usize) * 4;
                    let inv = 255 - alpha;
                    data[idx]     = ((r as u16 * alpha + data[idx]     as u16 * inv) / 255) as u8;
                    data[idx + 1] = ((g as u16 * alpha + data[idx + 1] as u16 * inv) / 255) as u8;
                    data[idx + 2] = ((b as u16 * alpha + data[idx + 2] as u16 * inv) / 255) as u8;
                    data[idx + 3] = data[idx + 3].max(alpha as u8);
                }
            });
        }

        cursor_x += scaled.h_advance(glyph_id);
    }

    (cursor_x - x as f32).ceil() as i32
}

/// Measure text width using ab_glyph.
fn measure_text(text: &str, font_size: f32, font: &FontRef) -> i32 {
    let scale = PxScale::from(font_size);
    let scaled = font.as_scaled(scale);
    let mut w = 0.0f32;
    let mut prev_glyph_id = None;
    for ch in text.chars() {
        let glyph_id = scaled.glyph_id(ch);
        if let Some(prev) = prev_glyph_id {
            w += scaled.kern(prev, glyph_id);
        }
        prev_glyph_id = Some(glyph_id);
        w += scaled.h_advance(glyph_id);
    }
    w.ceil() as i32
}

/// Render an icon glyph (from bootstrap-icons) centered in a rect.
fn draw_icon_centered(
    data: &mut [u8], pw: i32, ph: i32,
    icon_char: char,
    cx: i32, cy: i32, icon_size: f32,
    r: u8, g: u8, b: u8,
) {
    let font = icon_font();
    let scale = PxScale::from(icon_size);
    let scaled = font.as_scaled(scale);
    let glyph_id = scaled.glyph_id(icon_char);
    let h_advance = scaled.h_advance(glyph_id);
    let ascent = scaled.ascent();
    let descent = scaled.descent();
    let glyph_h = ascent - descent;

    let gx = cx as f32 - h_advance / 2.0;
    let gy = cy as f32 - glyph_h / 2.0;

    let glyph = ab_glyph::Glyph {
        id: glyph_id,
        scale,
        position: ab_glyph::point(gx, gy + ascent),
    };

    let stride = pw as usize;
    if let Some(outlined) = font.outline_glyph(glyph) {
        let bounds = outlined.px_bounds();
        outlined.draw(|ox, oy, coverage| {
            let px = bounds.min.x as i32 + ox as i32;
            let py = bounds.min.y as i32 + oy as i32;
            if px >= 0 && px < pw && py >= 0 && py < ph {
                let alpha = (coverage * 255.0) as u16;
                if alpha == 0 { return; }
                let idx = (py as usize * stride + px as usize) * 4;
                let inv = 255 - alpha;
                data[idx]     = ((r as u16 * alpha + data[idx]     as u16 * inv) / 255) as u8;
                data[idx + 1] = ((g as u16 * alpha + data[idx + 1] as u16 * inv) / 255) as u8;
                data[idx + 2] = ((b as u16 * alpha + data[idx + 2] as u16 * inv) / 255) as u8;
                data[idx + 3] = data[idx + 3].max(alpha as u8);
            }
        });
    }
}

/// Draw a filled circle into the raw pixel buffer.
fn draw_filled_circle(data: &mut [u8], pw: i32, ph: i32, cx: f32, cy: f32, radius: f32, r: u8, g: u8, b: u8, a: u8) {
    let r2 = radius * radius;
    let x0 = (cx - radius - 1.0).floor().max(0.0) as i32;
    let y0 = (cy - radius - 1.0).floor().max(0.0) as i32;
    let x1 = (cx + radius + 1.0).ceil().min(pw as f32) as i32;
    let y1 = (cy + radius + 1.0).ceil().min(ph as f32) as i32;
    let stride = pw as usize;
    for py in y0..y1 {
        for px in x0..x1 {
            let dx = px as f32 + 0.5 - cx;
            let dy = py as f32 + 0.5 - cy;
            let dist2 = dx * dx + dy * dy;
            if dist2 <= r2 {
                let idx = (py as usize * stride + px as usize) * 4;
                let alpha = a as u16;
                let inv = 255 - alpha;
                data[idx]     = ((r as u16 * alpha + data[idx]     as u16 * inv) / 255) as u8;
                data[idx + 1] = ((g as u16 * alpha + data[idx + 1] as u16 * inv) / 255) as u8;
                data[idx + 2] = ((b as u16 * alpha + data[idx + 2] as u16 * inv) / 255) as u8;
                data[idx + 3] = data[idx + 3].max(a);
            }
        }
    }
}

pub struct CaptureRenderer {
    /// Cached pixmaps keyed by (width, height).  Reused across frames to
    /// avoid the per-frame multi-megabyte allocation that was the dominant
    /// cost in the capture overlay render path on multi-monitor setups.
    pixmap_cache: RefCell<Vec<Pixmap>>,
}

impl CaptureRenderer {
    pub fn new() -> Self {
        Self {
            pixmap_cache: RefCell::new(Vec::new()),
        }
    }

    /// Take a cached pixmap for the given dimensions, allocating only if
    /// none of the cached entries match.  The pixel buffer is cleared by
    /// the caller's first blit; we just reuse the allocation.
    fn take_pixmap(&self, w: u32, h: u32) -> Option<Pixmap> {
        let mut cache = self.pixmap_cache.borrow_mut();
        if let Some(pos) = cache.iter().position(|p| p.width() == w && p.height() == h) {
            let mut pm = cache.swap_remove(pos);
            // Zero the buffer so transparent regions don't leak previous frame.
            pm.data_mut().fill(0);
            Some(pm)
        } else {
            Pixmap::new(w, h)
        }
    }

    fn return_pixmap(&self, pm: Pixmap) {
        let mut cache = self.pixmap_cache.borrow_mut();
        // Keep at most one pixmap per unique size.
        if !cache.iter().any(|p| p.width() == pm.width() && p.height() == pm.height()) {
            cache.push(pm);
        }
    }

    pub fn render_to_overlay(
        &self,
        overlay: &CaptureOverlay,
        ctx: &RenderContext,
    ) {
        // Determine which monitor contains the cursor (for magnifier).
        let cursor_monitor_idx = ctx.cursor.and_then(|(cx, cy)| overlay.window_at(cx, cy));

        for (win_idx, win) in overlay.windows.iter().enumerate() {
            let mon = &win.monitor_info;
            let mon_w = mon.w as u32;
            let mon_h = mon.h as u32;

            // Performance: skip re-rendering monitors that don't contain cursor
            // or selection when only cursor position changed (magnifier / crosshair).
            let cursor_on_this_mon = cursor_monitor_idx == Some(win_idx);
            let selection_on_this_mon = ctx.selection.map_or(false, |s| {
                let sn = s.normalized();
                sn.x < mon.x + mon.w && sn.x + sn.w > mon.x &&
                sn.y < mon.y + mon.h && sn.y + sn.h > mon.y
            });

            // In selecting phase with magnifier, skip monitors without cursor or selection.
            if ctx.phase == CaptureSessionPhase::Selecting
                && ctx.cursor.is_some()
                && !cursor_on_this_mon
                && !selection_on_this_mon
            {
                continue;
            }

            // In locked/annotating phases, only monitors intersecting selection need redraw.
            if (ctx.phase == CaptureSessionPhase::Locked || ctx.phase == CaptureSessionPhase::Annotating)
                && ctx.selection.is_some()
                && !selection_on_this_mon
            {
                continue;
            }

            let mut pixmap = match self.take_pixmap(mon_w, mon_h) {
                Some(p) => p,
                None => continue,
            };

            // 1. Blit the pre-captured screenshot into the pixmap.
            if let Some(cap) = ctx.screen_capture {
                self.blit_screen_capture(&mut pixmap, cap, mon.x, mon.y, mon.w, mon.h);
            }

            // 2. Dim the entire pixmap.
            self.draw_dim(&mut pixmap);

            // 3. Restore un-dimmed pixels inside the selection rectangle.
            if let (Some(rect), Some(cap)) = (ctx.selection, ctx.screen_capture) {
                self.restore_selection(&mut pixmap, cap, rect, mon.x, mon.y, mon.w, mon.h);
            }

            // 4. Draw selection border.
            if let Some(rect) = ctx.selection {
                self.draw_selection_border(&mut pixmap, rect, (mon.x, mon.y));
            }

            // 5. Draw size label near selection.
            if let Some(rect) = ctx.selection {
                self.draw_size_label(&mut pixmap, rect, (mon.x, mon.y), mon.scale);
            }

            // 6. Draw crosshair (only if cursor visible and on this monitor).
            if ctx.cursor_visible && cursor_on_this_mon {
                if let Some((cx, cy)) = ctx.cursor {
                    self.draw_crosshair(&mut pixmap, cx - mon.x, cy - mon.y);
                }
            }

            // 7. Draw magnifier + coordinate/color HUD near cursor — ONLY on the cursor's monitor.
            if cursor_on_this_mon {
                if let (Some((cx, cy)), Some(cap)) = (ctx.cursor, ctx.screen_capture) {
                    if ctx.show_magnifier {
                        self.draw_magnifier(
                            &mut pixmap,
                            cap,
                            cx, cy,
                            mon.x, mon.y,
                            ctx.magnifier_size,
                            ctx.pixel.unwrap_or_default(),
                            ctx.color_mode,
                            mon.scale,
                        );
                    } else if let Some(px) = ctx.pixel {
                        self.draw_color_hud(&mut pixmap, cx - mon.x, cy - mon.y, px, ctx.color_mode, mon.scale);
                    }
                }
            }

            // 8. Draw operation hints at bottom-left.
            self.draw_hints(&mut pixmap, ctx.phase, mon.w, mon.h, ctx.tools, ctx.active_tool_index, mon.scale);

            // 9. Annotating phase: render drawing objects + active tool preview.
            if ctx.phase == CaptureSessionPhase::Annotating || ctx.phase == CaptureSessionPhase::Locked {
                if let (Some(rect), Some(canvas), Some(tools)) =
                    (ctx.selection, ctx.canvas, ctx.tools)
                {
                    let offset = (mon.x as f32 - rect.x as f32, mon.y as f32 - rect.y as f32);
                    // Render committed objects.
                    for obj in &canvas.objects {
                        self.render_draw_object(obj, tools, &mut pixmap, offset);
                    }
                    // Render active tool preview.
                    if let Some(style) = ctx.draw_style {
                        tools.active().render_preview(&mut pixmap, style, offset);
                    }
                    // Render selection handles on selected objects.
                    for obj in &canvas.objects {
                        if obj.selected {
                            self.draw_selection_handles(&mut pixmap, obj, offset);
                        }
                    }
                    // Render text editing caret and selection on active text object.
                    if let Some(text_id) = ctx.active_text_id {
                        if let Some(obj) = canvas.objects.iter().find(|o| o.id == text_id && o.tool_id == "text") {
                            let selection = canvas.text_selection_range();
                            crate::drawing::tools::render_text_cursor_and_selection(
                                obj,
                                canvas.text_cursor,
                                selection,
                                &mut pixmap,
                                offset,
                                true, // always show cursor (no blink in overlay)
                            );
                        }
                    }
                }
            }

            // 10. Draw toolbar (in Locked and Annotating phases).
            if (ctx.phase == CaptureSessionPhase::Locked || ctx.phase == CaptureSessionPhase::Annotating)
                && ctx.selection.is_some()
            {
                let rect = ctx.selection.unwrap();
                if let Some(tools) = ctx.tools {
                    let toolbar_layout = compute_toolbar_layout(rect, mon.x, mon.y, mon.w, mon.h, mon.scale);
                    self.draw_toolbar(
                        &mut pixmap,
                        tools,
                        ctx.active_tool_index,
                        &toolbar_layout,
                        ctx.canvas,
                        ctx.draw_style,
                        ctx.palette,
                    );
                }
            }

            // 11. Draw brush cursor preview (annotating phase).
            if ctx.phase == CaptureSessionPhase::Annotating {
                if let (Some((cx, cy)), Some(tools), Some(style)) =
                    (ctx.cursor, ctx.tools, ctx.draw_style)
                {
                    let lx = (cx - mon.x) as f32;
                    let ly = (cy - mon.y) as f32;
                    self.draw_brush_cursor(&mut pixmap, tools, style, lx, ly);
                }
            }

            win.present(&pixmap);
            self.return_pixmap(pixmap);
        }
    }

    /// Copy BGRA screen-capture data into the tiny-skia pixmap (premultiplied RGBA).
    fn blit_screen_capture(
        &self,
        pixmap: &mut Pixmap,
        cap: &ScreenCapture,
        mon_x: i32,
        mon_y: i32,
        mon_w: i32,
        mon_h: i32,
    ) {
        let dst = pixmap.data_mut();
        let src = &cap.bgra_data;
        let src_stride = cap.width as usize * 4;
        let dst_stride = mon_w as usize * 4;

        let ox = mon_x - cap.virtual_x;
        let oy = mon_y - cap.virtual_y;

        // Compute clipped row/col range to avoid per-pixel bounds checks.
        let y_start = 0.max(-oy) as usize;
        let y_end = (mon_h as usize).min((cap.height - oy) as usize);
        let x_start = 0.max(-ox) as usize;
        let x_end = (mon_w as usize).min((cap.width - ox) as usize);
        let row_pixels = if x_end > x_start { x_end - x_start } else { return };

        for dy in y_start..y_end {
            let sy = (oy + dy as i32) as usize;
            let src_row_base = sy * src_stride + (ox as usize + x_start) * 4;
            let dst_row_base = dy * dst_stride + x_start * 4;

            let src_row = &src[src_row_base..src_row_base + row_pixels * 4];
            let dst_row = &mut dst[dst_row_base..dst_row_base + row_pixels * 4];

            // Row-level BGRA → RGBA conversion (no per-pixel bounds check).
            for i in (0..row_pixels * 4).step_by(4) {
                dst_row[i]     = src_row[i + 2]; // R
                dst_row[i + 1] = src_row[i + 1]; // G
                dst_row[i + 2] = src_row[i];     // B
                dst_row[i + 3] = 255;             // A
            }
        }
    }

    fn draw_dim(&self, pixmap: &mut Pixmap) {
        // Dim pixels in-place: apply semi-transparent black (alpha ≈ 140/255).
        // Equivalent to compositing a black overlay but without allocating a second Pixmap.
        let data = pixmap.data_mut();
        for chunk in data.chunks_exact_mut(4) {
            chunk[0] = (chunk[0] as u16 * 115 / 255) as u8;
            chunk[1] = (chunk[1] as u16 * 115 / 255) as u8;
            chunk[2] = (chunk[2] as u16 * 115 / 255) as u8;
            // chunk[3] (alpha) stays 255
        }
    }

    /// Copy original (un-dimmed) screen-capture pixels back into the selection area.
    fn restore_selection(
        &self,
        pixmap: &mut Pixmap,
        cap: &ScreenCapture,
        rect: ScreenRect,
        mon_x: i32,
        mon_y: i32,
        mon_w: i32,
        mon_h: i32,
    ) {
        let local_x = rect.x - mon_x;
        let local_y = rect.y - mon_y;

        let start_x = local_x.max(0);
        let start_y = local_y.max(0);
        let end_x = (local_x + rect.w).min(mon_w);
        let end_y = (local_y + rect.h).min(mon_h);
        if start_x >= end_x || start_y >= end_y { return; }

        let dst = pixmap.data_mut();
        let src = &cap.bgra_data;
        let src_stride = cap.width as usize * 4;
        let dst_stride = mon_w as usize * 4;

        let cap_origin_x = rect.x - cap.virtual_x;
        let cap_origin_y = rect.y - cap.virtual_y;

        let row_pixels = (end_x - start_x) as usize;

        for dy in start_y..end_y {
            let sy = cap_origin_y + (dy - local_y);
            if sy < 0 || sy >= cap.height { continue; }
            let sx_start = cap_origin_x + (start_x - local_x);
            if sx_start < 0 || sx_start + row_pixels as i32 > cap.width { continue; }

            let src_base = (sy as usize) * src_stride + (sx_start as usize) * 4;
            let dst_base = (dy as usize) * dst_stride + (start_x as usize) * 4;

            let src_row = &src[src_base..src_base + row_pixels * 4];
            let dst_row = &mut dst[dst_base..dst_base + row_pixels * 4];

            for i in (0..row_pixels * 4).step_by(4) {
                dst_row[i]     = src_row[i + 2]; // R
                dst_row[i + 1] = src_row[i + 1]; // G
                dst_row[i + 2] = src_row[i];     // B
                dst_row[i + 3] = 255;             // A
            }
        }
    }

    fn draw_selection_border(&self, pixmap: &mut Pixmap, rect: ScreenRect, mon_origin: (i32, i32)) {
        let x = (rect.x - mon_origin.0) as f32;
        let y = (rect.y - mon_origin.1) as f32;
        let w = rect.w.max(1) as f32;
        let h = rect.h.max(1) as f32;

        let mut pb = PathBuilder::new();
        pb.move_to(x, y);
        pb.line_to(x + w, y);
        pb.line_to(x + w, y + h);
        pb.line_to(x, y + h);
        pb.close();

        if let Some(path) = pb.finish() {
            let mut stroke_paint = Paint::default();
            stroke_paint.set_color(Color::from_rgba8(0, 180, 255, 255));
            stroke_paint.anti_alias = true;

            let stroke = Stroke {
                width: 2.0,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &stroke_paint, &stroke, Transform::identity(), None);
        }
    }

    fn draw_crosshair(&self, pixmap: &mut Pixmap, x: i32, y: i32) {
        let x = x as f32;
        let y = y as f32;

        let mut pb = PathBuilder::new();
        pb.move_to(x - 12.0, y);
        pb.line_to(x + 12.0, y);
        pb.move_to(x, y - 12.0);
        pb.line_to(x, y + 12.0);

        if let Some(path) = pb.finish() {
            let mut paint = Paint::default();
            paint.set_color(Color::from_rgba8(255, 255, 255, 220));
            paint.anti_alias = true;
            let stroke = Stroke {
                width: 1.0,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }

    fn draw_color_hud(
        &self,
        pixmap: &mut Pixmap,
        cursor_x: i32,
        cursor_y: i32,
        pixel: PixelColor,
        mode: ColorDisplayMode,
        dpi_scale: f32,
    ) {
        let color_str = pixel.format(mode);
        let font = ui_font();
        let font_size = (14.0 * dpi_scale).round();
        let tw = measure_text(&color_str, font_size, font);
        let swatch_sz = (20.0 * dpi_scale).round() as i32;
        let hud_w = tw + swatch_sz + (28.0 * dpi_scale).round() as i32;
        let hud_h = (28.0 * dpi_scale).round() as i32;
        let pad = (4.0 * dpi_scale).round() as i32;

        let mut x = cursor_x + (16.0 * dpi_scale).round() as i32;
        let mut y = cursor_y + (16.0 * dpi_scale).round() as i32;
        let pw = pixmap.width() as i32;
        let ph = pixmap.height() as i32;
        if x + hud_w > pw { x = cursor_x - hud_w - (16.0 * dpi_scale).round() as i32; }
        if y + hud_h > ph { y = cursor_y - hud_h - (16.0 * dpi_scale).round() as i32; }

        {
            let data = pixmap.data_mut();
            fill_rect_raw(data, pw, ph, x, y, hud_w, hud_h, 30, 30, 30, 230);
            // Color swatch
            fill_rect_raw(data, pw, ph, x + pad, y + pad, swatch_sz, swatch_sz, pixel.r, pixel.g, pixel.b, 255);
            // Color text
            draw_text(data, pw, ph, &color_str, x + pad + swatch_sz + (6.0 * dpi_scale).round() as i32, y + pad + 2, font_size, 210, 210, 210, font);
        }

        // Border
        let mut pb = PathBuilder::new();
        if let Some(rect) = tiny_skia::Rect::from_xywh(x as f32, y as f32, hud_w as f32, hud_h as f32) {
            pb.push_rect(rect);
        }
        if let Some(path) = pb.finish() {
            let mut border = Paint::default();
            border.set_color(Color::from_rgba8(255, 255, 255, 100));
            let stroke = Stroke { width: 1.0, ..Stroke::default() };
            pixmap.stroke_path(&path, &border, &stroke, Transform::identity(), None);
        }
    }

    fn draw_magnifier(
        &self,
        pixmap: &mut Pixmap,
        cap: &ScreenCapture,
        cursor_x: i32,
        cursor_y: i32,
        mon_x: i32,
        mon_y: i32,
        magnifier_size: u32,
        pixel: PixelColor,
        color_mode: ColorDisplayMode,
        dpi_scale: f32,
    ) {
        let grid_cells = 11i32;
        let cell_size = (magnifier_size as f32 * dpi_scale).round() as i32 / grid_cells;
        if cell_size < 2 { return; }
        let half = grid_cells / 2;
        let mag_dim = cell_size * grid_cells;
        let text_h = (36.0 * dpi_scale).round() as i32;
        let total_h = mag_dim + text_h;
        let total_w = mag_dim;

        let lcx = cursor_x - mon_x;
        let lcy = cursor_y - mon_y;
        let pw = pixmap.width() as i32;
        let ph = pixmap.height() as i32;

        let offset = (24.0 * dpi_scale).round() as i32;
        let mut mx = lcx + offset;
        let mut my = lcy + offset;
        if mx + total_w + 4 > pw { mx = lcx - offset - total_w; }
        if my + total_h + 4 > ph { my = lcy - offset - total_h; }
        if mx < 2 { mx = 2; }
        if my < 2 { my = 2; }

        {
            let data = pixmap.data_mut();
            // Background
            fill_rect_raw(data, pw, ph, mx - 2, my - 2, total_w + 4, total_h + 4, 20, 20, 20, 240);

            // Pixel grid
            for row in 0..grid_cells {
                for col in 0..grid_cells {
                    let src_x = cursor_x + (col - half);
                    let src_y = cursor_y + (row - half);
                    let px = cap.pixel_at(src_x, src_y);
                    let cx = mx + col * cell_size;
                    let cy = my + row * cell_size;
                    fill_rect_raw(data, pw, ph, cx, cy, cell_size, cell_size, px.r, px.g, px.b, 255);
                }
            }

            // Grid lines
            for i in 0..=grid_cells {
                let gx = mx + i * cell_size;
                for gy in my.max(0)..(my + mag_dim).min(ph) {
                    if gx >= 0 && gx < pw {
                        let idx = (gy as usize * pw as usize + gx as usize) * 4;
                        data[idx] = 50; data[idx+1] = 50; data[idx+2] = 50; data[idx+3] = 255;
                    }
                }
                let gy = my + i * cell_size;
                for gx in mx.max(0)..(mx + mag_dim).min(pw) {
                    if gy >= 0 && gy < ph {
                        let idx = (gy as usize * pw as usize + gx as usize) * 4;
                        data[idx] = 50; data[idx+1] = 50; data[idx+2] = 50; data[idx+3] = 255;
                    }
                }
            }

            // Center cell crosshair (white border around center cell)
            let cx0 = mx + half * cell_size;
            let cy0 = my + half * cell_size;
            // Top and bottom edges
            for x in cx0.max(0)..(cx0 + cell_size + 1).min(pw) {
                for &y in &[cy0 - 1, cy0 + cell_size] {
                    if y >= 0 && y < ph {
                        let idx = (y as usize * pw as usize + x as usize) * 4;
                        data[idx] = 255; data[idx+1] = 255; data[idx+2] = 255; data[idx+3] = 255;
                    }
                }
            }
            // Left and right edges
            for y in cy0.max(0)..(cy0 + cell_size + 1).min(ph) {
                for &x in &[cx0 - 1, cx0 + cell_size] {
                    if x >= 0 && x < pw {
                        let idx = (y as usize * pw as usize + x as usize) * 4;
                        data[idx] = 255; data[idx+1] = 255; data[idx+2] = 255; data[idx+3] = 255;
                    }
                }
            }

            // Coordinate text
            let font = ui_font();
            let font_sz = (14.0 * dpi_scale).round();
            let pad = (4.0 * dpi_scale).round() as i32;
            let coord_str = format!("({}, {})", cursor_x, cursor_y);
            draw_text(data, pw, ph, &coord_str, mx + pad, my + mag_dim + pad, font_sz, 200, 200, 200, font);

            // Color text + swatch
            let color_str = pixel.format(color_mode);
            let line2_y = my + mag_dim + pad + font_sz as i32 + 2;
            draw_text(data, pw, ph, &color_str, mx + pad, line2_y, font_sz, 200, 200, 200, font);
            let swatch_dim = (14.0 * dpi_scale).round() as i32;
            let swatch_x = mx + total_w - swatch_dim - pad;
            let swatch_y = my + mag_dim + (text_h - swatch_dim) / 2;
            fill_rect_raw(data, pw, ph, swatch_x, swatch_y, swatch_dim, swatch_dim, pixel.r, pixel.g, pixel.b, 255);
        }

        // Magnifier border
        let mut pb = PathBuilder::new();
        if let Some(rect) = tiny_skia::Rect::from_xywh(
            (mx - 2) as f32, (my - 2) as f32,
            (total_w + 4) as f32, (total_h + 4) as f32,
        ) {
            pb.push_rect(rect);
        }
        if let Some(path) = pb.finish() {
            let mut border = Paint::default();
            border.set_color(Color::from_rgba8(100, 180, 255, 200));
            let stroke = Stroke { width: (1.5 * dpi_scale), ..Stroke::default() };
            pixmap.stroke_path(&path, &border, &stroke, Transform::identity(), None);
        }
    }

    fn draw_size_label(&self, pixmap: &mut Pixmap, rect: ScreenRect, mon_origin: (i32, i32), dpi_scale: f32) {
        let rect = rect.normalized();
        let label = format!("{}x{}", rect.w, rect.h);
        let font = ui_font();
        let font_size = (14.0 * dpi_scale).round();
        let tw = measure_text(&label, font_size, font);
        let th = font_size as i32;
        let pad = (4.0 * dpi_scale).round() as i32;
        let bg_w = tw + pad * 2;
        let bg_h = th + pad * 2;

        // Position: centered below selection bottom edge
        let bx = (rect.x + rect.w / 2 - bg_w / 2) - mon_origin.0;
        let by = (rect.y + rect.h + 4) - mon_origin.1;

        let pw = pixmap.width() as i32;
        let ph = pixmap.height() as i32;

        // Only draw if the label position is on this monitor
        if bx + bg_w < 0 || bx > pw || by + bg_h < 0 || by > ph {
            return;
        }

        let data = pixmap.data_mut();
        fill_rect_raw(data, pw, ph, bx, by, bg_w, bg_h, 0, 0, 0, 200);
        draw_text(data, pw, ph, &label, bx + pad, by + pad, font_size, 220, 220, 220, font);
    }

    fn draw_hints(
        &self,
        pixmap: &mut Pixmap,
        phase: CaptureSessionPhase,
        _mon_w: i32,
        mon_h: i32,
        tools: Option<&ToolRegistry>,
        active_tool_index: usize,
        dpi_scale: f32,
    ) {
        let lines: Vec<String> = match phase {
            CaptureSessionPhase::Selecting => {
                vec![
                    t!("capture.hint.selecting.1"),
                    t!("capture.hint.selecting.2"),
                    t!("capture.hint.selecting.3"),
                    t!("capture.hint.selecting.4"),
                ]
            }
            CaptureSessionPhase::Locked => {
                vec![
                    t!("capture.hint.locked.1"),
                    t!("capture.hint.locked.2"),
                    t!("capture.hint.locked.3"),
                    t!("capture.hint.locked.4"),
                    t!("capture.hint.locked.5"),
                ]
            }
            CaptureSessionPhase::Annotating => {
                let mut lines = vec![
                    t!("capture.hint.annotating.1"),
                    t!("capture.hint.annotating.2"),
                    t!("capture.hint.annotating.3"),
                ];
                // Add active tool specific hint.
                if let Some(tools) = tools {
                    if active_tool_index < tools.len() {
                        let tool = tools.active();
                        let tool_hint = match tool.id() {
                            "select" => t!("capture.hint.tool.select"),
                            "rect" | "ellipse" | "round_rect" => t!("capture.hint.tool.shape"),
                            "line" => t!("capture.hint.tool.line"),
                            "pen" => t!("capture.hint.tool.pen"),
                            "eraser" => t!("capture.hint.tool.eraser"),
                            "mosaic" => t!("capture.hint.tool.mosaic"),
                            "text" => t!("capture.hint.tool.text"),
                            _ => String::new(),
                        };
                        if !tool_hint.is_empty() {
                            lines.push(tool_hint);
                        }
                    }
                }
                lines
            }
            _ => return,
        };

        let font = ui_font();
        let font_size = (20.0 * dpi_scale).round();
        let line_height = (font_size * 1.4).round() as i32;
        let pad = (8.0 * dpi_scale).round() as i32;
        let max_w = lines.iter()
            .map(|l| measure_text(l, font_size, font))
            .max()
            .unwrap_or(0);
        let bg_w = max_w + pad * 2;
        let bg_h = line_height * lines.len() as i32 + pad * 2;
        let bx = (8.0 * dpi_scale).round() as i32;
        let by = mon_h - bg_h - (8.0 * dpi_scale).round() as i32;

        let pw = pixmap.width() as i32;
        let ph = pixmap.height() as i32;

        let data = pixmap.data_mut();
        fill_rect_raw(data, pw, ph, bx, by, bg_w, bg_h, 0, 0, 0, 180);
        for (i, line) in lines.iter().enumerate() {
            let ly = by + pad + i as i32 * line_height;
            draw_text(data, pw, ph, line, bx + pad, ly, font_size, 180, 200, 220, font);
        }
    }

    // ─── Drawing objects rendering ───────────────────────────────────

    pub fn render_draw_object(
        &self,
        obj: &DrawObject,
        tools: &ToolRegistry,
        pixmap: &mut Pixmap,
        offset: (f32, f32),
    ) {
        // Find the tool that created this object and delegate rendering.
        for (_, tool) in tools.iter() {
            if tool.id() == obj.tool_id {
                tool.render_object(obj, pixmap, offset);
                return;
            }
        }
    }

    fn draw_selection_handles(
        &self,
        pixmap: &mut Pixmap,
        obj: &DrawObject,
        offset: (f32, f32),
    ) {
        let b = &obj.bbox;
        let x = b.x - offset.0;
        let y = b.y - offset.1;
        let w = b.w;
        let h = b.h;

        // Draw a dashed border around the selected object.
        let mut pb = PathBuilder::new();
        pb.move_to(x, y);
        pb.line_to(x + w, y);
        pb.line_to(x + w, y + h);
        pb.line_to(x, y + h);
        pb.close();
        if let Some(path) = pb.finish() {
            let mut paint = Paint::default();
            paint.set_color(Color::from_rgba8(0, 140, 255, 200));
            paint.anti_alias = true;
            let stroke = Stroke {
                width: 1.0,
                dash: tiny_skia::StrokeDash::new(vec![4.0, 3.0], 0.0),
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }

        // Corner handles (small squares).
        let handle_size = 5.0f32;
        let corners = [
            (x - handle_size, y - handle_size),
            (x + w, y - handle_size),
            (x - handle_size, y + h),
            (x + w, y + h),
        ];
        for (cx, cy) in corners {
            if let Some(rect) = tiny_skia::Rect::from_xywh(cx, cy, handle_size * 2.0, handle_size * 2.0) {
                let mut pb = PathBuilder::new();
                pb.push_rect(rect);
                if let Some(path) = pb.finish() {
                    let mut fill = Paint::default();
                    fill.set_color(Color::from_rgba8(255, 255, 255, 255));
                    pixmap.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);
                    let mut border = Paint::default();
                    border.set_color(Color::from_rgba8(0, 140, 255, 255));
                    let stroke = Stroke { width: 1.0, ..Stroke::default() };
                    pixmap.stroke_path(&path, &border, &stroke, Transform::identity(), None);
                }
            }
        }

        // Edge handles (small rectangles at midpoints of edges).
        let edge_size = 4.0f32;
        let edges = [
            (x + w / 2.0 - edge_size, y - edge_size),     // N
            (x + w / 2.0 - edge_size, y + h - edge_size),  // S
            (x + w - edge_size, y + h / 2.0 - edge_size),  // E
            (x - edge_size, y + h / 2.0 - edge_size),      // W
        ];
        for (ex, ey) in edges {
            if let Some(rect) = tiny_skia::Rect::from_xywh(ex, ey, edge_size * 2.0, edge_size * 2.0) {
                let mut pb = PathBuilder::new();
                pb.push_rect(rect);
                if let Some(path) = pb.finish() {
                    let mut fill = Paint::default();
                    fill.set_color(Color::from_rgba8(255, 255, 255, 255));
                    pixmap.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);
                    let mut border = Paint::default();
                    border.set_color(Color::from_rgba8(0, 140, 255, 200));
                    let stroke = Stroke { width: 1.0, ..Stroke::default() };
                    pixmap.stroke_path(&path, &border, &stroke, Transform::identity(), None);
                }
            }
        }

        // Delete button at top-right corner.
        let del_btn_size = DELETE_BUTTON_SIZE;
        let del_cx = x + w + 2.0;
        let del_cy = y - del_btn_size - 2.0;
        if let Some(rect) = tiny_skia::Rect::from_xywh(del_cx, del_cy, del_btn_size, del_btn_size) {
            // Red circle background.
            let mut pb = PathBuilder::new();
            pb.push_oval(rect);
            if let Some(path) = pb.finish() {
                let mut fill = Paint::default();
                fill.set_color(Color::from_rgba8(220, 60, 60, 230));
                fill.anti_alias = true;
                pixmap.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);
            }
            // White X icon.
            let inset = del_btn_size * 0.28;
            let mut paint = Paint::default();
            paint.set_color(Color::from_rgba8(255, 255, 255, 255));
            paint.anti_alias = true;
            let stroke = Stroke { width: 1.5, ..Stroke::default() };
            // Line 1: top-left to bottom-right.
            let mut pb1 = PathBuilder::new();
            pb1.move_to(del_cx + inset, del_cy + inset);
            pb1.line_to(del_cx + del_btn_size - inset, del_cy + del_btn_size - inset);
            if let Some(path) = pb1.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
            // Line 2: top-right to bottom-left.
            let mut pb2 = PathBuilder::new();
            pb2.move_to(del_cx + del_btn_size - inset, del_cy + inset);
            pb2.line_to(del_cx + inset, del_cy + del_btn_size - inset);
            if let Some(path) = pb2.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
    }

    fn draw_brush_cursor(
        &self,
        pixmap: &mut Pixmap,
        tools: &ToolRegistry,
        _style: &ObjectStyle,
        x: f32,
        y: f32,
    ) {
        let tool = tools.active();
        let radius = tool.stroke_width() / 2.0;
        if radius < 1.0 { return; }

        // Draw a circle at cursor position showing brush size.
        let mut pb = PathBuilder::new();
        let steps = 32;
        for i in 0..=steps {
            let angle = (i as f32 / steps as f32) * std::f32::consts::TAU;
            let px = x + angle.cos() * radius;
            let py = y + angle.sin() * radius;
            if i == 0 {
                pb.move_to(px, py);
            } else {
                pb.line_to(px, py);
            }
        }
        pb.close();
        if let Some(path) = pb.finish() {
            let mut paint = Paint::default();
            paint.set_color(Color::from_rgba8(255, 255, 255, 160));
            paint.anti_alias = true;
            let stroke = Stroke { width: 1.0, ..Stroke::default() };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }

    /// Draw a blinking caret at the end of the text being edited.
    fn draw_text_caret(
        &self,
        pixmap: &mut Pixmap,
        obj: &DrawObject,
        offset: (f32, f32),
    ) {
        if obj.points.is_empty() { return; }
        let p = obj.points[0];
        let x = p.x - offset.0;
        let y = p.y - offset.1;
        let text = obj.text.as_deref().unwrap_or("");
        let font_size = obj.style.font_size.max(8.0);

        let font = ui_font();
        let scale = PxScale::from(font_size);
        let scaled = font.as_scaled(scale);
        let ascent = scaled.ascent();
        let line_gap = font_size * 1.35;

        // Calculate caret position at end of text.
        let lines: Vec<&str> = if text.is_empty() { vec![""] } else { text.split('\n').collect() };
        let last_line = lines.last().unwrap_or(&"");
        let line_count = lines.len();

        let mut caret_x = x;
        let mut prev_glyph_id = None;
        for ch in last_line.chars() {
            let glyph_id = scaled.glyph_id(ch);
            if let Some(prev) = prev_glyph_id {
                caret_x += scaled.kern(prev, glyph_id);
            }
            prev_glyph_id = Some(glyph_id);
            caret_x += scaled.h_advance(glyph_id);
        }

        let caret_y_top = y + (line_count as f32 - 1.0) * line_gap;
        let caret_y_bottom = caret_y_top + ascent + 2.0;

        // Draw caret line.
        let mut pb = PathBuilder::new();
        pb.move_to(caret_x, caret_y_top);
        pb.line_to(caret_x, caret_y_bottom);
        if let Some(path) = pb.finish() {
            let mut paint = Paint::default();
            paint.set_color(Color::from_rgba8(255, 255, 255, 240));
            paint.anti_alias = true;
            let stroke = Stroke { width: 2.0, ..Stroke::default() };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }

        // Draw editing indicator: small "TEXT" label above the text object.
        let pw = pixmap.width() as i32;
        let ph = pixmap.height() as i32;
        let data = pixmap.data_mut();
        let label_x = x as i32;
        let label_y = (y - 14.0) as i32;
        if label_y >= 0 {
            fill_rect_raw(data, pw, ph, label_x - 2, label_y - 1, 36, 13, 0, 120, 255, 180);
            draw_text(data, pw, ph, "TEXT", label_x, label_y, 11.0, 255, 255, 255, ui_font());
        }
    }

    // ─── Toolbar rendering ───────────────────────────────────────────

    fn draw_toolbar(
        &self,
        pixmap: &mut Pixmap,
        tools: &ToolRegistry,
        active_index: usize,
        layout: &ToolbarLayout,
        canvas: Option<&DrawCanvas>,
        style: Option<&ObjectStyle>,
        palette: Option<&[u32]>,
    ) {
        let pw = pixmap.width() as i32;
        let ph = pixmap.height() as i32;
        let data = pixmap.data_mut();

        // Background for the main toolbar.
        fill_rect_raw(data, pw, ph, layout.x, layout.y, layout.w, layout.h, 30, 30, 30, 230);

        // Border.
        let data = pixmap.data_mut();
        // Top edge
        for x in layout.x.max(0)..(layout.x + layout.w).min(pw) {
            for &y in &[layout.y, layout.y + layout.h - 1] {
                if y >= 0 && y < ph {
                    let idx = (y as usize * pw as usize + x as usize) * 4;
                    data[idx] = 80; data[idx+1] = 80; data[idx+2] = 80; data[idx+3] = 255;
                }
            }
        }
        for y in layout.y.max(0)..(layout.y + layout.h).min(ph) {
            for &x in &[layout.x, layout.x + layout.w - 1] {
                if x >= 0 && x < pw {
                    let idx = (y as usize * pw as usize + x as usize) * 4;
                    data[idx] = 80; data[idx+1] = 80; data[idx+2] = 80; data[idx+3] = 255;
                }
            }
        }

        let btn_size = (TOOLBAR_BTN_SIZE as f32 * layout.dpi_scale).round() as i32;
        let pad = (TOOLBAR_PADDING as f32 * layout.dpi_scale).round() as i32;
        let icon_size = (20.0 * layout.dpi_scale).round();
        let sep_gap = (6.0 * layout.dpi_scale).round() as i32;
        let s = layout.dpi_scale;
        let mut bx = layout.x + pad;

        // Brush size button (fixed first item of common toolbar).
        if let Some(st) = style {
            fill_rect_raw(data, pw, ph, bx, layout.y + 2, btn_size, btn_size, 46, 46, 46, 220);
            let circle_radius = (st.stroke_width / 2.0).clamp(1.5, 11.0) * s;
            let circle_cx = bx as f32 + btn_size as f32 / 2.0;
            let circle_cy = layout.y as f32 + 2.0 + btn_size as f32 / 2.0;
            let cr = ((st.color >> 16) & 0xFF) as u8;
            let cg = ((st.color >> 8) & 0xFF) as u8;
            let cb = (st.color & 0xFF) as u8;
            draw_filled_circle(data, pw, ph, circle_cx, circle_cy, circle_radius, cr, cg, cb, 255);
            // tiny +/- hints
            let hint_fs = (11.0 * s).round();
            draw_text(data, pw, ph, "+", bx + btn_size - (10.0 * s).round() as i32, layout.y + 3, hint_fs, 220, 220, 220, ui_font());
            draw_text(data, pw, ph, "-", bx + (4.0 * s).round() as i32, layout.y + btn_size - (12.0 * s).round() as i32, hint_fs, 220, 220, 220, ui_font());
        }
        bx += btn_size + 2;

        // Draw tool buttons.
        for (idx, tool) in tools.iter() {
            let is_active = idx == active_index;

            // Button background.
            if is_active {
                fill_rect_raw(data, pw, ph, bx, layout.y + 2, btn_size, btn_size, 0, 120, 255, 200);
            }

            // Tool icon (from bootstrap-icons font).
            let icon_ch = tool.icon();
            let btn_cx = bx + btn_size / 2;
            let btn_cy = layout.y + 2 + btn_size / 2;
            draw_icon_centered(data, pw, ph, icon_ch, btn_cx, btn_cy, icon_size, 220, 220, 220);

            bx += btn_size + 2;
        }

        // Separator before action buttons.
        let sep_x = bx + 2;
        for y in (layout.y + 4)..(layout.y + layout.h - 4) {
            if sep_x >= 0 && sep_x < pw && y >= 0 && y < ph {
                let idx = (y as usize * pw as usize + sep_x as usize) * 4;
                data[idx] = 100; data[idx+1] = 100; data[idx+2] = 100; data[idx+3] = 255;
            }
        }
        bx = sep_x + sep_gap;

        // Undo button (icon).
        let can_undo = canvas.map_or(false, |c| c.can_undo());
        let undo_brightness = if can_undo { 220u8 } else { 80 };
        let undo_cx = bx + btn_size / 2;
        let undo_cy = layout.y + 2 + btn_size / 2;
        draw_icon_centered(data, pw, ph, icons::ch(icons::UNDO), undo_cx, undo_cy, icon_size, undo_brightness, undo_brightness, undo_brightness);
        bx += btn_size + 2;

        // Redo button (icon).
        let can_redo = canvas.map_or(false, |c| c.can_redo());
        let redo_brightness = if can_redo { 220u8 } else { 80 };
        let redo_cx = bx + btn_size / 2;
        let redo_cy = layout.y + 2 + btn_size / 2;
        draw_icon_centered(data, pw, ph, icons::ch(icons::REDO), redo_cx, redo_cy, icon_size, redo_brightness, redo_brightness, redo_brightness);
        bx += btn_size + 2;

        // Separator.
        let sep_x2 = bx + 2;
        for y in (layout.y + 4)..(layout.y + layout.h - 4) {
            if sep_x2 >= 0 && sep_x2 < pw && y >= 0 && y < ph {
                let idx = (y as usize * pw as usize + sep_x2 as usize) * 4;
                data[idx] = 100; data[idx+1] = 100; data[idx+2] = 100; data[idx+3] = 255;
            }
        }
        bx = sep_x2 + sep_gap;

        // Pin (sticker) button.
        {
            let pin_cx = bx + btn_size / 2;
            let pin_cy = layout.y + 2 + btn_size / 2;
            draw_icon_centered(data, pw, ph, icons::ch(icons::PIN_FILL), pin_cx, pin_cy, icon_size, 220, 220, 220);
        }
        bx += btn_size + 2;

        // Save button.
        {
            let save_cx = bx + btn_size / 2;
            let save_cy = layout.y + 2 + btn_size / 2;
            draw_icon_centered(data, pw, ph, icons::ch(icons::SAVE), save_cx, save_cy, icon_size, 220, 220, 220);
        }
        bx += btn_size + 2;

        // Copy to clipboard button.
        {
            let copy_cx = bx + btn_size / 2;
            let copy_cy = layout.y + 2 + btn_size / 2;
            draw_icon_centered(data, pw, ph, icons::ch(icons::COPY), copy_cx, copy_cy, icon_size, 220, 220, 220);
        }
        bx += btn_size + 2;

        // OCR (text recognition) button.
        {
            let ocr_cx = bx + btn_size / 2;
            let ocr_cy = layout.y + 2 + btn_size / 2;
            draw_icon_centered(data, pw, ph, icons::ch(icons::OCR), ocr_cx, ocr_cy, icon_size, 220, 220, 220);
        }
        bx += btn_size + 2;

        // QR / barcode scanner button.
        {
            let qr_cx = bx + btn_size / 2;
            let qr_cy = layout.y + 2 + btn_size / 2;
            draw_icon_centered(data, pw, ph, icons::ch(icons::QR_CODE), qr_cx, qr_cy, icon_size, 220, 220, 220);
        }
        bx += btn_size + 2;

        // Delete selected object button.
        {
            let del_cx = bx + btn_size / 2;
            let del_cy = layout.y + 2 + btn_size / 2;
            draw_icon_centered(data, pw, ph, icons::ch(icons::TRASH), del_cx, del_cy, icon_size, 220, 120, 120);
        }
        bx += btn_size + 2;

        // Separator before confirm/cancel.
        let sep_x3 = bx + 2;
        for y in (layout.y + 4)..(layout.y + layout.h - 4) {
            if sep_x3 >= 0 && sep_x3 < pw && y >= 0 && y < ph {
                let idx = (y as usize * pw as usize + sep_x3 as usize) * 4;
                data[idx] = 100; data[idx+1] = 100; data[idx+2] = 100; data[idx+3] = 255;
            }
        }
        bx = sep_x3 + sep_gap;

        // Confirm (Enter) button — green.
        let inset = (4.0 * s).round() as i32;
        fill_rect_raw(data, pw, ph, bx, layout.y + inset, btn_size, btn_size - inset * 2 + 2, 30, 150, 60, 220);
        {
            let ok_cx = bx + btn_size / 2;
            let ok_cy = layout.y + inset + (btn_size - inset * 2 + 2) / 2;
            draw_icon_centered(data, pw, ph, icons::ch(icons::CHECK), ok_cx, ok_cy, (18.0 * s).round(), 255, 255, 255);
        }
        bx += btn_size + 2;

        // Cancel (Esc) button — red.
        fill_rect_raw(data, pw, ph, bx, layout.y + inset, btn_size, btn_size - inset * 2 + 2, 180, 40, 40, 220);
        {
            let esc_cx = bx + btn_size / 2;
            let esc_cy = layout.y + inset + (btn_size - inset * 2 + 2) / 2;
            draw_icon_centered(data, pw, ph, icons::ch(icons::X), esc_cx, esc_cy, (18.0 * s).round(), 255, 255, 255);
        }
        let _bx = bx;

        // Color palette row (below toolbar if annotating).
        if let Some(st) = style {
            let color_y = layout.y + layout.h + 2;
            self.draw_color_palette(data, pw, ph, layout.x, color_y, st.color, palette, s);

            // Sub-toolbar row (below color palette) for the active tool.
            if let Some(tools) = Some(tools) {
                let sub_items = tools.active().sub_toolbar();
                if !sub_items.is_empty() {
                    let sub_y = color_y + color_palette_height(s) + 2;
                    Self::draw_sub_toolbar(data, pw, ph, layout.x, sub_y, &sub_items, st, s);
                }
            }
        }
    }

    fn draw_color_palette(
        &self,
        data: &mut [u8],
        pw: i32,
        ph: i32,
        base_x: i32,
        base_y: i32,
        current_color: u32,
        palette: Option<&[u32]>,
        dpi_scale: f32,
    ) {
        // Default color palette — common annotation colors.
        let default_palette: [u32; 20] = [
            0xFF0000, 0x00CC00, 0x0066FF, 0xFFCC00, 0xFF6600,
            0xCC00CC, 0x00CCCC, 0xFFFFFF, 0x000000, 0x808080,
            0xFF6666, 0x66CC66, 0x6699FF, 0xFFDD66, 0xFF9966,
            0xDD66DD, 0x66DDDD, 0xCCCCCC, 0x333333, 0x666666,
        ];
        let palette = palette.unwrap_or(&default_palette);

        let swatch_size = (14.0 * dpi_scale).round() as i32;
        let gap = (2.0 * dpi_scale).round().max(1.0) as i32;
        let cols = 10usize;

        // Background
        let row_w = cols as i32 * (swatch_size + gap) + gap;
        fill_rect_raw(data, pw, ph, base_x, base_y, row_w, (swatch_size + gap) * 2 + gap, 30, 30, 30, 220);

        for (i, &color) in palette.iter().take(20).enumerate() {
            let col = (i % cols) as i32;
            let row = (i / cols) as i32;
            let sx = base_x + gap + col * (swatch_size + gap);
            let sy = base_y + gap + row * (swatch_size + gap);

            let r = ((color >> 16) & 0xFF) as u8;
            let g = ((color >> 8) & 0xFF) as u8;
            let b = (color & 0xFF) as u8;

            fill_rect_raw(data, pw, ph, sx, sy, swatch_size, swatch_size, r, g, b, 255);

            // Highlight current color.
            if color == current_color {
                // White border
                for x in sx.max(0)..(sx + swatch_size).min(pw) {
                    for &y in &[sy - 1, sy + swatch_size] {
                        if y >= 0 && y < ph {
                            let idx = (y as usize * pw as usize + x as usize) * 4;
                            data[idx] = 255; data[idx+1] = 255; data[idx+2] = 255; data[idx+3] = 255;
                        }
                    }
                }
                for y in sy.max(0)..(sy + swatch_size).min(ph) {
                    for &x in &[sx - 1, sx + swatch_size] {
                        if x >= 0 && x < pw {
                            let idx = (y as usize * pw as usize + x as usize) * 4;
                            data[idx] = 255; data[idx+1] = 255; data[idx+2] = 255; data[idx+3] = 255;
                        }
                    }
                }
            }
        }
    }

    // ─── Sub-toolbar rendering ───────────────────────────────────────

    fn draw_sub_toolbar(
        data: &mut [u8],
        pw: i32,
        ph: i32,
        base_x: i32,
        base_y: i32,
        items: &[SubToolbarItem],
        style: &ObjectStyle,
        dpi_scale: f32,
    ) {
        let s = dpi_scale;
        let sub_btn = (SUB_TOOLBAR_BTN_SIZE as f32 * s).round() as i32;
        let sub_pad = (SUB_TOOLBAR_PADDING as f32 * s).round() as i32;
        let sub_slider = (SUB_TOOLBAR_SLIDER_W as f32 * s).round() as i32;
        let sub_h = (SUB_TOOLBAR_HEIGHT as f32 * s).round() as i32;
        let icon_sz = (16.0 * s).round();
        let font_sm = (11.0 * s).round();
        let font_xs = (9.0 * s).round();

        // Compute total width for background.
        let mut total_w = sub_pad * 2;
        for item in items {
            total_w += match item {
                SubToolbarItem::Toggle { .. } => sub_btn + 2,
                SubToolbarItem::Dropdown { options, .. } => {
                    let max_len = options.iter().map(|o| o.len()).max().unwrap_or(4);
                    ((max_len as f32 * 7.0 * s).round() as i32).max((40.0 * s).round() as i32) + (16.0 * s).round() as i32 + 2
                }
                SubToolbarItem::Slider { .. } => sub_slider + 2,
                SubToolbarItem::ColorSwatch { .. } => sub_btn + 2,
                SubToolbarItem::Separator => (8.0 * s).round() as i32,
            };
        }

        // Background
        fill_rect_raw(data, pw, ph, base_x, base_y, total_w, sub_h, 38, 38, 38, 220);

        let mut bx = base_x + sub_pad;
        let cy = base_y + sub_h / 2;

        for item in items {
            match item {
                SubToolbarItem::Toggle { icon, active, .. } => {
                    let is_active = match item {
                        SubToolbarItem::Toggle { id: "filled", .. } => style.filled,
                        SubToolbarItem::Toggle { id: "bold", .. } => style.font_bold,
                        SubToolbarItem::Toggle { id: "italic", .. } => style.font_italic,
                        SubToolbarItem::Toggle { id: "stroke", .. } => style.text_stroke_color.is_some(),
                        SubToolbarItem::Toggle { id: "shadow", .. } => style.text_shadow_color.is_some(),
                        _ => *active,
                    };
                    if is_active {
                        fill_rect_raw(data, pw, ph, bx, base_y + 2, sub_btn, sub_btn, 0, 100, 220, 200);
                    }
                    let icon_cx = bx + sub_btn / 2;
                    draw_icon_centered(data, pw, ph, *icon, icon_cx, cy, icon_sz, 220, 220, 220);
                    bx += sub_btn + 2;
                }
                SubToolbarItem::Dropdown { label, options, selected, .. } => {
                    let max_len = options.iter().map(|o| o.len()).max().unwrap_or(4);
                    let item_w = ((max_len as f32 * 7.0 * s).round() as i32).max((40.0 * s).round() as i32) + (16.0 * s).round() as i32;
                    fill_rect_raw(data, pw, ph, bx, base_y + 2, item_w, sub_btn, 50, 50, 50, 220);
                    let text = if *selected < options.len() { &options[*selected] } else { label };
                    draw_text(data, pw, ph, text, bx + (4.0 * s).round() as i32, base_y + (4.0 * s).round() as i32, font_sm, 220, 220, 220, ui_font());
                    draw_text(data, pw, ph, "\u{25BC}", bx + item_w - (14.0 * s).round() as i32, base_y + (6.0 * s).round() as i32, font_xs, 160, 160, 160, ui_font());
                    bx += item_w + 2;
                }
                SubToolbarItem::Slider { label, min, max, value, id, .. } => {
                    let cur_val = match *id {
                        "opacity" => style.opacity,
                        "font_size" => style.font_size,
                        _ => *value,
                    };
                    draw_text(data, pw, ph, label, bx + 2, base_y + 2, font_xs, 160, 160, 160, ui_font());
                    let track_x = bx + 2;
                    let track_y = base_y + (14.0 * s).round() as i32;
                    let track_w = sub_slider - 4;
                    let track_h = (4.0 * s).round() as i32;
                    fill_rect_raw(data, pw, ph, track_x, track_y, track_w, track_h, 80, 80, 80, 220);
                    let t = ((cur_val - min) / (max - min)).clamp(0.0, 1.0);
                    let thumb_w = (6.0 * s).round() as i32;
                    let thumb_x = track_x as f32 + t * (track_w - thumb_w) as f32;
                    fill_rect_raw(data, pw, ph, thumb_x as i32, track_y - 2, thumb_w, track_h + 4, 200, 200, 200, 255);
                    let val_text = if cur_val == cur_val.floor() { format!("{:.0}", cur_val) } else { format!("{:.2}", cur_val) };
                    draw_text(data, pw, ph, &val_text, bx + sub_slider - (30.0 * s).round() as i32, base_y + 2, font_xs, 200, 200, 200, ui_font());
                    bx += sub_slider + 2;
                }
                SubToolbarItem::ColorSwatch { color, .. } => {
                    let r = ((*color >> 16) & 0xFF) as u8;
                    let g = ((*color >> 8) & 0xFF) as u8;
                    let b = (*color & 0xFF) as u8;
                    let (dr, dg, db) = if let Some(fc) = style.fill_color {
                        (((fc >> 16) & 0xFF) as u8, ((fc >> 8) & 0xFF) as u8, (fc & 0xFF) as u8)
                    } else {
                        (r, g, b)
                    };
                    fill_rect_raw(data, pw, ph, bx + 2, base_y + 3, sub_btn - 4, sub_btn - 4, dr, dg, db, 255);
                    for xi in bx+1..(bx + sub_btn - 1).min(pw) {
                        for &yi in &[base_y + 2, base_y + sub_btn - 1] {
                            if yi >= 0 && yi < ph && xi >= 0 {
                                let idx = (yi as usize * pw as usize + xi as usize) * 4;
                                data[idx] = 180; data[idx+1] = 180; data[idx+2] = 180; data[idx+3] = 255;
                            }
                        }
                    }
                    bx += sub_btn + 2;
                }
                SubToolbarItem::Separator => {
                    let sep_w = (8.0 * s).round() as i32;
                    let sep_x = bx + sep_w / 2 - 1;
                    for y in (base_y + 4)..(base_y + sub_h - 4) {
                        if sep_x >= 0 && sep_x < pw && y >= 0 && y < ph {
                            let idx = (y as usize * pw as usize + sep_x as usize) * 4;
                            data[idx] = 90; data[idx+1] = 90; data[idx+2] = 90; data[idx+3] = 255;
                        }
                    }
                    bx += sep_w;
                }
            }
        }
    }
}

// ─── Toolbar layout constants and computation ────────────────────────

pub const TOOLBAR_BTN_SIZE: i32 = 32;
pub const TOOLBAR_PADDING: i32 = 4;
/// Gap between toolbar and selection rect edge.
pub const TOOLBAR_GAP: i32 = 8;
/// Number of action buttons (undo, redo, pin, save, copy, ocr, qr, delete, ok, esc).
const ACTION_BTN_COUNT: i32 = 10;
/// Extra buttons: fixed brush-size button.
const EXTRA_BTN_COUNT: i32 = 1;
/// Separator and gap widths.
const SEP_WIDTH: i32 = 10;
/// Size of the per-object delete button (top-right corner).
pub const DELETE_BUTTON_SIZE: f32 = 16.0;

/// Color palette height: 2 rows of 14px swatches + gaps.
pub const COLOR_PALETTE_HEIGHT: i32 = (14 + 2) * 2 + 2;

/// Sub-toolbar constants.
const SUB_TOOLBAR_BTN_SIZE: i32 = 24;
const SUB_TOOLBAR_PADDING: i32 = 4;
const SUB_TOOLBAR_SLIDER_W: i32 = 80;
pub const SUB_TOOLBAR_HEIGHT: i32 = 28;

/// Compute the scaled color palette height for a given DPI scale.
fn color_palette_height(dpi_scale: f32) -> i32 {
    let swatch = (14.0 * dpi_scale).round() as i32;
    let gap = (2.0 * dpi_scale).round().max(1.0) as i32;
    (swatch + gap) * 2 + gap
}

/// Layout information for the toolbar (screen-local coordinates relative to the monitor).
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct ToolbarLayout {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// Number of tool buttons.
    pub tool_count: i32,
    /// DPI scale factor for this layout.
    pub dpi_scale: f32,
}

/// Compute where the toolbar should appear relative to the selection rect.
/// Coordinates are local to the given monitor.
pub fn compute_toolbar_layout(
    selection: ScreenRect,
    mon_x: i32,
    mon_y: i32,
    mon_w: i32,
    mon_h: i32,
    dpi_scale: f32,
) -> ToolbarLayout {
    let s = dpi_scale;
    let btn_size = (TOOLBAR_BTN_SIZE as f32 * s).round() as i32;
    let pad = (TOOLBAR_PADDING as f32 * s).round() as i32;
    let gap = (TOOLBAR_GAP as f32 * s).round() as i32;
    let sep_w = (SEP_WIDTH as f32 * s).round() as i32;

    // Default tool count: 9 (select + rectangle + ellipse + round_rect + line + pen + eraser + mosaic + text)
    let tool_count = 9i32;
    let btn_w = btn_size + 2;
    let tools_w = tool_count * btn_w;
    let actions_w = ACTION_BTN_COUNT * btn_w + sep_w * 3;
    let brush_w = EXTRA_BTN_COUNT * btn_w;
    let total_w = tools_w + brush_w + actions_w + pad * 2;
    let total_h = btn_size + pad * 2;

    let sel_local_x = selection.x - mon_x;
    let sel_local_y = selection.y - mon_y;
    let sel_bottom = sel_local_y + selection.h;

    // Position: centered below the selection rect, clamped to monitor bounds.
    let mut tx = sel_local_x + (selection.w - total_w) / 2;
    let mut ty = sel_bottom + gap;

    // If not enough room below, put above.
    if ty + total_h + (40.0 * s).round() as i32 > mon_h {
        ty = sel_local_y - total_h - gap;
    }
    // If still off-screen, clamp.
    if ty < 2 { ty = 2; }
    if tx < 2 { tx = 2; }
    if tx + total_w > mon_w - 2 { tx = mon_w - total_w - 2; }

    ToolbarLayout {
        x: tx,
        y: ty,
        w: total_w,
        h: total_h,
        tool_count,
        dpi_scale,
    }
}

/// Hit-test the toolbar and return what was clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarHit {
    /// Brush size fixed button.
    BrushSize,
    /// A tool button was clicked (tool index).
    Tool(usize),
    /// Undo button.
    Undo,
    /// Redo button.
    Redo,
    /// Pin as sticker button.
    Pin,
    /// Save to file button.
    Save,
    /// Copy to clipboard button.
    Copy,
    /// OCR (text recognition) button.
    Ocr,
    /// QR / barcode scanner button.
    QrCode,
    /// Delete selected objects.
    Delete,
    /// Confirm (OK) button.
    Confirm,
    /// Cancel (ESC) button.
    Cancel,
    /// A color palette swatch was clicked (swatch index).
    Color(usize),
    /// A sub-toolbar item was clicked (item id, click relative x within item).
    SubToolbarItem(&'static str, i32),
    /// Nothing was hit.
    None,
}

/// Test if a screen-local point hits a toolbar element.
pub fn toolbar_hit_test(
    layout: &ToolbarLayout,
    click_x: i32,
    click_y: i32,
    tool_count: usize,
) -> ToolbarHit {
    let s = layout.dpi_scale;
    let btn_size = (TOOLBAR_BTN_SIZE as f32 * s).round() as i32;
    let pad = (TOOLBAR_PADDING as f32 * s).round() as i32;
    let sep_w = (SEP_WIDTH as f32 * s).round() as i32;
    let btn_w = btn_size + 2;

    if click_y < layout.y || click_y > layout.y + layout.h {
        // Check color palette area (below toolbar).
        return color_palette_hit_test(layout.x, layout.y + layout.h + 2, click_x, click_y, s);
    }
    if click_x < layout.x || click_x > layout.x + layout.w {
        return ToolbarHit::None;
    }

    let mut bx = layout.x + pad;

    // Brush size fixed button.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::BrushSize;
    }
    bx += btn_w;

    // Tool buttons.
    for idx in 0..tool_count {
        if click_x >= bx && click_x < bx + btn_size {
            return ToolbarHit::Tool(idx);
        }
        bx += btn_w;
    }

    // Skip separator.
    bx += sep_w;

    // Undo.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::Undo;
    }
    bx += btn_w;

    // Redo.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::Redo;
    }
    bx += btn_w;

    // Skip separator.
    bx += sep_w;

    // Pin.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::Pin;
    }
    bx += btn_w;

    // Save.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::Save;
    }
    bx += btn_w;

    // Copy.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::Copy;
    }
    bx += btn_w;

    // OCR.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::Ocr;
    }
    bx += btn_w;

    // QR / barcode.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::QrCode;
    }
    bx += btn_w;

    // Delete.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::Delete;
    }
    bx += btn_w;

    // Skip separator.
    bx += sep_w;

    // Confirm.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::Confirm;
    }
    bx += btn_w;

    // Cancel.
    if click_x >= bx && click_x < bx + btn_size {
        return ToolbarHit::Cancel;
    }

    ToolbarHit::None
}

fn color_palette_hit_test(base_x: i32, base_y: i32, click_x: i32, click_y: i32, dpi_scale: f32) -> ToolbarHit {
    let swatch_size = (14.0 * dpi_scale).round() as i32;
    let gap = (2.0 * dpi_scale).round().max(1.0) as i32;
    let cols = 10usize;

    for i in 0..20usize {
        let col = (i % cols) as i32;
        let row = (i / cols) as i32;
        let sx = base_x + gap + col * (swatch_size + gap);
        let sy = base_y + gap + row * (swatch_size + gap);

        if click_x >= sx && click_x < sx + swatch_size
            && click_y >= sy && click_y < sy + swatch_size
        {
            return ToolbarHit::Color(i);
        }
    }

    ToolbarHit::None
}

/// Hit-test the sub-toolbar area (below color palette).
/// `layout` is the main toolbar layout, `items` are the active tool's sub-toolbar items.
pub fn sub_toolbar_hit_test(
    layout: &ToolbarLayout,
    click_x: i32,
    click_y: i32,
    items: &[SubToolbarItem],
) -> ToolbarHit {
    let s = layout.dpi_scale;
    let pal_h = color_palette_height(s);
    let sub_h = (SUB_TOOLBAR_HEIGHT as f32 * s).round() as i32;
    let sub_btn = (SUB_TOOLBAR_BTN_SIZE as f32 * s).round() as i32;
    let sub_pad = (SUB_TOOLBAR_PADDING as f32 * s).round() as i32;
    let sub_slider_w = (SUB_TOOLBAR_SLIDER_W as f32 * s).round() as i32;

    let base_x = layout.x;
    let base_y = layout.y + layout.h + 2 + pal_h + 2;
    if click_y < base_y || click_y >= base_y + sub_h {
        return ToolbarHit::None;
    }

    let mut bx = base_x + sub_pad;
    for item in items {
        let item_w = match item {
            SubToolbarItem::Toggle { .. } => sub_btn + 2,
            SubToolbarItem::Dropdown { options, .. } => {
                let max_len = options.iter().map(|o| o.len()).max().unwrap_or(4);
                ((max_len as f32 * 7.0 * s).round() as i32).max((40.0 * s).round() as i32) + (16.0 * s).round() as i32 + 2
            }
            SubToolbarItem::Slider { .. } => sub_slider_w + 2,
            SubToolbarItem::ColorSwatch { .. } => sub_btn + 2,
            SubToolbarItem::Separator => (8.0 * s).round() as i32,
        };

        if let SubToolbarItem::Separator = item {
            bx += item_w;
            continue;
        }

        if click_x >= bx && click_x < bx + item_w {
            let id = match item {
                SubToolbarItem::Toggle { id, .. } => *id,
                SubToolbarItem::Dropdown { id, .. } => *id,
                SubToolbarItem::Slider { id, .. } => *id,
                SubToolbarItem::ColorSwatch { id, .. } => *id,
                SubToolbarItem::Separator => "",
            };
            return ToolbarHit::SubToolbarItem(id, click_x - bx);
        }
        bx += item_w;
    }

    ToolbarHit::None
}

/// Test if a canvas-local point hits the delete button on any selected object.
/// Returns the object id if a delete button was hit.
pub fn hit_delete_button(
    objects: &[crate::drawing::tool::DrawObject],
    canvas_x: f32,
    canvas_y: f32,
) -> Option<u64> {
    let s = DELETE_BUTTON_SIZE;
    for obj in objects.iter().rev() {
        if !obj.selected {
            continue;
        }
        let bx = obj.bbox.x + obj.bbox.w + 2.0;
        let by = obj.bbox.y - s - 2.0;
        if canvas_x >= bx && canvas_x <= bx + s && canvas_y >= by && canvas_y <= by + s {
            return Some(obj.id);
        }
    }
    None
}
