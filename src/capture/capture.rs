
use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;

use crate::drawing::annotation::{AnnotationCanvas, AnnotationTool};
use crate::config::CaptureConfig;
use crate::capture::window_detect::WindowDetector;

// ─── Public types ────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum CaptureRequest {
    FreeRect,
    ActiveWindow,
    FullScreen,
    RepeatLast,
    Delayed(u32),
    CustomSize(i32, i32),
    WhiteboardMode,
    TransparentWhiteboard,
    ElementDetect,
    RoundRect(u32),
}

#[derive(Debug)]
pub enum CaptureResult {
    Captured(Vec<u8>),
    Cancelled,
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturePhase {
    Idle,
    Selecting,
    Annotating,
    Delayed(u32),
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

// ─── Engine ──────────────────────────────────────────────────────────

pub struct CaptureEngine {
    config: CaptureConfig,
    phase: CapturePhase,
    result_rx: Option<mpsc::Receiver<CaptureResult>>,
    last_rect: Option<CaptureRect>,
    window_detector: WindowDetector,
    annotation: Option<AnnotationCanvas>,
    cursor_position: Option<(i32, i32)>,
    selection_rect: Option<CaptureRect>,
    parent_child_mode: ParentChildMode,
    aspect_ratio_lock: Option<f64>,
    screenshot_buffer: Option<Vec<u8>>,
    screenshot_width: i32,
    screenshot_height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParentChildMode {
    Normal,
    Parent,
    Child,
}

impl CaptureEngine {
    pub fn new(config: CaptureConfig) -> Self {
        Self {
            config,
            phase: CapturePhase::Idle,
            result_rx: None,
            last_rect: None,
            window_detector: WindowDetector::new(),
            annotation: None,
            cursor_position: None,
            selection_rect: None,
            parent_child_mode: ParentChildMode::Normal,
            aspect_ratio_lock: None,
            screenshot_buffer: None,
            screenshot_width: 0,
            screenshot_height: 0,
        }
    }

    pub fn start(&mut self, request: CaptureRequest) {
        match request {
            CaptureRequest::Delayed(ms) => {
                self.phase = CapturePhase::Delayed(ms);
                let (tx, rx) = mpsc::channel();
                self.result_rx = Some(rx);
                let config = self.config.clone();
                thread::spawn(move || {
                    thread::sleep(std::time::Duration::from_millis(ms as u64));
                    let result = capture_full_screen(&config);
                    let _ = tx.send(result);
                });
            }
            CaptureRequest::RepeatLast => {
                if let Some(rect) = self.last_rect {
                    let (tx, rx) = mpsc::channel();
                    self.result_rx = Some(rx);
                    let config = self.config.clone();
                    thread::spawn(move || {
                        let result = capture_region(&config, rect);
                        let _ = tx.send(result);
                    });
                    self.phase = CapturePhase::Idle;
                }
            }
            CaptureRequest::ActiveWindow => {
                let (tx, rx) = mpsc::channel();
                self.result_rx = Some(rx);
                let config = self.config.clone();
                thread::spawn(move || {
                    let result = capture_active_window(&config);
                    let _ = tx.send(result);
                });
            }
            CaptureRequest::FullScreen => {
                let (tx, rx) = mpsc::channel();
                self.result_rx = Some(rx);
                let config = self.config.clone();
                thread::spawn(move || {
                    let result = capture_full_screen(&config);
                    let _ = tx.send(result);
                });
            }
            CaptureRequest::WhiteboardMode | CaptureRequest::TransparentWhiteboard => {
                self.phase = CapturePhase::Annotating;
                let transparent = matches!(request, CaptureRequest::TransparentWhiteboard);
                self.annotation = Some(AnnotationCanvas::new_whiteboard(
                    self.screenshot_width.max(1920),
                    self.screenshot_height.max(1080),
                    transparent,
                ));
            }
            CaptureRequest::FreeRect
            | CaptureRequest::CustomSize(_, _)
            | CaptureRequest::ElementDetect
            | CaptureRequest::RoundRect(_) => {
                self.phase = CapturePhase::Selecting;
                // Take a full-screen screenshot first for overlay
                if let CaptureResult::Captured(buf) = take_screenshot_raw() {
                    self.screenshot_buffer = Some(buf);
                }
                // Initialize selection UI
                self.selection_rect = None;

                if matches!(request, CaptureRequest::ElementDetect) {
                    self.parent_child_mode = ParentChildMode::Normal;
                }
            }
        }
    }

    pub fn poll_result(&mut self) -> Option<CaptureResult> {
        let rx = self.result_rx.as_ref()?;
        match rx.try_recv() {
            Ok(result) => {
                self.result_rx = None;
                if let CaptureResult::Captured(ref data) = result {
                    // Auto-save if configured
                    if self.config.auto_save {
                        let _ = auto_save_capture(data, &self.config);
                    }
                }
                self.phase = CapturePhase::Idle;
                Some(result)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.result_rx = None;
                self.phase = CapturePhase::Idle;
                Some(CaptureResult::Error("capture thread disconnected".into()))
            }
        }
    }

    pub fn handle_scroll(&mut self, delta: i32) {
        if self.phase == CapturePhase::Selecting {
            // Scroll to select parent/child UI elements
            match delta.signum() {
                1 => self.parent_child_mode = ParentChildMode::Parent,
                -1 => self.parent_child_mode = ParentChildMode::Child,
                _ => {}
            }
        }
    }

    pub fn handle_mouse_move(&mut self, x: i32, y: i32) {
        self.cursor_position = Some((x, y));

        if self.phase == CapturePhase::Selecting {
            // Auto-detect window under cursor
            if self.selection_rect.is_none() {
                if let Some(rect) = self.window_detector.detect_at(x, y) {
                    self.selection_rect = Some(CaptureRect {
                        x: rect.0,
                        y: rect.1,
                        w: rect.2,
                        h: rect.3,
                    });
                }
            }
        }
    }

    pub fn confirm_selection(&mut self) {
        if self.phase != CapturePhase::Selecting {
            return;
        }

        if let Some(rect) = self.selection_rect {
            self.last_rect = Some(rect);
            self.phase = CapturePhase::Annotating;

            // Create annotation canvas with the captured region
            self.annotation = Some(AnnotationCanvas::new(rect.w, rect.h));
        }
    }

    pub fn confirm_annotation(&mut self) {
        if self.phase != CapturePhase::Annotating {
            return;
        }

        let (tx, rx) = mpsc::channel();
        self.result_rx = Some(rx);

        if let Some(rect) = self.last_rect {
            let config = self.config.clone();
            let annotation = self.annotation.take();
            thread::spawn(move || {
                let mut result = capture_region(&config, rect);
                if let CaptureResult::Captured(ref mut data) = result {
                    if let Some(canvas) = annotation {
                        *data = canvas.composite_onto(data, rect.w, rect.h);
                    }
                }
                let _ = tx.send(result);
            });
        }

        self.phase = CapturePhase::Idle;
    }

    pub fn cancel(&mut self) {
        self.phase = CapturePhase::Idle;
        self.annotation = None;
        self.selection_rect = None;
        if let Some(rx) = self.result_rx.take() {
            // Drain
            let _ = rx.try_recv();
        }
    }

    pub fn set_aspect_ratio_lock(&mut self, ratio: Option<f64>) {
        self.aspect_ratio_lock = ratio;
    }

    pub fn get_annotation_canvas(&mut self) -> Option<&mut AnnotationCanvas> {
        self.annotation.as_mut()
    }

    pub fn phase(&self) -> CapturePhase {
        self.phase
    }

    pub fn refresh_screenshot(&mut self) {
        if let CaptureResult::Captured(buf) = take_screenshot_raw() {
            self.screenshot_buffer = Some(buf);
        }
    }
}

// ─── Platform capture functions ──────────────────────────────────────

fn take_screenshot_raw() -> CaptureResult {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::{
            BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
            GetDC, GetDeviceCaps, HORZRES, ReleaseDC, SelectObject, SRCCOPY, VERTRES,
        };

        unsafe {
            let screen_dc = GetDC(None);
            let w = GetDeviceCaps(Some(screen_dc), HORZRES);
            let h = GetDeviceCaps(Some(screen_dc), VERTRES);

            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, bmp.into());

            let _ = BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), 0, 0, SRCCOPY);

            // Read pixels
            let mut bmi = windows::Win32::Graphics::Gdi::BITMAPINFO::default();
            bmi.bmiHeader.biSize =
                std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression =
                windows::Win32::Graphics::Gdi::BI_RGB.0;

            let mut buf = vec![0u8; (w * h * 4) as usize];
            let _ = windows::Win32::Graphics::Gdi::GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                Some(buf.as_mut_ptr() as *mut _),
                &mut bmi,
                windows::Win32::Graphics::Gdi::DIB_RGB_COLORS,
            );

            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            // Encode as PNG
            match encode_bgra_to_png(&buf, w as u32, h as u32) {
                Ok(png_data) => CaptureResult::Captured(png_data),
                Err(e) => CaptureResult::Error(format!("PNG encode failed: {e}")),
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    CaptureResult::Error("capture not implemented on this platform".into())
}

fn capture_full_screen(config: &CaptureConfig) -> CaptureResult {
    let mut result = take_screenshot_raw();

    if config.capture_cursor {
        if let CaptureResult::Captured(ref mut data) = result {
            // Overlay cursor would be done here
        }
    }

    result
}

fn capture_region(config: &CaptureConfig, rect: CaptureRect) -> CaptureResult {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Graphics::Gdi::{
            BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
            GetDC, ReleaseDC, SelectObject, SRCCOPY,
        };

        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmp = CreateCompatibleBitmap(screen_dc, rect.w, rect.h);
            let old = SelectObject(mem_dc, bmp.into());

            let _ = BitBlt(mem_dc, 0, 0, rect.w, rect.h, Some(screen_dc), rect.x, rect.y, SRCCOPY);

            let mut bmi = windows::Win32::Graphics::Gdi::BITMAPINFO::default();
            bmi.bmiHeader.biSize =
                std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = rect.w;
            bmi.bmiHeader.biHeight = -rect.h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression =
                windows::Win32::Graphics::Gdi::BI_RGB.0;

            let mut buf = vec![0u8; (rect.w * rect.h * 4) as usize];
            let _ = windows::Win32::Graphics::Gdi::GetDIBits(
                mem_dc,
                bmp,
                0,
                rect.h as u32,
                Some(buf.as_mut_ptr() as *mut _),
                &mut bmi,
                windows::Win32::Graphics::Gdi::DIB_RGB_COLORS,
            );

            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            // Apply round corners if configured
            if config.round_corner_radius > 0 {
                apply_round_corners(&mut buf, rect.w as u32, rect.h as u32, config.round_corner_radius);
            }

            // Apply shadow if configured
            if config.shadow_enabled {
                let shadowed = apply_shadow(&buf, rect.w as u32, rect.h as u32, config.shadow_blur);
                match encode_bgra_to_png(&shadowed.0, shadowed.1, shadowed.2) {
                    Ok(png_data) => return CaptureResult::Captured(png_data),
                    Err(e) => return CaptureResult::Error(format!("PNG encode failed: {e}")),
                }
            }

            match encode_bgra_to_png(&buf, rect.w as u32, rect.h as u32) {
                Ok(png_data) => CaptureResult::Captured(png_data),
                Err(e) => CaptureResult::Error(format!("PNG encode failed: {e}")),
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    CaptureResult::Error("capture not implemented on this platform".into())
}

fn capture_active_window(config: &CaptureConfig) -> CaptureResult {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

        unsafe {
            let hwnd = GetForegroundWindow();
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return CaptureResult::Error("GetWindowRect failed".into());
            }

            let cap_rect = CaptureRect {
                x: rect.left,
                y: rect.top,
                w: rect.right - rect.left,
                h: rect.bottom - rect.top,
            };
            capture_region(config, cap_rect)
        }
    }

