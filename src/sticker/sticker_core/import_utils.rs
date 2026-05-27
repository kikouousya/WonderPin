use super::*;

pub(super) fn collect_folder_files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if folder.is_dir() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() && is_supported_file(&path) {
                out.push(path);
            }
        }
    }
    Ok(out)
}

pub(super) fn infer_sticker_geometry_and_kind(
    source: &StickerSource,
    current_kind: StickerKind,
    fallback_w: f32,
    fallback_h: f32,
) -> (f32, f32, StickerKind) {
    let inferred = match source {
        StickerSource::File(path) => infer_image_dimensions_from_file(path),
        StickerSource::Buffer(buf) => infer_image_dimensions_from_memory(buf),
        _ => None,
    };

    if let Some((w, h)) = inferred {
        let inferred_kind = match current_kind {
            StickerKind::Unknown | StickerKind::Buffer => StickerKind::Image,
            other => other,
        };
        return (w, h, inferred_kind);
    }

    (fallback_w, fallback_h, current_kind)
}

fn infer_image_dimensions_from_file(path: &Path) -> Option<(f32, f32)> {
    if let Some(result) = crate::sticker::media::try_decode_media(path) {
        match result {
            Ok(crate::sticker::media::DecodedMedia::StaticImage(img)) => {
                return Some((img.width() as f32, img.height() as f32));
            }
            Ok(crate::sticker::media::DecodedMedia::AnimatedImage { frames, .. }) => {
                if let Some(f) = frames.first() {
                    return Some((f.image.width() as f32, f.image.height() as f32));
                }
            }
            Ok(crate::sticker::media::DecodedMedia::Video(player)) => {
                return Some((player.width() as f32, player.height() as f32));
            }
            Err(_) => {}
        }
    }
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let img = reader.decode().ok()?;
    let (w, h) = img.dimensions();
    Some((w as f32, h as f32))
}

fn infer_image_dimensions_from_memory(buf: &[u8]) -> Option<(f32, f32)> {
    let img = image::load_from_memory(buf).ok()?;
    let (w, h) = img.dimensions();
    Some((w as f32, h as f32))
}

pub(super) fn is_supported_file(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "bmp"
            | "webp"
            | "gif"
            | "psd"
            | "clip"
            | "webm"
            | "mp4"
            | "mov"
            | "mkv"
            | "txt"
            | "md"
            | "html"
            | "htm"
            | "svg"
            | "ico"
            | "tiff"
            | "tif"
    )
}

pub fn guess_kind_from_path(path: &Path) -> StickerKind {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "bmp" | "webp" | "svg" | "ico" | "tiff" | "tif" | "psd" | "clip" => {
            StickerKind::Image
        }
        "gif" => StickerKind::AnimatedImage,
        "webm" | "mp4" | "mov" | "mkv" => StickerKind::Video,
        "txt" | "md" => StickerKind::Text,
        "html" | "htm" => StickerKind::Html,
        _ => StickerKind::Unknown,
    }
}

pub(crate) enum HtmlParseResult {
    ImageBuffers(Vec<Vec<u8>>),
    ImageUrls(Vec<String>),
    TextOnly(String),
}

pub(crate) fn parse_html_content(html: &str) -> HtmlParseResult {
    let mut base64_buffers = Vec::new();
    let mut urls = Vec::new();

    let lower = html.to_ascii_lowercase();
    if !lower.contains("<img") {
        return HtmlParseResult::TextOnly(strip_html_tags(html));
    }

    let mut search_from = 0;
    while let Some(img_pos) = lower[search_from..].find("<img") {
        let abs_pos = search_from + img_pos;
        let tag_end = lower[abs_pos..].find('>').map(|p| abs_pos + p);
        let tag_content = if let Some(end) = tag_end {
            &html[abs_pos..=end]
        } else {
            &html[abs_pos..]
        };

        if let Some(src) = extract_attr_value(tag_content, "src") {
            if src.starts_with("data:image/") {
                if let Some(comma) = src.find(',') {
                    if let Ok(decoded) = base64_decode(&src[comma + 1..]) {
                        base64_buffers.push(decoded);
                    }
                }
            } else if src.starts_with("http://") || src.starts_with("https://") {
                urls.push(src.to_string());
            }
        }

        search_from = tag_end.map(|e| e + 1).unwrap_or(abs_pos + 4);
    }

    if !base64_buffers.is_empty() {
        return HtmlParseResult::ImageBuffers(base64_buffers);
    }
    if !urls.is_empty() {
        return HtmlParseResult::ImageUrls(urls);
    }

    HtmlParseResult::TextOnly(strip_html_tags(html))
}

