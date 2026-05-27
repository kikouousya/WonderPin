// File: src/sticker/media/mod.rs
//
// Unified multimedia decoder module.
// Supports: animated GIF, PSD, CLIP (Clip Studio Paint), video (MP4/WebM/MKV).

pub mod animated_image;
pub mod clip_decoder;
pub mod psd_decoder;
pub mod video_player;

use std::io;
use std::path::Path;
use std::time::Duration;

use image::RgbaImage;

// ─── Decoded media types ─────────────────────────────────────────────

/// A single decoded frame with its display duration.
#[derive(Clone, Debug)]
pub struct DecodedFrame {
    pub image: RgbaImage,
    pub duration: Duration,
}

/// Result of decoding a multimedia file.
pub enum DecodedMedia {
    /// A single static image (fallback for single-frame GIF, PSD, CLIP).
    StaticImage(RgbaImage),
    /// An animated image with multiple frames and per-frame durations.
    AnimatedImage {
        frames: Vec<DecodedFrame>,
        /// Total loop count: 0 = infinite.
        loop_count: u32,
    },
    /// A video stream: frames are pulled on demand via `VideoPlayer`.
    Video(video_player::VideoPlayer),
}

// ─── Entry point ─────────────────────────────────────────────────────

/// Attempt to decode a file by its extension using the appropriate specialized decoder.
/// Returns `None` if the extension is not a multimedia type handled by this module.
/// Falls through to the standard `image` crate for normal image formats.
pub fn try_decode_media(path: &Path) -> Option<io::Result<DecodedMedia>> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "gif" => Some(animated_image::decode_gif(path)),
        "psd" => Some(psd_decoder::decode_psd(path)),
        "clip" => Some(clip_decoder::decode_clip(path)),
        "mp4" | "webm" | "mkv" | "mov" => Some(video_player::open_video(path)),
        _ => None,
    }
}

/// Attempt to decode multimedia content from an in-memory buffer.
/// `hint_ext` is an optional extension hint (e.g. "gif") for format detection.
pub fn try_decode_media_from_memory(buf: &[u8], hint_ext: Option<&str>) -> Option<io::Result<DecodedMedia>> {
    let ext = hint_ext.unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "gif" => Some(animated_image::decode_gif_from_memory(buf)),
        "psd" => Some(psd_decoder::decode_psd_from_memory(buf)),
        "clip" => Some(clip_decoder::decode_clip_from_memory(buf)),
        _ => None,
    }
}
