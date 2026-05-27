use std::io;
use std::path::Path;
use std::time::Instant;

use image::ImageReader;
use image::imageops::FilterType;
use image::{imageops, RgbaImage};
use windows::Win32::Foundation::{COLORREF, RECT};

use crate::sticker::sticker_core::{Rect as ViewRect, Sticker, StickerFilter, StickerSource};
use super::video_controls::draw_video_controls;
use super::{monitor_rect_at, to_wide, WindowMeta, RenderContent, HIT_ALPHA_THRESHOLD};

/// Extreme optimized nearest-neighbor scaling for interactive zoom/pan.
pub(crate) fn render_image_canvas_fast(
    src: &RgbaImage,
    target_w: i32,
    target_h: i32,
    shadow_enabled: bool,
) -> (Vec<u8>, Vec<u8>) {
    let tw = target_w.max(1) as usize;
    let th = target_h.max(1) as usize;
    let mut canvas = vec![0u8; tw * th * 4];
    let mut alpha = vec![0u8; tw * th];

    let sx = target_w as f32 / src.width() as f32;
    let sy = target_h as f32 / src.height() as f32;
    let scale = sx.min(sy);
    let mut draw_w = (src.width() as f32 * scale).round() as u32;
    let mut draw_h = (src.height() as f32 * scale).round() as u32;

    draw_w = draw_w.clamp(1, tw as u32);
    draw_h = draw_h.clamp(1, th as u32);

    let ox = (tw - draw_w as usize) / 2;
    let oy = (th - draw_h as usize) / 2;

    let src_w = src.width() as u32;
    let src_h = src.height() as u32;
    let src_data = src.as_raw();

    if draw_w > 0 && draw_h > 0 && src_w > 0 && src_h > 0 {
        let mut x_map = vec![0usize; draw_w as usize];
        for x in 0..draw_w {
            x_map[x as usize] = ((x * src_w) / draw_w).min(src_w - 1) as usize * 4;
        }

        for y in 0..draw_h as usize {
            let src_y = ((y as u32 * src_h) / draw_h).min(src_h - 1) as usize;
            let src_row_offset = src_y * (src_w as usize) * 4;

            let dst_y = oy + y;
            let mut di = dst_y * tw + ox;
            let mut bi = di * 4;

            for &src_x_offset in &x_map {
                let src_idx = src_row_offset + src_x_offset;

                let r = src_data[src_idx];
                let g = src_data[src_idx + 1];
                let b = src_data[src_idx + 2];
                let a = src_data[src_idx + 3];

                if a > HIT_ALPHA_THRESHOLD {
                    canvas[bi] = ((b as u16 * a as u16) / 255) as u8;
                    canvas[bi + 1] = ((g as u16 * a as u16) / 255) as u8;
                    canvas[bi + 2] = ((r as u16 * a as u16) / 255) as u8;
                    canvas[bi + 3] = a;
                    alpha[di] = a;
                }

                di += 1;
                bi += 4;
            }
        }
    }

    if shadow_enabled {
        draw_shadow_border(&mut canvas, &mut alpha, tw, th);
    }
    draw_outline(&mut canvas, &mut alpha, tw, th);

    (canvas, alpha)
}

pub(crate) fn render_image_canvas(
    src: &RgbaImage,
    target_w: i32,
    target_h: i32,
    filter: FilterType,
    shadow_enabled: bool,
) -> (Vec<u8>, Vec<u8>) {
    let tw = target_w.max(1) as usize;
    let th = target_h.max(1) as usize;
    let mut canvas = vec![0u8; tw * th * 4];
    let mut alpha = vec![0u8; tw * th];

    let sx = target_w as f32 / src.width() as f32;
    let sy = target_h as f32 / src.height() as f32;
    let scale = sx.min(sy);
    let mut draw_w = (src.width() as f32 * scale).round() as u32;
    let mut draw_h = (src.height() as f32 * scale).round() as u32;

    draw_w = draw_w.clamp(1, tw as u32);
    draw_h = draw_h.clamp(1, th as u32);

    let ox = (tw - draw_w as usize) / 2;
    let oy = (th - draw_h as usize) / 2;

    let resized = imageops::resize(src, draw_w, draw_h, filter);
    let resized_data = resized.as_raw();

    if draw_w > 0 && draw_h > 0 {
        for y in 0..draw_h as usize {
            let dst_y = oy + y;
            let mut di = dst_y * tw + ox;
            let mut bi = di * 4;
            let src_row_offset = y * (draw_w as usize) * 4;

            for x in 0..draw_w as usize {
                let src_idx = src_row_offset + x * 4;

                let r = resized_data[src_idx];
                let g = resized_data[src_idx + 1];
                let b = resized_data[src_idx + 2];
                let a = resized_data[src_idx + 3];

                if a > HIT_ALPHA_THRESHOLD {
                    canvas[bi] = ((b as u16 * a as u16) / 255) as u8;
                    canvas[bi + 1] = ((g as u16 * a as u16) / 255) as u8;
                    canvas[bi + 2] = ((r as u16 * a as u16) / 255) as u8;
                    canvas[bi + 3] = a;
                    alpha[di] = a;
                }

                di += 1;
                bi += 4;
            }
        }
    }

    if shadow_enabled {
        draw_shadow_border(&mut canvas, &mut alpha, tw, th);
    }
    draw_outline(&mut canvas, &mut alpha, tw, th);

    (canvas, alpha)
}

pub(crate) fn render_image_canvas_fill_fast(
    src: &RgbaImage,
    target_w: i32,
    target_h: i32,
    shadow_enabled: bool,
) -> (Vec<u8>, Vec<u8>) {
    let tw = target_w.max(1) as usize;
    let th = target_h.max(1) as usize;
    let mut canvas = vec![0u8; tw * th * 4];
    let mut alpha = vec![0u8; tw * th];

    let src_w = src.width() as u32;
    let src_h = src.height() as u32;
    if src_w == 0 || src_h == 0 {
        return (canvas, alpha);
    }
    let src_data = src.as_raw();

    let mut x_map = vec![0usize; tw];
    for x in 0..tw {
        x_map[x] = ((x as u32 * src_w) / tw as u32).min(src_w - 1) as usize * 4;
    }

    for y in 0..th {
        let src_y = ((y as u32 * src_h) / th as u32).min(src_h - 1) as usize;
        let src_row = src_y * src_w as usize * 4;
        let mut di = y * tw;
        let mut bi = di * 4;
        for &sx_off in &x_map {
            let r = src_data[src_row + sx_off];
            let g = src_data[src_row + sx_off + 1];
            let b = src_data[src_row + sx_off + 2];
            let a = src_data[src_row + sx_off + 3];
            if a > HIT_ALPHA_THRESHOLD {
                canvas[bi] = ((b as u16 * a as u16) / 255) as u8;
                canvas[bi + 1] = ((g as u16 * a as u16) / 255) as u8;
                canvas[bi + 2] = ((r as u16 * a as u16) / 255) as u8;
                canvas[bi + 3] = a;
                alpha[di] = a;
            }
            di += 1;
            bi += 4;
        }
    }

    if shadow_enabled {
        draw_shadow_border(&mut canvas, &mut alpha, tw, th);
    }
    draw_outline(&mut canvas, &mut alpha, tw, th);
    (canvas, alpha)
}