    #[cfg(not(target_os = "windows"))]
    CaptureResult::Error("capture not implemented on this platform".into())
}

fn apply_round_corners(buf: &mut [u8], w: u32, h: u32, radius: u32) {
    let r = radius.min(w / 2).min(h / 2) as f32;

    for y in 0..h {
        for x in 0..w {
            let in_corner = |cx: f32, cy: f32| -> bool {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                dx * dx + dy * dy > r * r
            };

            let transparent = (x < radius as u32 && y < radius as u32 && in_corner(r, r))
                || (x >= w - radius as u32 && y < radius as u32 && in_corner(w as f32 - r, r))
                || (x < radius as u32
                && y >= h - radius as u32
                && in_corner(r, h as f32 - r))
                || (x >= w - radius as u32
                && y >= h - radius as u32
                && in_corner(w as f32 - r, h as f32 - r));

            if transparent {
                let idx = ((y * w + x) * 4) as usize;
                buf[idx] = 0;
                buf[idx + 1] = 0;
                buf[idx + 2] = 0;
                buf[idx + 3] = 0;
            }
        }
    }
}

fn apply_shadow(buf: &[u8], w: u32, h: u32, blur: f32) -> (Vec<u8>, u32, u32) {
    let pad = (blur * 2.0).ceil() as u32;
    let nw = w + pad * 2;
    let nh = h + pad * 2;
    let mut out = vec![0u8; (nw * nh * 4) as usize];

    // Simple box shadow
    let shadow_alpha = 80u8;
    let shadow_offset = 2i32;

    // Draw shadow
    for y in 0..h {
        for x in 0..w {
            let src_idx = ((y * w + x) * 4) as usize;
            let a = buf[src_idx + 3];
            if a > 10 {
                let sx = (x as i32 + pad as i32 + shadow_offset) as u32;
                let sy = (y as i32 + pad as i32 + shadow_offset) as u32;
                if sx < nw && sy < nh {
                    let di = ((sy * nw + sx) * 4) as usize;
                    out[di + 3] = shadow_alpha;
                }
            }
        }
    }

    // Copy original on top
    for y in 0..h {
        for x in 0..w {
            let src_idx = ((y * w + x) * 4) as usize;
            let dx = x + pad;
            let dy = y + pad;
            let di = ((dy * nw + dx) * 4) as usize;
            out[di] = buf[src_idx];
            out[di + 1] = buf[src_idx + 1];
            out[di + 2] = buf[src_idx + 2];
            out[di + 3] = buf[src_idx + 3];
        }
    }

    (out, nw, nh)
}

fn encode_bgra_to_png(bgra: &[u8], w: u32, h: u32) -> io::Result<Vec<u8>> {
    // Convert BGRA to RGBA
    let mut rgba = vec![0u8; bgra.len()];
    for i in (0..bgra.len()).step_by(4) {
        rgba[i] = bgra[i + 2];     // R
        rgba[i + 1] = bgra[i + 1]; // G
        rgba[i + 2] = bgra[i];     // B
        rgba[i + 3] = bgra[i + 3]; // A
    }

    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(std::io::Cursor::new(&mut output), w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| io::Error::other(e.to_string()))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| io::Error::other(e.to_string()))?;
    }
    Ok(output)
}

fn auto_save_capture(data: &[u8], config: &CaptureConfig) -> io::Result<()> {
    std::fs::create_dir_all(&config.auto_save_dir)?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let filename = format!("capture_{}.{}", timestamp, config.save_format);
    let path = config.auto_save_dir.join(filename);
    std::fs::write(path, data)
}