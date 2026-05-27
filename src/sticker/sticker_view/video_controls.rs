use std::time::Duration;

use super::render::paint_px;
use super::{VIDEO_CONTROL_BTN_W, VIDEO_CONTROL_H, VIDEO_CONTROL_PAD, VIDEO_CONTROL_TIME_W, VIDEO_CONTROL_VOLUME_W};

#[derive(Clone, Copy)]
pub(super) struct VideoControlLayout {
    pub(super) y0: i32,
    pub(super) play_x0: i32,
    pub(super) play_x1: i32,
    pub(super) time_x0: i32,
    pub(super) time_x1: i32,
    pub(super) progress_x0: i32,
    pub(super) progress_x1: i32,
    pub(super) remain_x0: i32,
    pub(super) remain_x1: i32,
    pub(super) mute_x0: i32,
    pub(super) mute_x1: i32,
    pub(super) vol_x0: i32,
    pub(super) vol_x1: i32,
    pub(super) fs_x0: i32,
    pub(super) fs_x1: i32,
}

pub(super) fn calc_video_control_layout(w: i32, h: i32) -> Option<VideoControlLayout> {
    if w < 280 || h < VIDEO_CONTROL_H + 10 {
        return None;
    }
    let y0 = h - VIDEO_CONTROL_H;
    let play_x0 = VIDEO_CONTROL_PAD;
    let play_x1 = play_x0 + VIDEO_CONTROL_BTN_W;

    let fs_x1 = w - VIDEO_CONTROL_PAD;
    let fs_x0 = fs_x1 - VIDEO_CONTROL_BTN_W;
    let vol_x1 = fs_x0 - VIDEO_CONTROL_PAD;
    let vol_x0 = vol_x1 - VIDEO_CONTROL_VOLUME_W;
    let mute_x1 = vol_x0 - VIDEO_CONTROL_PAD;
    let mute_x0 = mute_x1 - VIDEO_CONTROL_BTN_W;
    let time_x0 = play_x1 + VIDEO_CONTROL_PAD;
    let time_x1 = time_x0 + VIDEO_CONTROL_TIME_W;
    let progress_x0 = time_x0;
    let progress_x1 = (mute_x0 - VIDEO_CONTROL_PAD).max(progress_x0 + 80);
    let remain_x0 = time_x1 + 8;
    let remain_x1 = progress_x1;

    if remain_x1 <= remain_x0 + 30 || mute_x0 <= time_x1 + 24 || vol_x0 <= mute_x1 {
        return None;
    }

    Some(VideoControlLayout {
        y0,
        play_x0,
        play_x1,
        time_x0,
        time_x1,
        progress_x0,
        progress_x1,
        remain_x0,
        remain_x1,
        mute_x0,
        mute_x1,
        vol_x0,
        vol_x1,
        fs_x0,
        fs_x1,
    })
}