pub(crate) fn render_image_canvas_fill(
    src: &RgbaImage,
    target_w: i32,
    target_h: i32,
    filter: FilterType,
    shadow_enabled: bool,
) -> (Vec<u8>, Vec<u8>) {
    let tw = target_w.max(1) as usize;
    let th = target_h.max(1) as usize;
    let mut canvas = vec![0u8; tw * th * 4];
    let mut alpha = vec![0u8; tw * th];

    let resized = imageops::resize(src, tw as u32, th as u32, filter);
    let rd = resized.as_raw();

    for y in 0..th {
        let row_off = y * tw * 4;
        let mut di = y * tw;
        let mut bi = di * 4;
        for x in 0..tw {
            let si = row_off + x * 4;
            let r = rd[si];
            let g = rd[si + 1];
            let b = rd[si + 2];
            let a = rd[si + 3];
            if a > HIT_ALPHA_THRESHOLD {
                canvas[bi] = ((b as u16 * a as u16) / 255) as u8;
                canvas[bi + 1] = ((g as u16 * a as u16) / 255) as u8;
                canvas[bi + 2] = ((r as u16 * a as u16) / 255) as u8;
                canvas[bi + 3] = a;
                alpha[di] = a;
            }
            di += 1;
            bi += 4;
        }
    }

    if shadow_enabled {
        draw_shadow_border(&mut canvas, &mut alpha, tw, th);
    }
    draw_outline(&mut canvas, &mut alpha, tw, th);
    (canvas, alpha)
}

pub(crate) fn render_image_canvas_centered(
    src: &RgbaImage,
    target_w: i32,
    target_h: i32,
    shadow_enabled: bool,
) -> (Vec<u8>, Vec<u8>) {
    let tw = target_w.max(1) as usize;
    let th = target_h.max(1) as usize;
    let mut canvas = vec![0u8; tw * th * 4];
    let mut alpha = vec![0u8; tw * th];

    let src_w = src.width() as usize;
    let src_h = src.height() as usize;
    let draw_w = src_w.min(tw);
    let draw_h = src_h.min(th);

    // Center-crop when source is larger than target; center-pad when smaller.
    let src_ox = (src_w.saturating_sub(draw_w)) / 2;
    let src_oy = (src_h.saturating_sub(draw_h)) / 2;
    let dst_ox = (tw.saturating_sub(draw_w)) / 2;
    let dst_oy = (th.saturating_sub(draw_h)) / 2;

    let src_data = src.as_raw();
    let src_stride = src_w * 4;

    for y in 0..draw_h {
        let src_row = (src_oy + y) * src_stride;
        let dst_y = dst_oy + y;
        for x in 0..draw_w {
            let src_idx = src_row + (src_ox + x) * 4;
            let di = dst_y * tw + (dst_ox + x);
            let bi = di * 4;

            let r = src_data[src_idx];
            let g = src_data[src_idx + 1];
            let b = src_data[src_idx + 2];
            let a = src_data[src_idx + 3];

            if a > HIT_ALPHA_THRESHOLD {
                canvas[bi] = ((b as u16 * a as u16) / 255) as u8;
                canvas[bi + 1] = ((g as u16 * a as u16) / 255) as u8;
                canvas[bi + 2] = ((r as u16 * a as u16) / 255) as u8;
                canvas[bi + 3] = a;
                alpha[di] = a;
            }
        }
    }

    if shadow_enabled {
        draw_shadow_border(&mut canvas, &mut alpha, tw, th);
    }
    draw_outline(&mut canvas, &mut alpha, tw, th);

    (canvas, alpha)
}

pub(crate) fn render_label_canvas(target_w: i32, target_h: i32) -> (Vec<u8>, Vec<u8>) {
    let tw = target_w.max(1) as usize;
    let th = target_h.max(1) as usize;
    let mut canvas = vec![0u8; tw * th * 4];
    let mut alpha = vec![0u8; tw * th];

    for di in 0..(tw * th) {
        let bi = di * 4;
        canvas[bi] = 56;
        canvas[bi + 1] = 56;
        canvas[bi + 2] = 56;
        canvas[bi + 3] = 255;
        alpha[di] = 255;
    }
    (canvas, alpha)
}

pub(crate) fn render_text_label_canvas(
    target_w: i32,
    target_h: i32,
    text: &str,
    font_scale: f32,
) -> (Vec<u8>, Vec<u8>) {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, HGDIOBJ, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    };
    use windows::core::PCWSTR;

    let tw = target_w.max(1) as usize;
    let th = target_h.max(1) as usize;

    let mut canvas = vec![0u8; tw * th * 4];
    let mut alpha_buf = vec![0u8; tw * th];
    let bg_r: u8 = 48;
    let bg_g: u8 = 48;
    let bg_b: u8 = 48;

    for i in 0..(tw * th) {
        let bi = i * 4;
        canvas[bi] = bg_b;
        canvas[bi + 1] = bg_g;
        canvas[bi + 2] = bg_r;
        canvas[bi + 3] = 255;
        alpha_buf[i] = 255;
    }

    if text.is_empty() {
        return (canvas, alpha_buf);
    }

    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.0.is_null() {
            return (canvas, alpha_buf);
        }

        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: tw as i32,
            biHeight: -(th as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0);
        let Ok(dib) = dib else {
            let _ = DeleteDC(dc);
            return (canvas, alpha_buf);
        };
        if bits_ptr.is_null() {
            let _ = DeleteObject(dib.into());
            let _ = DeleteDC(dc);
            return (canvas, alpha_buf);
        }

        let old_bmp = SelectObject(dc, HGDIOBJ(dib.0));

        {
            let pixels = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, tw * th * 4);
            for i in 0..(tw * th) {
                let bi = i * 4;
                pixels[bi] = bg_b;
                pixels[bi + 1] = bg_g;
                pixels[bi + 2] = bg_r;
                pixels[bi + 3] = 255;
            }
        }

        let base_font_size = match th {
            0..=60 => 14i32,
            61..=120 => 16,
            _ => 18,
        };
        let font_size = (base_font_size as f32 * font_scale).clamp(8.0, 200.0) as i32;
        let font_name = to_wide("Microsoft YaHei");
        let font = windows::Win32::Graphics::Gdi::CreateFontW(
            font_size,
            0,
            0,
            0,
            windows::Win32::Graphics::Gdi::FW_NORMAL.0 as i32,
            0,
            0,
            0,
            windows::Win32::Graphics::Gdi::DEFAULT_CHARSET,
            windows::Win32::Graphics::Gdi::OUT_TT_PRECIS,
            windows::Win32::Graphics::Gdi::CLIP_DEFAULT_PRECIS,
            windows::Win32::Graphics::Gdi::CLEARTYPE_QUALITY,
            (windows::Win32::Graphics::Gdi::VARIABLE_PITCH.0
                | windows::Win32::Graphics::Gdi::FF_SWISS.0) as u32,
            PCWSTR(font_name.as_ptr()),
        );
        let old_font = SelectObject(dc, HGDIOBJ(font.0));

        let _ = SetBkMode(dc, TRANSPARENT);
        let _ = SetTextColor(dc, COLORREF(0x00E8E8E8));

        let wide_text = to_wide(text);
        let padding = 12_i32;
        let mut rc = RECT {
            left: padding,
            top: padding,
            right: (tw as i32) - padding,
            bottom: (th as i32) - padding,
        };
        let dt_flags = windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(0x10 | 0x2000);
        let _ = windows::Win32::Graphics::Gdi::DrawTextW(
            dc,
            &mut wide_text_slice(&wide_text),
            &mut rc,
            dt_flags,
        );

        {
            let pixels = std::slice::from_raw_parts(bits_ptr as *const u8, tw * th * 4);
            canvas.copy_from_slice(pixels);
            for i in 0..(tw * th) {
                canvas[i * 4 + 3] = 255;
                alpha_buf[i] = 255;
            }
        }

        let _ = SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
        let _ = SelectObject(dc, old_bmp);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(dc);
    }

    (canvas, alpha_buf)
}