fn extract_attr_value<'a>(tag: &'a str, attr_name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let pattern = format!("{}=", attr_name);
    let idx = lower.find(&pattern)?;
    let after_eq = idx + pattern.len();
    let rest = &tag[after_eq..];
    let rest = rest.trim_start();

    if rest.starts_with('"') {
        let inner = &rest[1..];
        let end = inner.find('"')?;
        Some(&inner[..end])
    } else if rest.starts_with('\'') {
        let inner = &rest[1..];
        let end = inner.find('\'')?;
        Some(&inner[..end])
    } else {
        let end = rest.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(rest.len());
        Some(&rest[..end])
    }
}

fn base64_decode(input: &str) -> Result<Vec<u8>, ()> {
    const TABLE: [u8; 256] = {
        let mut t = [255u8; 256];
        let mut i = 0u8;
        while i < 26 {
            t[(b'A' + i) as usize] = i;
            t[(b'a' + i) as usize] = i + 26;
            i += 1;
        }
        let mut d = 0u8;
        while d < 10 {
            t[(b'0' + d) as usize] = d + 52;
            d += 1;
        }
        t[b'+' as usize] = 62;
        t[b'/' as usize] = 63;
        t
    };

    let bytes: Vec<u8> = input.bytes().filter(|&b| b != b'\n' && b != b'\r' && b != b' ').collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);

    let mut i = 0;
    while i + 3 < bytes.len() {
        let a = TABLE[bytes[i] as usize];
        let b = TABLE[bytes[i + 1] as usize];
        let c = TABLE[bytes[i + 2] as usize];
        let d_val = TABLE[bytes[i + 3] as usize];
        if a == 255 || b == 255 {
            return Err(());
        }
        out.push((a << 2) | (b >> 4));
        if bytes[i + 2] != b'=' {
            if c == 255 {
                return Err(());
            }
            out.push((b << 4) | (c >> 2));
        }
        if bytes[i + 3] != b'=' {
            if d_val == 255 {
                return Err(());
            }
            out.push((c << 6) | d_val);
        }
        i += 4;
    }

    Ok(out)
}

pub(crate) fn strip_html_tags(html: &str) -> String {
    let content = if let Some(start) = html.find("<!--StartFragment-->") {
        let after = &html[start + "<!--StartFragment-->".len()..];
        if let Some(end) = after.find("<!--EndFragment-->") {
            &after[..end]
        } else {
            after
        }
    } else {
        html
    };

    let mut cleaned = content.to_string();
    for tag in &["style", "script"] {
        loop {
            let open = format!("<{}", tag);
            let close = format!("</{}>", tag);
            let lower = cleaned.to_lowercase();
            if let Some(start) = lower.find(&open) {
                if let Some(end) = lower[start..].find(&close) {
                    cleaned.replace_range(start..start + end + close.len(), "");
                    continue;
                }
            }
            break;
        }
    }

    let cleaned = cleaned
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<BR>", "\n")
        .replace("</p>", "\n")
        .replace("</P>", "\n")
        .replace("</div>", "\n")
        .replace("</DIV>", "\n")
        .replace("</li>", "\n")
        .replace("</LI>", "\n");

    let mut result = String::with_capacity(cleaned.len());
    let mut in_tag = false;
    for ch in cleaned.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => result.push(ch),
            _ => {}
        }
    }

    result = decode_html_entities(&result);

    let trimmed = result.trim_matches(|c: char| c == '\r' || c == '\n');
    trimmed.to_string()
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'&' {
            if let Some(ch) = input[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
            continue;
        }

        let semi = match input[i..].find(';') {
            Some(pos) => i + pos,
            None => {
                out.push('&');
                i += 1;
                continue;
            }
        };

        let entity = &input[i + 1..semi];
        let replaced = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" | "#160" => Some(' '),
            _ => {
                if let Some(dec) = entity.strip_prefix("#") {
                    dec.parse::<u32>().ok().and_then(char::from_u32).map(|c| if c == '\u{00A0}' { ' ' } else { c })
                } else if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32).map(|c| if c == '\u{00A0}' { ' ' } else { c })
                } else {
                    None
                }
            }
        };

        if let Some(ch) = replaced {
            out.push(ch);
            i = semi + 1;
        } else {
            out.push_str(&input[i..=semi]);
            i = semi + 1;
        }
    }

    out
}

pub(crate) fn estimate_text_dimensions(text: &str) -> (f32, f32) {
    let char_w = 8.5_f32;
    let line_h = 22.0_f32;
    let padding = 24.0_f32;

    let lines: Vec<&str> = text.lines().collect();
    let line_count = lines.len().max(1);
    let max_line_len = lines.iter().map(|l| l.chars().count()).max().unwrap_or(10);

    let text_w = (max_line_len as f32 * char_w + padding * 2.0).clamp(120.0, 800.0);
    let text_h = (line_count as f32 * line_h + padding * 2.0).clamp(48.0, 600.0);

    (text_w, text_h)
}
