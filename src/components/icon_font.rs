// File: src/components/icon_font.rs
//! Bootstrap Icons font loader.
//! Decodes WOFF → raw SFNT (TTF/OTF) in memory so that
//! `AddFontMemResourceEx` can register it (it does NOT accept WOFF directly).

use std::io::{Read as _, Write as _};
use std::sync::OnceLock;

use flate2::read::ZlibDecoder;
use windows::Win32::Graphics::Gdi::AddFontMemResourceEx;

static FONT_HANDLE: OnceLock<isize> = OnceLock::new();

/// Icon unicode constants from bootstrap-icons.woff
pub mod icons {
    pub const PIN_FILL: &str      = "\u{F4EA}"; // bi-pin-angle-fill  (固定显示)
    pub const PIN_ANGLE: &str     = "\u{F4EB}"; // bi-pin-angle        (跟随显示)
    pub const WINDOW: &str     = "\u{F620}"; // bi-pin-angle        (跟随显示)
    pub const HEADER: &str     = "\u{F488}"; // bi-pin-angle        (跟随显示)
    pub const FULLSCREEN: &str    = "\u{F14F}"; // bi-arrows-fullscreen (自适应模式)
    pub const ASPECT_RATIO: &str  = "\u{F150}"; // bi-aspect-ratio      (固定模式)
    pub const DASH_SQUARE: &str   = "\u{F2EA}"; // bi-dash-square        (最小化)
    pub const PLUS_SQUARE: &str   = "\u{F3DF}"; // bi-plus-square        (还原)
    pub const UNLINK: &str        = "\u{F3F4}"; // bi-diagram-3          (解组)
    pub const X_CIRCLE: &str      = "\u{F659}"; // bi-x-circle           (关闭)
    pub const RESET: &str      = "\u{F116}";
    // 涂鸦用图标
    pub const CURSOR: &str      = "\u{F2E3}"; // bi-cursor (选择工具)
    pub const SQUARE: &str      = "\u{F584}";
    pub const SQUARE_ARROW_DOWN_LEFT: &str      = "\u{F11D}";
    pub const SQUARE_FILL: &str      = "\u{F582}";
    pub const CIRCLE: &str      = "\u{F28A}";
    pub const CIRCLE_FILL: &str      = "\u{F287}";
    pub const STAR: &str      = "\u{F116}";
    pub const ARROW_RIGHT: &str      = "\u{F138}";
    pub const POLYLINE: &str      = "\u{F66B}";
    pub const PENCIL: &str      = "\u{F4CB}";
    pub const BLUR: &str      = "\u{F903}";
    pub const MOSAIC: &str      = "\u{F3FC}";
    pub const TEXT: &str      = "\u{F5F7}";
    pub const ERASER: &str      = "\u{F331}";
    pub const TYPE_BOLD: &str      = "\u{F5F0}";
    pub const TYPE_ITALIC: &str      = "\u{F5F4}";
    pub const TYPE_STRIKETHROUGH: &str      = "\u{F5F5}";
    pub const TYPE_UNDERLINE: &str      = "\u{F5F6}";
    pub const UNDO: &str      = "\u{F117}";
    pub const REDO: &str      = "\u{F116}";
    pub const QR_CODE: &str      = "\u{F6AD}";
    pub const BAR_CODE: &str      = "\u{F601}";
    pub const OCR: &str      = "\u{F581}";
    pub const TRANSLATE: &str      = "\u{F658}";
    pub const CHECK: &str      = "\u{F26B}"; // bi-check-lg (确认)
    // PIN_ANGLE
    pub const COPY: &str      = "\u{F28B}";
    pub const SAVE: &str      = "\u{F7D8}";
    // 通用图标
    pub const HORIZONTAL_DOTS: &str      = "\u{F5D4}";
    pub const VERTICAL_DOTS: &str      = "\u{F5D3}";
    pub const TRASH: &str      = "\u{F5DE}";
    pub const X: &str      = "\u{F659}";
    pub const LOCK: &str      = "\u{F47B}";
    pub const UNLOCK: &str      = "\u{F600}";
    pub const PAINT_BUCKET: &str      = "\u{F4AF}";
    pub const PALETTE: &str      = "\u{F4B1}";
    pub const CARET_RIGHT: &str      = "\u{F231}";
    pub const CARET_DOWN: &str      = "\u{F229}";
    pub const VOLUME_UP: &str      = "\u{F610}";
    pub const VOLUME_DOWN: &str      = "\u{F60A}";
    pub const VOLUME_MUTE: &str      = "\u{F60C}";
    pub const PLUS: &str      = "\u{F4FD}";

    /// Helper: get the first char from an icon constant.
    pub fn ch(s: &str) -> char {
        s.chars().next().unwrap()
    }
}

/// The font family name registered by bootstrap-icons.woff
pub const FONT_FAMILY: &str = "bootstrap-icons";