fn wide_text_slice(wide: &[u16]) -> Vec<u16> {
    wide.to_vec()
}

pub(crate) fn render_board_frame_canvas(
    target_w: i32,
    target_h: i32,
    theme_color: Option<u32>,
    selected: bool,
    preview: bool,
    dimmed: bool,
) -> (Vec<u8>, Vec<u8>) {
    let tw = target_w.max(1) as usize;
    let th = target_h.max(1) as usize;
    let mut canvas = vec![0u8; tw * th * 4];
    let mut alpha = vec![0u8; tw * th];

    let theme = theme_color.unwrap_or(0x3C8CE6);
    let tr = ((theme >> 16) & 0xFF) as u8;
    let tg = ((theme >> 8) & 0xFF) as u8;
    let tb = (theme & 0xFF) as u8;
    let bg_a = if preview { 98 } else if selected { 52 } else { 34 };
    let frame_a = if preview { 255 } else if selected { 245 } else { 220 };

    for y in 0..th {
        for x in 0..tw {
            paint_px(&mut canvas, &mut alpha, tw, x, y, tr, tg, tb, bg_a);
        }
    }

    let grid_step = 28usize;
    for y in (0..th).step_by(grid_step) {
        for x in 0..tw {
            paint_px(
                &mut canvas,
                &mut alpha,
                tw,
                x,
                y,
                tr.saturating_add(24),
                tg.saturating_add(24),
                tb.saturating_add(24),
                44,
            );
        }
    }
    for x in (0..tw).step_by(grid_step) {
        for y in 0..th {
            paint_px(
                &mut canvas,
                &mut alpha,
                tw,
                x,
                y,
                tr.saturating_add(24),
                tg.saturating_add(24),
                tb.saturating_add(24),
                44,
            );
        }
    }

    let frame = if preview { 6usize } else { 2usize };
    for y in 0..th {
        for x in 0..tw {
            if x < frame
                || x >= tw.saturating_sub(frame)
                || y < frame
                || y >= th.saturating_sub(frame)
            {
                paint_px(&mut canvas, &mut alpha, tw, x, y, tr, tg, tb, frame_a);
            }
        }
    }

    if preview {
        let glow_band = 6usize;
        for y in frame..th.saturating_sub(frame) {
            for x in frame..tw.saturating_sub(frame) {
                let dist_l = x - frame;
                let dist_r = tw.saturating_sub(frame + 1) - x;
                let dist_t = y - frame;
                let dist_b = th.saturating_sub(frame + 1) - y;
                let dist = dist_l.min(dist_r).min(dist_t).min(dist_b);
                if dist < glow_band {
                    let strength = ((glow_band - dist) as u8 * 26).min(168);
                    paint_px(
                        &mut canvas,
                        &mut alpha,
                        tw,
                        x,
                        y,
                        tr.saturating_sub(30),
                        tg.saturating_sub(30),
                        tb.saturating_sub(30),
                        strength,
                    );
                }
            }
        }

        if tw > frame * 2 + 2 && th > frame * 2 + 2 {
            let ring = frame + 1;
            for x in ring..tw.saturating_sub(ring) {
                paint_px(
                    &mut canvas,
                    &mut alpha,
                    tw,
                    x,
                    ring,
                    255,
                    218,
                    110,
                    220,
                );
                paint_px(
                    &mut canvas,
                    &mut alpha,
                    tw,
                    x,
                    th.saturating_sub(ring + 1),
                    255,
                    218,
                    110,
                    220,
                );
            }
            for y in ring..th.saturating_sub(ring) {
                paint_px(
                    &mut canvas,
                    &mut alpha,
                    tw,
                    ring,
                    y,
                    255,
                    218,
                    110,
                    220,
                );
                paint_px(
                    &mut canvas,
                    &mut alpha,
                    tw,
                    tw.saturating_sub(ring + 1),
                    y,
                    255,
                    218,
                    110,
                    220,
                );
            }
        }
    }

    if dimmed {
        for y in 0..th {
            for x in 0..tw {
                paint_px(&mut canvas, &mut alpha, tw, x, y, 30, 30, 30, 120);
            }
        }
    }

    (canvas, alpha)
}

pub(crate) fn draw_outline(canvas: &mut [u8], alpha: &mut [u8], w: usize, h: usize) {
    if w < 2 || h < 2 {
        return;
    }
    for x in 0..w {
        paint_px(canvas, alpha, w, x, 0, 0x96, 0x96, 0x96, 255);
        paint_px(canvas, alpha, w, x, h - 1, 0x96, 0x96, 0x96, 255);
    }
    for y in 0..h {
        paint_px(canvas, alpha, w, 0, y, 0x96, 0x96, 0x96, 255);
        paint_px(canvas, alpha, w, w - 1, y, 0x96, 0x96, 0x96, 255);
    }
}