pub(crate) fn draw_video_controls(
    canvas: &mut [u8],
    alpha: &mut [u8],
    w: usize,
    h: usize,
    visible: bool,
    paused: bool,
    current: Duration,
    total: Duration,
    muted: bool,
    volume: f32,
) {
    if !visible || w < 24 || h < 24 {
        return;
    }

    let Some(layout) = calc_video_control_layout(w as i32, h as i32) else {
        return;
    };
    let bar_h = VIDEO_CONTROL_H.max(20) as usize;
    let y0 = layout.y0.max(0) as usize;

    for y in y0..h {
        for x in 0..w {
            paint_px(canvas, alpha, w, x, y, 16, 16, 16, 185);
        }
    }

    let btn_x0 = layout.play_x0.max(0) as usize;
    let btn_x1 = layout.play_x1.max(0) as usize;
    let cy = y0 + bar_h / 2;

    if paused {
        for yy in cy.saturating_sub(6)..=(cy + 6).min(h - 1) {
            let rel = yy as i32 - cy as i32;
            let span = (6 - rel.abs()).max(0) as usize;
            let x = btn_x0 + 6;
            let end = (x + span).min(btn_x1.saturating_sub(3));
            for xx in x..end {
                paint_px(canvas, alpha, w, xx, yy, 240, 240, 240, 230);
            }
        }
    } else {
        let x1 = btn_x0 + 9;
        let x2 = btn_x0 + 16;
        for yy in cy.saturating_sub(6)..=(cy + 6).min(h - 1) {
            for xx in x1..=(x1 + 2).min(btn_x1.saturating_sub(2)) {
                paint_px(canvas, alpha, w, xx, yy, 240, 240, 240, 230);
            }
            for xx in x2..=(x2 + 2).min(btn_x1.saturating_sub(2)) {
                paint_px(canvas, alpha, w, xx, yy, 240, 240, 240, 230);
            }
        }
    }

    let prog_x0 = layout.progress_x0.max(0) as usize;
    let prog_x1 = layout.progress_x1.max(0) as usize;
    if prog_x1 <= prog_x0 + 2 {
        return;
    }

    let track_y = cy.saturating_sub(1);
    let track_y2 = (track_y + 3).min(h - 1);
    for yy in track_y..=track_y2 {
        for xx in prog_x0..prog_x1 {
            paint_px(canvas, alpha, w, xx, yy, 56, 66, 76, 210);
        }
    }

    let ratio = if total.is_zero() {
        0.0
    } else {
        (current.as_secs_f64() / total.as_secs_f64()).clamp(0.0, 1.0)
    };
    let fill = ((prog_x1 - prog_x0) as f64 * ratio) as usize;
    for yy in track_y..=track_y2 {
        for xx in prog_x0..(prog_x0 + fill).min(prog_x1) {
            paint_px(canvas, alpha, w, xx, yy, 31, 122, 214, 245);
        }
    }

    let knob_x = (prog_x0 + fill).min(prog_x1.saturating_sub(1));
    for yy in track_y.saturating_sub(3)..=(track_y2 + 3).min(h - 1) {
        for xx in knob_x.saturating_sub(3)..=(knob_x + 3).min(w - 1) {
            paint_px(canvas, alpha, w, xx, yy, 232, 242, 255, 250);
        }
    }

    let current_text = format_mmss(current);
    let remain_text = format!(
        "-{} / {}",
        format_mmss(total.saturating_sub(current.min(total))),
        format_mmss(total)
    );
    let cur_tx = (layout.time_x0 + 4).max(0) as usize;
    let cur_ty = y0.saturating_add(8);
    draw_video_time_text(
        canvas,
        alpha,
        w,
        h,
        cur_tx,
        cur_ty,
        &current_text,
        (245, 249, 255),
        240,
    );

    let rem_tx = (layout.remain_x0 + 1).max(0) as usize;
    draw_video_time_text(
        canvas,
        alpha,
        w,
        h,
        rem_tx,
        cur_ty,
        &remain_text,
        (210, 214, 220),
        230,
    );

    let mute_x0 = layout.mute_x0.max(0) as usize;
    let mute_x1 = layout.mute_x1.max(0) as usize;
    let spk_color = if muted || volume <= 0.01 {
        (210u8, 110u8, 110u8)
    } else {
        (236u8, 236u8, 236u8)
    };
    let sx = mute_x0 + 7;
    for yy in cy.saturating_sub(4)..=(cy + 4).min(h - 1) {
        for xx in sx..=(sx + 3).min(mute_x1.saturating_sub(2)) {
            paint_px(canvas, alpha, w, xx, yy, spk_color.0, spk_color.1, spk_color.2, 240);
        }
    }
    for yy in cy.saturating_sub(6)..=(cy + 6).min(h - 1) {
        let rel = (yy as i32 - cy as i32).abs() as usize;
        let wing = 6usize.saturating_sub(rel / 2);
        let start = sx + 4;
        let end = (start + wing).min(mute_x1.saturating_sub(1));
        for xx in start..end {
            paint_px(canvas, alpha, w, xx, yy, spk_color.0, spk_color.1, spk_color.2, 235);
        }
    }
    if muted || volume <= 0.01 {
        for d in 0..8usize {
            let x = (sx + 11 + d).min(mute_x1.saturating_sub(1));
            let y = (cy.saturating_sub(4) + d).min(h - 1);
            paint_px(canvas, alpha, w, x, y, 235, 95, 95, 245);
        }
    }

    let fs_x0 = layout.fs_x0.max(0) as usize;
    let fs_x1 = layout.fs_x1.max(0) as usize;
    if fs_x1 > fs_x0 + 8 {
        let l = fs_x0 + 8;
        let r = fs_x1.saturating_sub(8);
        let t = cy.saturating_sub(6);
        let b = (cy + 6).min(h - 1);
        for d in 0..4usize {
            paint_px(canvas, alpha, w, l + d, t, 225, 233, 244, 238);
            paint_px(canvas, alpha, w, l, t + d, 225, 233, 244, 238);
            paint_px(canvas, alpha, w, r.saturating_sub(d), t, 225, 233, 244, 238);
            paint_px(canvas, alpha, w, r, t + d, 225, 233, 244, 238);
            paint_px(canvas, alpha, w, l + d, b, 225, 233, 244, 238);
            paint_px(canvas, alpha, w, l, b.saturating_sub(d), 225, 233, 244, 238);
            paint_px(canvas, alpha, w, r.saturating_sub(d), b, 225, 233, 244, 238);
            paint_px(canvas, alpha, w, r, b.saturating_sub(d), 225, 233, 244, 238);
        }
    }

    let vol_x0 = layout.vol_x0.max(0) as usize;
    let vol_x1 = layout.vol_x1.max(0) as usize;
    if vol_x1 > vol_x0 + 2 {
        let vol_top = cy.saturating_sub(7);
        let vol_bottom = (cy + 7).min(h - 1);
        let span = (vol_x1 - vol_x0).max(1);
        let v = if muted { 0.0 } else { volume.clamp(0.0, 1.0) };
        let fill_end = vol_x0 + ((span as f32) * v) as usize;

        for xx in vol_x0..vol_x1 {
            let t = (xx - vol_x0) as f32 / span as f32;
            let y_top = vol_bottom.saturating_sub(((vol_bottom - vol_top) as f32 * t) as usize);
            for yy in y_top..=vol_bottom {
                let active = xx <= fill_end;
                let (r, g, b, a) = if active {
                    (225, 235, 246, 240)
                } else {
                    (95, 103, 114, 205)
                };
                paint_px(canvas, alpha, w, xx, yy, r, g, b, a);
            }
        }

        let knob_x = fill_end.min(vol_x1.saturating_sub(1));
        for yy in vol_top.saturating_sub(1)..=(vol_bottom + 1).min(h - 1) {
            paint_px(canvas, alpha, w, knob_x, yy, 245, 249, 255, 245);
            if knob_x + 1 < w {
                paint_px(canvas, alpha, w, knob_x + 1, yy, 210, 218, 232, 220);
            }
        }
    }
}

