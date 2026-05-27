// File: src/sticker/media/animated_image.rs
//
// Animated GIF decoder using the `gif` crate.
// Decodes all frames into RgbaImage with per-frame durations.

use std::fs::File;
use std::io::{self, BufReader, Cursor};
use std::path::Path;
use std::time::Duration;

use gif::{DecodeOptions, DisposalMethod};
use image::RgbaImage;

use super::{DecodedFrame, DecodedMedia};

/// Decode an animated GIF from a file path.
pub fn decode_gif(path: &Path) -> io::Result<DecodedMedia> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    decode_gif_reader(reader)
}

/// Decode an animated GIF from an in-memory buffer.
pub fn decode_gif_from_memory(buf: &[u8]) -> io::Result<DecodedMedia> {
    let cursor = Cursor::new(buf);
    decode_gif_reader(cursor)
}

fn decode_gif_reader<R: io::Read>(reader: R) -> io::Result<DecodedMedia> {
    let mut opts = DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);

    let mut decoder = opts
        .read_info(reader)
        .map_err(|e| io::Error::other(e.to_string()))?;

    let width = decoder.width() as u32;
    let height = decoder.height() as u32;
    let global_bg = decoder.bg_color()
        .map(|_idx| [0u8, 0, 0, 0]); // transparent fallback

    // Canvas for compositing frames (handles disposal methods).
    let mut canvas = RgbaImage::from_pixel(width, height, image::Rgba(global_bg.unwrap_or([0, 0, 0, 0])));
    let mut frames: Vec<DecodedFrame> = Vec::new();

    // For RestoreToPrevious disposal
    let mut previous_canvas: Option<RgbaImage> = None;

    while let Some(frame) = decoder.read_next_frame().map_err(|e| io::Error::other(e.to_string()))? {
        let delay_cs = frame.delay; // in centiseconds
        let duration = if delay_cs == 0 {
            Duration::from_millis(100) // Default 10fps for 0-delay frames
        } else {
            Duration::from_millis(delay_cs as u64 * 10)
        };

        let fx = frame.left as u32;
        let fy = frame.top as u32;
        let fw = frame.width as u32;
        let fh = frame.height as u32;
        let disposal = frame.dispose;

        // Save canvas before drawing for RestoreToPrevious
        if disposal == DisposalMethod::Previous {
            previous_canvas = Some(canvas.clone());
        }

        // Composite frame onto canvas
        let frame_buf = &frame.buffer;
        for py in 0..fh {
            for px in 0..fw {
                let cx = fx + px;
                let cy = fy + py;
                if cx >= width || cy >= height {
                    continue;
                }
                let idx = ((py * fw + px) * 4) as usize;
                if idx + 3 >= frame_buf.len() {
                    continue;
                }
                let a = frame_buf[idx + 3];
                if frame.transparent == Some(frame_buf[idx]) && a == 0 {
                    continue;
                }
                if a > 0 {
                    let pixel = image::Rgba([
                        frame_buf[idx],
                        frame_buf[idx + 1],
                        frame_buf[idx + 2],
                        a,
                    ]);
                    canvas.put_pixel(cx, cy, pixel);
                }
            }
        }

        frames.push(DecodedFrame {
            image: canvas.clone(),
            duration,
        });

        // Apply disposal method
        match disposal {
            DisposalMethod::Background => {
                // Clear frame area to background
                for py in fy..(fy + fh).min(height) {
                    for px in fx..(fx + fw).min(width) {
                        canvas.put_pixel(px, py, image::Rgba([0, 0, 0, 0]));
                    }
                }
            }
            DisposalMethod::Previous => {
                if let Some(prev) = previous_canvas.take() {
                    canvas = prev;
                }
            }
            _ => {
                // Keep / Any — do nothing, frame persists
            }
        }
    }

    if frames.len() <= 1 {
        // Single-frame GIF — treat as static.
        let img = frames.into_iter().next()
            .map(|f| f.image)
            .unwrap_or_else(|| RgbaImage::new(1, 1));
        Ok(DecodedMedia::StaticImage(img))
    } else {
        Ok(DecodedMedia::AnimatedImage {
            frames,
            loop_count: 0, // infinite
        })
    }
}