pub(crate) fn draw_shadow_border(canvas: &mut [u8], alpha: &mut [u8], w: usize, h: usize) {
    if w < 6 || h < 6 {
        return;
    }
    for i in 1..4 {
        let shade = (28 + i as u8 * 20).min(180);
        for x in i..(w - i) {
            paint_px(canvas, alpha, w, x, i, shade, shade, shade, 180);
            paint_px(canvas, alpha, w, x, h - 1 - i, shade, shade, shade, 180);
        }
        for y in i..(h - i) {
            paint_px(canvas, alpha, w, i, y, shade, shade, shade, 180);
            paint_px(canvas, alpha, w, w - 1 - i, y, shade, shade, shade, 180);
        }
    }
}

pub(crate) fn paint_px(
    canvas: &mut [u8],
    alpha: &mut [u8],
    w: usize,
    x: usize,
    y: usize,
    r: u8,
    g: u8,
    b: u8,
    a: u8,
) {
    let di = y * w + x;
    let bi = di * 4;
    canvas[bi] = ((b as u16 * a as u16) / 255) as u8;
    canvas[bi + 1] = ((g as u16 * a as u16) / 255) as u8;
    canvas[bi + 2] = ((r as u16 * a as u16) / 255) as u8;
    canvas[bi + 3] = a;
    alpha[di] = a;
}

pub(crate) fn draw_theme_glow(
    canvas: &mut [u8],
    alpha: &mut [u8],
    w: usize,
    h: usize,
    color: u32,
    a: u8,
) {
    if w < 6 || h < 6 {
        return;
    }
    let r = ((color >> 16) & 0xFF) as u8;
    let g = ((color >> 8) & 0xFF) as u8;
    let b = (color & 0xFF) as u8;
    for i in 1..3 {
        for x in i..(w - i) {
            paint_px(canvas, alpha, w, x, i, r, g, b, a);
            paint_px(canvas, alpha, w, x, h - 1 - i, r, g, b, a);
        }
        for y in i..(h - i) {
            paint_px(canvas, alpha, w, i, y, r, g, b, a);
            paint_px(canvas, alpha, w, w - 1 - i, y, r, g, b, a);
        }
    }
}

