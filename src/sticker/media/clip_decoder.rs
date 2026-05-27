// File: src/sticker/media/clip_decoder.rs
//
// CLIP Studio Paint (.clip) file decoder.
//
// .clip files are prefixed with proprietary headers, followed by an embedded
// SQLite database. The database contains a `CanvasPreview` table with an
// `ImageData` column storing a PNG preview of the canvas.
//
// Reference: external_ref/ReadClipAsImage.tsx

use std::fs;
use std::io;
use std::path::Path;

use image::RgbaImage;

use super::DecodedMedia;

/// Magic bytes identifying a SQLite database header.
const SQLITE_MAGIC: &[u8] = b"SQLite format 3";

/// Decode a .clip file from disk.
pub fn decode_clip(path: &Path) -> io::Result<DecodedMedia> {
    let data = fs::read(path)?;
    decode_clip_from_memory(&data)
}

/// Decode a .clip file from an in-memory buffer.
pub fn decode_clip_from_memory(buf: &[u8]) -> io::Result<DecodedMedia> {
    // 1. Locate the embedded SQLite database within the .clip file.
    let sqlite_offset = find_subsequence(buf, SQLITE_MAGIC)
        .ok_or_else(|| io::Error::other("CLIP: no embedded SQLite database found"))?;

    let db_bytes = &buf[sqlite_offset..];

    // 2. Write the SQLite portion to a temp file (rusqlite needs a file path).
    let tmp_dir = std::env::temp_dir().join("wonderpin_clip");
    fs::create_dir_all(&tmp_dir)?;

    // Use a hash of the buffer length + first 64 bytes to avoid collisions
    let hash = simple_hash(&buf[..buf.len().min(256)]);
    let tmp_path = tmp_dir.join(format!("clip_{hash:016x}.sqlite"));
    fs::write(&tmp_path, db_bytes)?;

    // 3. Open SQLite and extract the preview image.
    let result = extract_preview_from_db(&tmp_path);

    // Clean up temp file (best-effort).
    let _ = fs::remove_file(&tmp_path);

    result
}

fn extract_preview_from_db(db_path: &Path) -> io::Result<DecodedMedia> {
    let conn = rusqlite::Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| io::Error::other(format!("CLIP SQLite open error: {e}")))?;

    let mut stmt = conn
        .prepare("SELECT ImageData FROM CanvasPreview LIMIT 1")
        .map_err(|e| io::Error::other(format!("CLIP SQLite query error: {e}")))?;

    let png_data: Vec<u8> = stmt
        .query_row([], |row| row.get(0))
        .map_err(|e| io::Error::other(format!("CLIP: no preview image found: {e}")))?;

    // 4. Decode the PNG image data into RGBA.
    let img = image::load_from_memory(&png_data)
        .map_err(|e| io::Error::other(format!("CLIP: preview image decode error: {e}")))?
        .to_rgba8();

    // 5. Auto-trim transparent/white borders.
    let trimmed = auto_trim_rgba(&img);

    Ok(DecodedMedia::StaticImage(trimmed))
}

/// Find the first occurrence of `needle` in `haystack`.
fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Simple non-cryptographic hash for temp file naming.
fn simple_hash(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Auto-trim an RGBA image by removing rows/columns that are fully transparent
/// or fully white (with alpha > 0). Keeps at least a 1×1 image.
fn auto_trim_rgba(img: &RgbaImage) -> RgbaImage {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return img.clone();
    }

    let is_trimmable = |px: &image::Rgba<u8>| -> bool {
        px[3] == 0 || (px[0] >= 254 && px[1] >= 254 && px[2] >= 254)
    };

    // Find top
    let mut top = 0u32;
    'outer_top: for y in 0..h {
        for x in 0..w {
            if !is_trimmable(img.get_pixel(x, y)) {
                top = y;
                break 'outer_top;
            }
        }
        top = y + 1;
    }

    // Find bottom
    let mut bottom = h;
    'outer_bot: for y in (top..h).rev() {
        for x in 0..w {
            if !is_trimmable(img.get_pixel(x, y)) {
                bottom = y + 1;
                break 'outer_bot;
            }
        }
    }

    // Find left
    let mut left = 0u32;
    'outer_left: for x in 0..w {
        for y in top..bottom {
            if !is_trimmable(img.get_pixel(x, y)) {
                left = x;
                break 'outer_left;
            }
        }
        left = x + 1;
    }

    // Find right
    let mut right = w;
    'outer_right: for x in (left..w).rev() {
        for y in top..bottom {
            if !is_trimmable(img.get_pixel(x, y)) {
                right = x + 1;
                break 'outer_right;
            }
        }
    }

    if left >= right || top >= bottom {
        return img.clone();
    }

    image::imageops::crop_imm(img, left, top, right - left, bottom - top).to_image()
}
