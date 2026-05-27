// File: src/capture/ocr_engine.rs
//! Pluggable OCR engine abstraction.
//!
//! Implementations:
//! - `WindowsOcrEngine` — built-in Windows.Media.Ocr (always available)
//! - `PaddleOcrEngine`  — PP-OCRv4 via ONNX Runtime (requires model files)

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

// ─── Public types ────────────────────────────────────────────────────

/// A single line of recognised text with optional position and confidence.
#[derive(Debug, Clone)]
pub struct OcrLine {
    pub text: String,
    pub confidence: f32,
    /// Bounding box in image coordinates: (x, y, w, h).
    pub bbox: Option<(f32, f32, f32, f32)>,
}

/// Result of an OCR recognition pass.
#[derive(Debug, Clone)]
pub struct OcrResult {
    pub lines: Vec<OcrLine>,
}

impl OcrResult {
    /// Concatenate all recognised lines into a single string.
    pub fn full_text(&self) -> String {
        self.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }
}

// ─── Engine trait ────────────────────────────────────────────────────

/// Trait that every OCR engine must implement.
pub trait OcrEngine: Send + Sync {
    /// Human-readable engine name (for UI display).
    fn name(&self) -> &str;

    /// Whether this engine is ready to use (e.g. model files exist).
    fn is_available(&self) -> bool;

    /// Recognise text in a BGRA image buffer.
    fn recognize_bgra(&self, bgra: &[u8], w: i32, h: i32) -> Result<OcrResult, String>;
}

// ─── Engine registry (global singleton) ──────────────────────────────

struct EngineRegistry {
    engines: Vec<Arc<dyn OcrEngine>>,
    active_index: usize,
}

static REGISTRY: OnceLock<Mutex<EngineRegistry>> = OnceLock::new();

fn registry() -> &'static Mutex<EngineRegistry> {
    REGISTRY.get_or_init(|| {
        Mutex::new(EngineRegistry {
            engines: Vec::new(),
            active_index: 0,
        })
    })
}

fn ensure_initialized() {
    let needs_init = {
        let reg = registry().lock().unwrap();
        reg.engines.is_empty()
    };
    if needs_init {
        let model_dir = default_model_dir();
        init_engines(&model_dir);
    }
}

/// Initialise the OCR engine registry with all built-in engines.
/// Call once at startup.
pub fn init_engines(model_dir: &Path) {
    let mut reg = registry().lock().unwrap();
    reg.engines.clear();

    // 1. Windows built-in OCR (always available).
    reg.engines.push(Arc::new(super::ocr_windows::WindowsOcrEngine));

    // 2. PaddleOCR v4 via ONNX (available if model files exist).
    let paddle = super::ocr_paddle::PaddleOcrEngine::new(model_dir);
    reg.engines.push(Arc::new(paddle));

    // Default to PaddleOCR if available, otherwise Windows.
    if reg.engines.len() > 1 && reg.engines[1].is_available() {
        reg.active_index = 1;
    } else {
        reg.active_index = 0;
    }
}

/// Get the currently active OCR engine.
pub fn active_engine() -> Arc<dyn OcrEngine> {
    ensure_initialized();
    let reg = registry().lock().unwrap();
    reg.engines[reg.active_index].clone()
}

/// List all registered engine names and whether they are available.
pub fn list_engines() -> Vec<(String, bool)> {
    ensure_initialized();
    let reg = registry().lock().unwrap();
    reg.engines.iter().map(|e| (e.name().to_string(), e.is_available())).collect()
}

/// Get the active engine index.
pub fn active_engine_index() -> usize {
    ensure_initialized();
    registry().lock().unwrap().active_index
}

/// Set the active engine by index.
pub fn set_active_engine(index: usize) {
    ensure_initialized();
    let mut reg = registry().lock().unwrap();
    if index < reg.engines.len() {
        reg.active_index = index;
    }
}

/// Default model directory path (next to executable / in data/).
pub fn default_model_dir() -> PathBuf {
    // Try data/ocr_models relative to executable, fallback to cwd.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let d = parent.join("data").join("ocr_models");
            if d.exists() {
                return d;
            }
        }
    }
    PathBuf::from("data").join("ocr_models")
}