// 为了可读性和类型安全，定义一个颜色结构体
#[derive(Clone, Copy)]
pub(crate) struct Color {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

// 定义一个边框“环”的属性
// 每一层1px宽的边框就是一个环
pub(crate) struct BorderRing {
    /// 从最外层向内的偏移量 (0代表最外层)
    offset: usize,
    /// 该环的颜色
    color: Color,
}

/// 在给定的偏移量处绘制一个1px宽的矩形边框环
fn draw_border_ring(
    canvas: &mut [u8],
    alpha: &mut [u8],
    w: usize,
    h: usize,
    ring: &BorderRing,
) {
    // 确保偏移量不会导致矩形无效
    if w <= ring.offset * 2 || h <= ring.offset * 2 {
        return;
    }

    let (r, g, b, a) = (ring.color.r, ring.color.g, ring.color.b, ring.color.a);
    let offset = ring.offset;

    // 水平线 (顶部和底部)
    for x in offset..w.saturating_sub(offset) {
        paint_px(canvas, alpha, w, x, offset, r, g, b, a);
        paint_px(canvas, alpha, w, x, h.saturating_sub(offset + 1), r, g, b, a);
    }

    // 垂直线 (左侧和右侧)
    // 从 offset + 1 开始循环以避免重复绘制角落
    for y in (offset + 1)..h.saturating_sub(offset + 1) {
        paint_px(canvas, alpha, w, offset, y, r, g, b, a);
        paint_px(canvas, alpha, w, w.saturating_sub(offset + 1), y, r, g, b, a);
    }
}

/// 使用数据驱动的方式绘制一个多层选择边框。
/// 样式的修改只需要调整 `rings` 数组中的数据。
pub(crate) fn draw_selection_border(canvas: &mut [u8], alpha: &mut [u8], w: usize, h: usize) {
    if w < 8 || h < 8 {
        return;
    }

    // Three-ring selection: outer dark → accent blue glow → inner light.
    // 在这里定义所有边框环的样式，易于修改和迭代
    let rings = [
        // Outer dark ring (2 px)
        // Accent blue glow ring (1 px)
        BorderRing { offset: 0, color: Color { r: 60, g: 140, b: 230, a: 255 } },
        BorderRing { offset: 1, color: Color { r: 60, g: 140, b: 230, a: 255 } },
        BorderRing { offset: 2, color: Color { r: 60, g: 140, b: 230, a: 255 } },
        BorderRing { offset: 3, color: Color { r: 60, g: 140, b: 230, a: 255 } },
        // BorderRing { offset: 4, color: Color { r: 60, g: 140, b: 230, a: 220 } },
        // BorderRing { offset: 5, color: Color { r: 60, g: 140, b: 230, a: 220 } },

    ];

    // 循环绘制定义好的每一层边框
    for ring in &rings {
        draw_border_ring(canvas, alpha, w, h, ring);
    }

    // Soft outer glow (有条件的额外边框)
    // 这种特殊逻辑可以单独处理
    if w > 10 && h > 10 {
        let soft_glow_ring = BorderRing {
            offset: 4,
            color: Color { r: 60, g: 140, b: 230, a: 60 },
        };
        draw_border_ring(canvas, alpha, w, h, &soft_glow_ring);
    }
}

const HI_RES_UPSCALE_THRESHOLD: f32 = 1.15;

fn extract_crop_with_padding(src: &RgbaImage, crop: &ViewRect) -> RgbaImage {
    let cw = (crop.w.round() as u32).max(1);
    let ch = (crop.h.round() as u32).max(1);
    let cx_f = crop.x.round();
    let cy_f = crop.y.round();

    let src_x = cx_f.max(0.0) as u32;
    let src_y = cy_f.max(0.0) as u32;
    let dst_x = (-cx_f).max(0.0) as u32;
    let dst_y = (-cy_f).max(0.0) as u32;
    let copy_w = cw
        .saturating_sub(dst_x)
        .min(src.width().saturating_sub(src_x));
    let copy_h = ch
        .saturating_sub(dst_y)
        .min(src.height().saturating_sub(src_y));

    if copy_w > 0 && copy_h > 0 && src_x < src.width() && src_y < src.height() {
        if dst_x == 0 && dst_y == 0 && copy_w == cw && copy_h == ch {
            imageops::crop_imm(src, src_x, src_y, copy_w, copy_h).to_image()
        } else {
            let mut out = RgbaImage::new(cw, ch);
            let sub = imageops::crop_imm(src, src_x, src_y, copy_w, copy_h).to_image();
            imageops::overlay(&mut out, &sub, dst_x as i64, dst_y as i64);
            out
        }
    } else {
        RgbaImage::new(cw, ch)
    }
}

fn estimate_content_scale(src_w: f32, src_h: f32, target_w: i32, target_h: i32, fill_mode: bool) -> f32 {
    let sw = src_w.max(1.0);
    let sh = src_h.max(1.0);
    let tw = target_w.max(1) as f32;
    let th = target_h.max(1) as f32;
    let sx = tw / sw;
    let sy = th / sh;
    if fill_mode {
        sx.max(sy)
    } else {
        sx.min(sy)
    }
}

fn should_use_hi_res_source(
    base: &RgbaImage,
    hi_res: Option<&RgbaImage>,
    source_w: f32,
    source_h: f32,
    target_w: i32,
    target_h: i32,
    fill_mode: bool,
) -> bool {
    let Some(hi) = hi_res else {
        return false;
    };

    if hi.width() <= base.width() && hi.height() <= base.height() {
        return false;
    }

    let scale = estimate_content_scale(source_w, source_h, target_w, target_h, fill_mode);
    scale > HI_RES_UPSCALE_THRESHOLD
}

fn rotation_cover_scale_for_viewport(
    src_w: f32,
    src_h: f32,
    target_w: i32,
    target_h: i32,
    rotation_deg: i32,
) -> f32 {
    let sw = src_w.max(1.0);
    let sh = src_h.max(1.0);
    let tw = target_w.max(1) as f32;
    let th = target_h.max(1) as f32;

    let rad = (rotation_deg.rem_euclid(360) as f32).to_radians();
    let c = rad.cos().abs();
    let s = rad.sin().abs();

    // Ensure the axis-aligned viewport is fully inside the rotated rectangle,
    // so no transparent corner triangles appear after rotation.
    let req_w = tw * c + th * s;
    let req_h = tw * s + th * c;

    (req_w / sw).max(req_h / sh).max(1.0)
}



pub(crate) fn ensure_prepared(meta: &mut WindowMeta, target_w: i32, target_h: i32) {
    if target_w <= 0 || target_h <= 0 {
        return;
    }

    let use_fast = Instant::now() < meta.interactive_until;

    if meta.prepared_w == target_w
        && meta.prepared_h == target_h
        && !meta.prepared_bgra.is_empty()
        && (use_fast || !meta.prepared_fast)
    {
        return;
    }

    match &meta.content {
        RenderContent::Image { base, mips, hi_res } => {
            let do_deform = meta.deform_render && meta.crop.is_none();
            let source_target_w = if meta.middle_rotating && meta.rotate_ref_w > 0 && meta.rotate_ref_h > 0 {
                meta.rotate_ref_w
            } else {
                target_w
            };
            let source_target_h = if meta.middle_rotating && meta.rotate_ref_w > 0 && meta.rotate_ref_h > 0 {
                meta.rotate_ref_h
            } else {
                target_h
            };

            let use_hi_res = if let Some(crop) = &meta.crop {
                should_use_hi_res_source(
                    base,
                    hi_res.as_ref(),
                    crop.w.max(1.0),
                    crop.h.max(1.0),
                    source_target_w,
                    source_target_h,
                    false,
                )
            } else {
                should_use_hi_res_source(
                    base,
                    hi_res.as_ref(),
                    base.width() as f32,
                    base.height() as f32,
                    source_target_w,
                    source_target_h,
                    do_deform,
                )
            };

            let cropped_img;
            let source_img: &RgbaImage = if let Some(crop) = &meta.crop {
                if use_hi_res {
                    if let Some(hi) = hi_res.as_ref() {
                        let sx = hi.width() as f32 / base.width().max(1) as f32;
                        let sy = hi.height() as f32 / base.height().max(1) as f32;
                        let scaled_crop = ViewRect {
                            x: crop.x * sx,
                            y: crop.y * sy,
                            w: (crop.w * sx).max(1.0),
                            h: (crop.h * sy).max(1.0),
                        };
                        cropped_img = extract_crop_with_padding(hi, &scaled_crop);
                    } else {
                        cropped_img = extract_crop_with_padding(base, crop);
                    }
                } else {
                    // Crop rect is stored in base-image coordinates.
                    cropped_img = extract_crop_with_padding(base, crop);
                }
                &cropped_img
            } else if use_hi_res {
                hi_res.as_ref().unwrap_or(base)
            } else if meta.middle_rotating && meta.rotate_ref_w > 0 && meta.rotate_ref_h > 0 {
                pick_source_image(base, mips, meta.rotate_ref_w, meta.rotate_ref_h)
            } else {
                pick_source_image(base, mips, target_w, target_h)
            };

            let mirrored_img;
            let mirrored_vertical_img;
            let src = if meta.mirrored || meta.mirrored_vertical {
                if meta.mirrored && meta.mirrored_vertical {
                    mirrored_img = imageops::flip_horizontal(source_img);
                    mirrored_vertical_img = imageops::flip_vertical(&mirrored_img);
                    &mirrored_vertical_img
                } else if meta.mirrored {
                    mirrored_img = imageops::flip_horizontal(source_img);
                    &mirrored_img
                } else {
                    mirrored_vertical_img = imageops::flip_vertical(source_img);
                    &mirrored_vertical_img
                }
            } else {
                source_img
            };

            let filtered_img;
            let src = if !meta.filters.is_empty() {
                filtered_img = apply_filters(src, &meta.filters);
                &filtered_img
            } else {
                src
            };
            let render_rotation_deg = (meta.rotation_deg + meta.view_rotation_deg).rem_euclid(360);

            let (mut canvas, mut alpha) =
                if meta.middle_rotating && meta.rotate_ref_w > 0 && meta.rotate_ref_h > 0 {
                    let base_w = meta.rotate_ref_w.max(1) as f32;
                    let base_h = meta.rotate_ref_h.max(1) as f32;
                    let scale_f = rotation_cover_scale_for_viewport(
                        base_w,
                        base_h,
                        target_w,
                        target_h,
                        render_rotation_deg,
                    );
                    let rotate_filter = if use_fast {
                        FilterType::Nearest
                    } else {
                        FilterType::CatmullRom
                    };
                    let pre_scaled = imageops::resize(
                        src,
                        (base_w * scale_f).round().max(1.0).min(16384.0) as u32,
                        (base_h * scale_f).round().max(1.0).min(16384.0) as u32,
                        rotate_filter,
                    );
                    let rotated = rotate_image(&pre_scaled, render_rotation_deg);
                    render_image_canvas_centered(&rotated, target_w, target_h, meta.shadow_enabled)
                } else {
                    let has_rotation = render_rotation_deg != 0;
                    if has_rotation {
                        // Pre-scale the source to the axis-aligned fit (same
                        // factor the unrotated path effectively uses), then
                        // rotate, then center-crop into the fixed canvas.
                        //
                        // Why no cover-fill?
                        //   - Per-angle cover causes the visible content size
                        //     to oscillate as the angle sweeps (wobble bug).
                        //   - A constant max-cover causes a sudden visual
                        //     jump the moment rotation deviates from 0°.
                        //   - Cover-fill also forces a renderer-side `.max(1.0)`
                        //     floor on the pre-scale that desyncs from the
                        //     in-window pan/zoom math, producing the
                        //     freeze-and-drift bugs at small scales.
                        //
                        // With no cover-fill, content keeps a constant size
                        // through the entire rotation; the only side-effect
                        // is that the canvas corners can show transparent
                        // triangles at non-orthogonal angles, which is the
                        // natural geometry of rotating an image inside a
                        // fixed axis-aligned rectangle.
                        let sw = src.width() as f32;
                        let sh = src.height() as f32;
                        let scale_x = target_w as f32 / sw.max(1.0);
                        let scale_y = target_h as f32 / sh.max(1.0);
                        let scale_f = scale_x.min(scale_y).max(0.0001);
                        let pre_w = (sw * scale_f).round().max(1.0).min(16384.0) as u32;
                        let pre_h = (sh * scale_f).round().max(1.0).min(16384.0) as u32;
                        let rotate_filter = if use_fast {
                            FilterType::Nearest
                        } else {
                            FilterType::CatmullRom
                        };
                        let pre_scaled = imageops::resize(src, pre_w, pre_h, rotate_filter);
                        let rotated = rotate_image(&pre_scaled, render_rotation_deg);
                        render_image_canvas_centered(&rotated, target_w, target_h, meta.shadow_enabled)
                    } else {
                        let do_deform = meta.deform_render && meta.crop.is_none();
                        if do_deform {
                            if use_fast {
                                render_image_canvas_fill_fast(src, target_w, target_h, meta.shadow_enabled)
                            } else {
                                render_image_canvas_fill(
                                    src,
                                    target_w,
                                    target_h,
                                    FilterType::CatmullRom,
                                    meta.shadow_enabled,
                                )
                            }
                        } else if use_fast {
                            render_image_canvas_fast(src, target_w, target_h, meta.shadow_enabled)
                        } else {
                            render_image_canvas(src, target_w, target_h, FilterType::CatmullRom, meta.shadow_enabled)
                        }
                    }
                };

            if meta.selected_highlight {
                draw_selection_border(&mut canvas, &mut alpha, target_w as usize, target_h as usize);
            }
            if let Some(color) = meta.theme_color {
                draw_theme_glow(&mut canvas, &mut alpha, target_w as usize, target_h as usize, color, 90);
            }
            if Instant::now() < meta.preview_emphasis_until {
                draw_theme_glow(&mut canvas, &mut alpha, target_w as usize, target_h as usize, 0xF29D38, 150);
            }

            meta.prepared_bgra = canvas;
            meta.prepared_alpha = alpha;
        }
        RenderContent::AnimatedImage {
            frames,
            current_frame_idx,
            ..
        } => {
            let frame_img = &frames[*current_frame_idx].image;
            let use_fast_filter = if use_fast {
                FilterType::Nearest
            } else {
                FilterType::CatmullRom
            };
            let (mut canvas, mut alpha) = if meta.deform_render {
                if use_fast {
                    render_image_canvas_fill_fast(frame_img, target_w, target_h, meta.shadow_enabled)
                } else {
                    render_image_canvas_fill(frame_img, target_w, target_h, use_fast_filter, meta.shadow_enabled)
                }
            } else if use_fast {
                render_image_canvas_fast(frame_img, target_w, target_h, meta.shadow_enabled)
            } else {
                render_image_canvas(frame_img, target_w, target_h, use_fast_filter, meta.shadow_enabled)
            };

            if meta.selected_highlight {
                draw_selection_border(&mut canvas, &mut alpha, target_w as usize, target_h as usize);
            }
            if let Some(color) = meta.theme_color {
                draw_theme_glow(&mut canvas, &mut alpha, target_w as usize, target_h as usize, color, 90);
            }
            if Instant::now() < meta.preview_emphasis_until {
                draw_theme_glow(&mut canvas, &mut alpha, target_w as usize, target_h as usize, 0xF29D38, 150);
            }

            meta.prepared_bgra = canvas;
            meta.prepared_alpha = alpha;
        }
        RenderContent::Video {
            player,
            cached_frame,
            ..
        } => {
            if let Some(frame_img) = cached_frame {
                let (mut canvas, mut alpha) = if use_fast {
                    render_image_canvas_fast(frame_img, target_w, target_h, meta.shadow_enabled)
                } else {
                    render_image_canvas(frame_img, target_w, target_h, FilterType::CatmullRom, meta.shadow_enabled)
                };
                if meta.selected_highlight {
                    draw_selection_border(&mut canvas, &mut alpha, target_w as usize, target_h as usize);
                }
                if let Some(color) = meta.theme_color {
                    draw_theme_glow(&mut canvas, &mut alpha, target_w as usize, target_h as usize, color, 90);
                }
                draw_video_controls(
                    &mut canvas,
                    &mut alpha,
                    target_w.max(1) as usize,
                    target_h.max(1) as usize,
                    meta.video_controls_visible,
                    player.is_paused(),
                    player.current_pts(),
                    player.duration(),
                    player.is_muted(),
                    player.volume(),
                );
                meta.prepared_bgra = canvas;
                meta.prepared_alpha = alpha;
            } else if player.has_failed() {
                let (mut canvas, mut alpha) = render_text_label_canvas(target_w, target_h, "Video load failed", 1.0);
                draw_outline(&mut canvas, &mut alpha, target_w as usize, target_h as usize);
                meta.prepared_bgra = canvas;
                meta.prepared_alpha = alpha;
            } else if !player.is_ready() {
                let (mut canvas, mut alpha) = render_text_label_canvas(target_w, target_h, "Loading video...", 1.0);
                draw_outline(&mut canvas, &mut alpha, target_w as usize, target_h as usize);
                meta.prepared_bgra = canvas;
                meta.prepared_alpha = alpha;
            } else {
                let (mut canvas, mut alpha) = render_text_label_canvas(target_w, target_h, "Preparing frames...", 1.0);
                draw_outline(&mut canvas, &mut alpha, target_w as usize, target_h as usize);
                meta.prepared_bgra = canvas;
                meta.prepared_alpha = alpha;
            }
        }
        RenderContent::Label { text } => {
            let (mut canvas, mut alpha) = render_text_label_canvas(target_w, target_h, text, meta.font_scale);
            if meta.shadow_enabled {
                draw_shadow_border(&mut canvas, &mut alpha, target_w as usize, target_h as usize);
            }
            draw_outline(&mut canvas, &mut alpha, target_w as usize, target_h as usize);
            if meta.selected_highlight {
                draw_selection_border(&mut canvas, &mut alpha, target_w as usize, target_h as usize);
            }
            if let Some(color) = meta.theme_color {
                draw_theme_glow(&mut canvas, &mut alpha, target_w as usize, target_h as usize, color, 90);
            }
            if Instant::now() < meta.preview_emphasis_until {
                draw_theme_glow(&mut canvas, &mut alpha, target_w as usize, target_h as usize, 0xF29D38, 150);
            }
            meta.prepared_bgra = canvas;
            meta.prepared_alpha = alpha;
        }
        RenderContent::GroupFrame => {
            let preview = Instant::now() < meta.preview_emphasis_until;
            let dimmed = Instant::now() < meta.drag_dim_until;
            let (mut canvas, mut alpha) = render_board_frame_canvas(
                target_w,
                target_h,
                meta.theme_color,
                meta.selected_highlight,
                preview,
                dimmed,
            );
            if meta.selected_highlight {
                draw_selection_border(&mut canvas, &mut alpha, target_w as usize, target_h as usize);
            }
            meta.prepared_bgra = canvas;
            meta.prepared_alpha = alpha;
        }
    }

    meta.prepared_w = target_w;
    meta.prepared_h = target_h;
    meta.prepared_fast = use_fast;
    meta.rgn_needs_update = true;
}

pub(crate) fn build_render_content(sticker: &Sticker) -> RenderContent {
    match &sticker.source {
        StickerSource::File(path) => {
            // Try specialized multimedia decoders first (GIF, PSD, CLIP, video).
            if let Some(result) = crate::sticker::media::try_decode_media(path) {
                match result {
                    Ok(crate::sticker::media::DecodedMedia::StaticImage(img)) => {
                        return build_content_from_rgba(img)
                            .unwrap_or(RenderContent::Label { text: String::new() });
                    }
                    Ok(crate::sticker::media::DecodedMedia::AnimatedImage { frames, loop_count }) => {
                        if frames.is_empty() {
                            return RenderContent::Label { text: String::new() };
                        }
                        return RenderContent::AnimatedImage {
                            frames,
                            current_frame_idx: 0,
                            loop_count,
                            loops_done: 0,
                        };
                    }
                    Ok(crate::sticker::media::DecodedMedia::Video(player)) => {
                        return RenderContent::Video {
                            player,
                            cached_frame: None,
                            frame_version: 0,
                        };
                    }
                    Err(_) => {
                        // Fall through to standard image loader.
                    }
                }
            }
            load_image(path).unwrap_or(RenderContent::Label { text: String::new() })
        }
        StickerSource::Buffer(buf) => {
            // Try specialized decoders for buffer (GIF, PSD).
            if let Some(result) =
                crate::sticker::media::try_decode_media_from_memory(buf, detect_buffer_format(buf))
            {
                match result {
                    Ok(crate::sticker::media::DecodedMedia::StaticImage(img)) => {
                        return build_content_from_rgba(img)
                            .unwrap_or(RenderContent::Label { text: String::new() });
                    }
                    Ok(crate::sticker::media::DecodedMedia::AnimatedImage { frames, loop_count }) => {
                        if frames.is_empty() {
                            return RenderContent::Label { text: String::new() };
                        }
                        return RenderContent::AnimatedImage {
                            frames,
                            current_frame_idx: 0,
                            loop_count,
                            loops_done: 0,
                        };
                    }
                    _ => {}
                }
            }
            load_image_from_memory(buf).unwrap_or(RenderContent::Label { text: String::new() })
        }
        StickerSource::Group(_) => RenderContent::GroupFrame,
        StickerSource::Text(t) => RenderContent::Label { text: t.clone() },
        StickerSource::Html(h) => RenderContent::Label {
            text: crate::sticker::sticker_core::strip_html_tags(h),
        },
        _ => RenderContent::Label {
            text: String::new(),
        },
    }
}

/// Detect the format of an in-memory buffer by magic bytes.
fn detect_buffer_format(buf: &[u8]) -> Option<&'static str> {
    if buf.len() >= 6 && (buf.starts_with(b"GIF87a") || buf.starts_with(b"GIF89a")) {
        return Some("gif");
    }
    if buf.len() >= 4 && buf.starts_with(b"8BPS") {
        return Some("psd");
    }
    None
}

