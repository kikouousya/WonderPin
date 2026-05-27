// File: src/capture/recognition.rs
//! OCR (text recognition) and QR / barcode decoding for capture regions.

use super::capture_types::ScreenRect;
use super::capture_session::ScreenCapture;
use super::ocr_engine::active_engine;
use super::ocr_windows::WindowsOcrEngine;
use crate::capture::ocr_engine::OcrEngine;

// ─── OCR ─────────────────────────────────────────────────────────────

/// Recognize text within a cropped region of the screen capture using
/// the Windows 10+ built-in OCR engine.
///
/// Returns the recognised text (may be empty if nothing is found).
pub fn recognize_text(capture: &ScreenCapture, rect: ScreenRect) -> Result<String, String> {
    let rect = rect.normalized();
    if rect.w <= 0 || rect.h <= 0 {
        return Err("empty selection".into());
    }

    let bgra = crop_bgra(capture, rect);
    let engine = active_engine();
    match engine.recognize_bgra(&bgra, rect.w, rect.h) {
        Ok(result) => Ok(result.full_text()),
        Err(primary_err) => {
            // Graceful fallback so OCR still works if optional engines fail.
            let fallback = WindowsOcrEngine;
            fallback
                .recognize_bgra(&bgra, rect.w, rect.h)
                .map(|r| r.full_text())
                .map_err(|fallback_err| {
                    format!(
                        "OCR failed (primary: {}; fallback: {})",
                        primary_err, fallback_err
                    )
                })
        }
    }
}

// ─── QR / Barcode via rxing ─────────────────────────────────────────

/// Decode all barcodes / QR codes found in the cropped capture region.
///
/// Returns a list of decoded text strings (one per barcode found).
pub fn decode_barcodes(capture: &ScreenCapture, rect: ScreenRect) -> Result<Vec<String>, String> {
    let rect = rect.normalized();
    if rect.w <= 0 || rect.h <= 0 {
        return Err("empty selection".into());
    }
    let bgra = crop_bgra(capture, rect);
    let luma = bgra_to_luma(&bgra, rect.w, rect.h);

    let results =
        rxing::helpers::detect_multiple_in_luma(luma, rect.w as u32, rect.h as u32)
            .map_err(|e| format!("rxing: {e}"))?;

    Ok(results.iter().map(|r| r.getText().to_string()).collect())
}

// ─── Helpers ────────────────────────────────────────────────────────

/// Crop a rectangle from the screen capture, returning raw BGRA bytes.
fn crop_bgra(capture: &ScreenCapture, rect: ScreenRect) -> Vec<u8> {
    let mut buf = vec![0u8; (rect.w as usize) * (rect.h as usize) * 4];
    for dy in 0..rect.h {
        for dx in 0..rect.w {
            let sx = rect.x - capture.virtual_x + dx;
            let sy = rect.y - capture.virtual_y + dy;
            let dst = ((dy as usize) * (rect.w as usize) + (dx as usize)) * 4;
            if sx >= 0 && sx < capture.width && sy >= 0 && sy < capture.height {
                let src = ((sy as usize) * (capture.width as usize) + (sx as usize)) * 4;
                buf[dst] = capture.bgra_data[src];
                buf[dst + 1] = capture.bgra_data[src + 1];
                buf[dst + 2] = capture.bgra_data[src + 2];
                buf[dst + 3] = 255;
            }
        }
    }
    buf
}

/// Convert BGRA pixel buffer to single-channel luminance (grayscale).
fn bgra_to_luma(bgra: &[u8], w: i32, h: i32) -> Vec<u8> {
    let mut luma = Vec::with_capacity((w as usize) * (h as usize));
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) as usize) * 4;
            let b = bgra[i] as f32;
            let g = bgra[i + 1] as f32;
            let r = bgra[i + 2] as f32;
            luma.push((0.299 * r + 0.587 * g + 0.114 * b) as u8);
        }
    }
    luma
}
