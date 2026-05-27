// File: src/sticker/media/psd_decoder.rs
//
// PSD (Adobe Photoshop) file decoder using the `psd` crate.
// Extracts the composited (flattened) image as RGBA.

use std::fs;
use std::io;
use std::path::Path;

use image::RgbaImage;
use psd::Psd;

use super::DecodedMedia;

/// Decode a PSD file from disk, returning the flattened composite image.
pub fn decode_psd(path: &Path) -> io::Result<DecodedMedia> {
    let data = fs::read(path)?;
    decode_psd_from_memory(&data)
}

/// Decode a PSD file from an in-memory buffer.
pub fn decode_psd_from_memory(buf: &[u8]) -> io::Result<DecodedMedia> {
    let psd = Psd::from_bytes(buf)
        .map_err(|e| io::Error::other(format!("PSD parse error: {e:?}")))?;

    let width = psd.width();
    let height = psd.height();

    // psd crate returns the final composited RGBA image
    let rgba_data = psd.rgba();

    let img = RgbaImage::from_raw(width, height, rgba_data)
        .ok_or_else(|| io::Error::other("PSD: invalid RGBA buffer size"))?;

    Ok(DecodedMedia::StaticImage(img))
}