pub(crate) fn load_image(path: &Path) -> io::Result<RenderContent> {
    let reader = ImageReader::open(path)
        .map_err(|err| io::Error::other(err.to_string()))?
        .with_guessed_format()
        .map_err(|err| io::Error::other(err.to_string()))?;
    let img = reader
        .decode()
        .map_err(|err| io::Error::other(err.to_string()))?
        .to_rgba8();

    build_content_from_rgba(img)
}

pub(crate) fn load_image_from_memory(buf: &[u8]) -> io::Result<RenderContent> {
    let img = image::load_from_memory(buf)
        .map_err(|err| io::Error::other(err.to_string()))?
        .to_rgba8();

    build_content_from_rgba(img)
}

pub(crate) fn build_content_from_rgba(img: RgbaImage) -> io::Result<RenderContent> {
    let (w, h) = (img.width(), img.height());

    // Cap the base resolution to avoid extreme memory usage and rendering lag
    // for very large images (e.g. >10 MB raw pixel data).  The limit of 4096
    // on the longest side keeps quality high while preventing multi-second
    // freeze during mip generation and per-frame scaling.
    const MAX_BASE_DIM: u32 = 4096;
    let (base, hi_res) = if w > MAX_BASE_DIM || h > MAX_BASE_DIM {
        let scale = MAX_BASE_DIM as f32 / (w.max(h)) as f32;
        let nw = (w as f32 * scale).round().max(1.0) as u32;
        let nh = (h as f32 * scale).round().max(1.0) as u32;
        (imageops::resize(&img, nw, nh, FilterType::Lanczos3), Some(img))
    } else {
        (img, None)
    };

    let (bw, bh) = (base.width(), base.height());
    let rgba = base.into_raw();

    let mut mips: Vec<RgbaImage> = Vec::new();
    let mut current = RgbaImage::from_raw(bw, bh, rgba.clone())
        .ok_or_else(|| io::Error::other("invalid image buffer"))?;
    while current.width() > 64 && current.height() > 64 {
        let nw = (current.width() / 2).max(1);
        let nh = (current.height() / 2).max(1);
        current = imageops::resize(&current, nw, nh, FilterType::Triangle);
        mips.push(current.clone());
    }

    Ok(RenderContent::Image {
        base: RgbaImage::from_raw(bw, bh, rgba)
            .ok_or_else(|| io::Error::other("invalid base image"))?,
        mips,
        hi_res,
    })
}