/// Load the bootstrap-icons.woff font into the GDI font table.
/// Call once at startup. Safe to call multiple times (no-op after first).
pub fn load() {
    FONT_HANDLE.get_or_init(|| {
        let woff_data = include_bytes!("../assets/bootstrap-icons.woff");
        let ttf_data = match woff_to_sfnt(woff_data) {
            Ok(d) => d,
            Err(e) => {
                log::warn!("WOFF decode failed: {e}");
                return 0;
            }
        };

        unsafe {
            let mut num_fonts: u32 = 0;
            let handle = AddFontMemResourceEx(
                ttf_data.as_ptr() as *const _,
                ttf_data.len() as u32,
                None,
                &mut num_fonts,
            );
            if handle.0 as isize == 0 {
                log::warn!("AddFontMemResourceEx failed for bootstrap-icons");
                0
            } else {
                handle.0 as isize
            }
        }
    });
}

// ─── WOFF → SFNT (TTF/OTF) decoder ──────────────────────────────────

fn read_u16(d: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([d[off], d[off + 1]])
}
fn read_u32(d: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([d[off], d[off + 1], d[off + 2], d[off + 3]])
}

/// Decode a WOFF (version 1) blob into a raw SFNT (TrueType/OpenType) blob.
pub fn woff_to_sfnt(woff: &[u8]) -> Result<Vec<u8>, String> {
    if woff.len() < 44 {
        return Err("WOFF too short".into());
    }
    let sig = read_u32(woff, 0);
    if sig != 0x774F4646 {
        return Err(format!("Not a WOFF file (sig={sig:#010x})"));
    }

    let flavor     = read_u32(woff, 4);
    let num_tables = read_u16(woff, 12) as usize;
    let total_sfnt = read_u32(woff, 16) as usize;

    // Parse WOFF table directory (starts at offset 44, each entry 20 bytes).
    struct WoffEntry {
        tag:          [u8; 4],
        offset:       usize,
        comp_length:  usize,
        orig_length:  usize,
        orig_checksum: u32,
    }
    let mut entries = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let base = 44 + i * 20;
        if base + 20 > woff.len() {
            return Err("WOFF truncated in table directory".into());
        }
        let tag = [woff[base], woff[base + 1], woff[base + 2], woff[base + 3]];
        entries.push(WoffEntry {
            tag,
            offset:       read_u32(woff, base + 4) as usize,
            comp_length:  read_u32(woff, base + 8) as usize,
            orig_length:  read_u32(woff, base + 12) as usize,
            orig_checksum: read_u32(woff, base + 16),
        });
    }

    // Build the SFNT output.
    // SFNT header = 12 bytes + 16 bytes per table record.
    let header_size = 12 + 16 * num_tables;
    let mut sfnt = Vec::with_capacity(total_sfnt.max(header_size));

    // ── SFNT offset table (12 bytes) ──
    sfnt.write_all(&flavor.to_be_bytes()).unwrap();
    sfnt.write_all(&(num_tables as u16).to_be_bytes()).unwrap();
    // searchRange, entrySelector, rangeShift
    let mut sr = 1u16;
    let mut es = 0u16;
    while sr * 2 <= num_tables as u16 {
        sr *= 2;
        es += 1;
    }
    sr *= 16;
    let rs = (num_tables as u16) * 16 - sr;
    sfnt.write_all(&sr.to_be_bytes()).unwrap();
    sfnt.write_all(&es.to_be_bytes()).unwrap();
    sfnt.write_all(&rs.to_be_bytes()).unwrap();

    // ── Placeholder table records (filled in after decompressing) ──
    let records_start = sfnt.len();
    sfnt.resize(header_size, 0);

    // ── Decompress / copy tables, 4-byte-aligned ──
    let mut decompressed: Vec<(usize, Vec<u8>)> = Vec::with_capacity(num_tables);
    for (i, e) in entries.iter().enumerate() {
        if e.offset + e.comp_length > woff.len() {
            return Err(format!("WOFF table {} out of bounds", i));
        }
        let raw = &woff[e.offset..e.offset + e.comp_length];
        let table_data = if e.comp_length == e.orig_length {
            raw.to_vec()
        } else {
            let mut dec = ZlibDecoder::new(raw);
            let mut buf = Vec::with_capacity(e.orig_length);
            dec.read_to_end(&mut buf)
                .map_err(|err| format!("zlib decompress failed for table {i}: {err}"))?;
            buf
        };
        decompressed.push((i, table_data));
    }

    for (i, table_data) in &decompressed {
        let offset = sfnt.len() as u32;
        sfnt.extend_from_slice(table_data);
        // Pad to 4-byte boundary
        while sfnt.len() % 4 != 0 {
            sfnt.push(0);
        }

        let e = &entries[*i];
        let rec_off = records_start + *i * 16;
        sfnt[rec_off..rec_off + 4].copy_from_slice(&e.tag);
        sfnt[rec_off + 4..rec_off + 8].copy_from_slice(&e.orig_checksum.to_be_bytes());
        sfnt[rec_off + 8..rec_off + 12].copy_from_slice(&offset.to_be_bytes());
        sfnt[rec_off + 12..rec_off + 16]
            .copy_from_slice(&(table_data.len() as u32).to_be_bytes());
    }

    Ok(sfnt)
}

/// Check if the font is loaded.
pub fn is_loaded() -> bool {
    FONT_HANDLE.get().copied().unwrap_or(0) != 0
}