fn format_mmss(d: Duration) -> String {
    let total = d.as_secs();
    let m = (total / 60) % 60;
    let s = total % 60;
    let h = total / 3600;
    if h > 0 {
        format!("{:02}:{:02}:{:02}", h, m, s)
    } else {
        format!("{:02}:{:02}", m, s)
    }
}

fn draw_video_time_text(
    canvas: &mut [u8],
    alpha: &mut [u8],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    text: &str,
    rgb: (u8, u8, u8),
    a: u8,
) {
    let scale = 1usize;
    let mut cx = x0;
    for ch in text.chars() {
        if ch == ' ' {
            cx += 4;
            continue;
        }
        let Some(glyph) = video_time_glyph(ch) else {
            cx += 4;
            continue;
        };
        for gy in 0..7usize {
            for gx in 0..5usize {
                if glyph[gy * 5 + gx] == 0 {
                    continue;
                }
                for sy in 0..scale {
                    for sx in 0..scale {
                        let px = cx + gx * scale + sx;
                        let py = y0 + gy * scale + sy;
                        if px < w && py < h {
                            paint_px(canvas, alpha, w, px, py, rgb.0, rgb.1, rgb.2, a);
                        }
                    }
                }
            }
        }
        cx += 6;
    }
}

fn video_time_glyph(ch: char) -> Option<&'static [u8; 35]> {
    #[rustfmt::skip]
    const DIGITS: [[u8; 35]; 10] = [
        [0,1,1,1,0, 1,0,0,0,1, 1,0,0,1,1, 1,0,1,0,1, 1,1,0,0,1, 1,0,0,0,1, 0,1,1,1,0],
        [0,0,1,0,0, 0,1,1,0,0, 0,0,1,0,0, 0,0,1,0,0, 0,0,1,0,0, 0,0,1,0,0, 0,1,1,1,0],
        [0,1,1,1,0, 1,0,0,0,1, 0,0,0,0,1, 0,0,1,1,0, 0,1,0,0,0, 1,0,0,0,0, 1,1,1,1,1],
        [0,1,1,1,0, 1,0,0,0,1, 0,0,0,0,1, 0,0,1,1,0, 0,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0],
        [0,0,0,1,0, 0,0,1,1,0, 0,1,0,1,0, 1,0,0,1,0, 1,1,1,1,1, 0,0,0,1,0, 0,0,0,1,0],
        [1,1,1,1,1, 1,0,0,0,0, 1,1,1,1,0, 0,0,0,0,1, 0,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0],
        [0,1,1,1,0, 1,0,0,0,0, 1,1,1,1,0, 1,0,0,0,1, 1,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0],
        [1,1,1,1,1, 0,0,0,0,1, 0,0,0,1,0, 0,0,1,0,0, 0,0,1,0,0, 0,0,1,0,0, 0,0,1,0,0],
        [0,1,1,1,0, 1,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0, 1,0,0,0,1, 1,0,0,0,1, 0,1,1,1,0],
        [0,1,1,1,0, 1,0,0,0,1, 1,0,0,0,1, 0,1,1,1,1, 0,0,0,0,1, 0,0,0,0,1, 0,1,1,1,0],
    ];
    #[rustfmt::skip]
    const COLON: [u8; 35] = [0,0,0,0,0, 0,0,1,0,0, 0,0,0,0,0, 0,0,0,0,0, 0,0,0,0,0, 0,0,1,0,0, 0,0,0,0,0];
    #[rustfmt::skip]
    const DASH: [u8; 35] = [0,0,0,0,0, 0,0,0,0,0, 0,0,0,0,0, 1,1,1,1,1, 0,0,0,0,0, 0,0,0,0,0, 0,0,0,0,0];
    #[rustfmt::skip]
    const SLASH: [u8; 35] = [0,0,0,0,1, 0,0,0,1,0, 0,0,1,0,0, 0,1,0,0,0, 1,0,0,0,0, 0,0,0,0,0, 0,0,0,0,0];

    match ch {
        '0'..='9' => Some(&DIGITS[ch as usize - '0' as usize]),
        ':' => Some(&COLON),
        '-' => Some(&DASH),
        '/' => Some(&SLASH),
        _ => None,
    }
}