/// 始终挑选尺寸“大于等于”目标大小的最小 Mipmap 以避免被强行放大变糊
pub(crate) fn pick_source_image<'a>(
    base: &'a RgbaImage,
    mips: &'a [RgbaImage],
    target_w: i32,
    target_h: i32,
) -> &'a RgbaImage {
    let mut best = base;
    for m in mips {
        if (m.width() as i32) >= target_w && (m.height() as i32) >= target_h {
            best = m;
        } else {
            break;
        }
    }
    best
}

pub(crate) fn rotate_image(src: &RgbaImage, deg: i32) -> RgbaImage {
    let normalized = deg.rem_euclid(360);
    match normalized {
        0 => src.clone(),
        90 => imageops::rotate90(src),
        180 => imageops::rotate180(src),
        270 => imageops::rotate270(src),
        _ => rotate_image_any(src, normalized as f32),
    }
}

pub(crate) fn rotate_image_any(src: &RgbaImage, deg: f32) -> RgbaImage {
    let rad = deg.to_radians();
    let (sin_t, cos_t) = rad.sin_cos();

    let sw = src.width() as f32;
    let sh = src.height() as f32;
    let dw = (sw * cos_t.abs() + sh * sin_t.abs()).ceil().max(1.0).min(16384.0) as u32;
    let dh = (sw * sin_t.abs() + sh * cos_t.abs()).ceil().max(1.0).min(16384.0) as u32;

    let src_cx = (sw - 1.0) * 0.5;
    let src_cy = (sh - 1.0) * 0.5;
    let dst_cx = (dw as f32 - 1.0) * 0.5;
    let dst_cy = (dh as f32 - 1.0) * 0.5;

    let mut dst = RgbaImage::new(dw, dh);
    for y in 0..dh {
        for x in 0..dw {
            let rx = x as f32 - dst_cx;
            let ry = y as f32 - dst_cy;

            let sx = rx * cos_t + ry * sin_t + src_cx;
            let sy = -rx * sin_t + ry * cos_t + src_cy;

            if sx >= 0.0 && sy >= 0.0 && sx < sw && sy < sh {
                let sxu = sx.round().clamp(0.0, sw - 1.0) as u32;
                let syu = sy.round().clamp(0.0, sh - 1.0) as u32;
                let px = src.get_pixel(sxu, syu);
                dst.put_pixel(x, y, *px);
            }
        }
    }

    dst
}

pub(crate) fn apply_filters(src: &RgbaImage, filters: &[StickerFilter]) -> RgbaImage {
    let (w, h) = (src.width(), src.height());
    let mut data = src.as_raw().clone();

    for filter in filters {
        match filter {
            StickerFilter::Grayscale(amount) => {
                let mix = (*amount as f32 / 100.0).clamp(0.0, 1.0);
                for i in (0..data.len()).step_by(4) {
                    let r = data[i] as f32;
                    let g = data[i + 1] as f32;
                    let b = data[i + 2] as f32;
                    let gray = 0.299 * r + 0.587 * g + 0.114 * b;
                    data[i] = (r + (gray - r) * mix).round().clamp(0.0, 255.0) as u8;
                    data[i + 1] = (g + (gray - g) * mix).round().clamp(0.0, 255.0) as u8;
                    data[i + 2] = (b + (gray - b) * mix).round().clamp(0.0, 255.0) as u8;
                }
            }
            StickerFilter::Invert(amount) => {
                let mix = (*amount as f32 / 100.0).clamp(0.0, 1.0);
                for i in (0..data.len()).step_by(4) {
                    let inv_r = 255.0 - data[i] as f32;
                    let inv_g = 255.0 - data[i + 1] as f32;
                    let inv_b = 255.0 - data[i + 2] as f32;
                    data[i] = (data[i] as f32 + (inv_r - data[i] as f32) * mix)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    data[i + 1] = (data[i + 1] as f32 + (inv_g - data[i + 1] as f32) * mix)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    data[i + 2] = (data[i + 2] as f32 + (inv_b - data[i + 2] as f32) * mix)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }
            StickerFilter::Brightness(pct) => {
                let factor = (1.0 + *pct as f32 / 100.0).max(0.0);
                for i in (0..data.len()).step_by(4) {
                    data[i] = (data[i] as f32 * factor).round().clamp(0.0, 255.0) as u8;
                    data[i + 1] = (data[i + 1] as f32 * factor).round().clamp(0.0, 255.0) as u8;
                    data[i + 2] = (data[i + 2] as f32 * factor).round().clamp(0.0, 255.0) as u8;
                }
            }
            StickerFilter::Saturation(pct) => {
                let factor = (1.0 + *pct as f32 / 100.0).max(0.0);
                for i in (0..data.len()).step_by(4) {
                    let r = data[i] as f32;
                    let g = data[i + 1] as f32;
                    let b = data[i + 2] as f32;
                    let gray = 0.299 * r + 0.587 * g + 0.114 * b;
                    data[i] = (gray + (r - gray) * factor).round().clamp(0.0, 255.0) as u8;
                    data[i + 1] = (gray + (g - gray) * factor).round().clamp(0.0, 255.0) as u8;
                    data[i + 2] = (gray + (b - gray) * factor).round().clamp(0.0, 255.0) as u8;
                }
            }
            StickerFilter::Hue(deg) => {
                let shift = *deg as f32;
                for i in (0..data.len()).step_by(4) {
                    let (h, s, l) = rgb_to_hsl(data[i], data[i + 1], data[i + 2]);
                    let new_h = (h + shift).rem_euclid(360.0);
                    let (r, g, b) = hsl_to_rgb(new_h, s, l);
                    data[i] = r;
                    data[i + 1] = g;
                    data[i + 2] = b;
                }
            }
        }
    }

    RgbaImage::from_raw(w, h, data).unwrap_or_else(|| src.clone())
}

pub(crate) fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let r = r as f32 / 255.0;
    let g = g as f32 / 255.0;
    let b = b as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;

    if (max - min).abs() < f32::EPSILON {
        return (0.0, 0.0, l);
    }

    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };

    let h = if (max - r).abs() < f32::EPSILON {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) * 60.0
    } else if (max - g).abs() < f32::EPSILON {
        ((b - r) / d + 2.0) * 60.0
    } else {
        ((r - g) / d + 4.0) * 60.0
    };

    (h, s, l)
}

pub(crate) fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    if s.abs() < f32::EPSILON {
        let v = (l * 255.0).round() as u8;
        return (v, v, v);
    }

    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let h = h / 360.0;

    let r = hue_to_channel(p, q, h + 1.0 / 3.0);
    let g = hue_to_channel(p, q, h);
    let b = hue_to_channel(p, q, h - 1.0 / 3.0);

    (
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    )
}

pub(crate) fn hue_to_channel(p: f32, q: f32, mut t: f32) -> f32 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 0.5 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}
