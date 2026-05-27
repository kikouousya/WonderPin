// File: src/capture/ocr_paddle.rs
//! PaddleOCR engine scaffold.
//!
//! This module detects model availability and exposes an OCR engine entry point.
//! Inference implementation can be expanded incrementally while the app remains
//! stable by falling back to Windows OCR in recognition.rs.

use std::path::{Path, PathBuf};

use super::ocr_engine::{OcrEngine, OcrResult};

pub struct PaddleOcrEngine {
    model_root: PathBuf,
}

impl PaddleOcrEngine {
    pub fn new(model_root: &Path) -> Self {
        Self {
            model_root: model_root.to_path_buf(),
        }
    }

    fn det_model_path(&self) -> PathBuf {
        self.model_root.join("ppocr_v4_mobile").join("det.onnx")
    }

    fn rec_model_path(&self) -> PathBuf {
        self.model_root.join("ppocr_v4_mobile").join("rec.onnx")
    }

    fn cls_model_path(&self) -> PathBuf {
        self.model_root.join("ppocr_v4_mobile").join("cls.onnx")
    }

    fn dict_path(&self) -> PathBuf {
        self.model_root
            .join("ppocr_v4_mobile")
            .join("ppocr_keys_v1.txt")
    }

    fn model_files_exist(&self) -> bool {
        self.det_model_path().exists()
            && self.rec_model_path().exists()
            && self.cls_model_path().exists()
            && self.dict_path().exists()
    }
}

impl OcrEngine for PaddleOcrEngine {
    fn name(&self) -> &str {
        "PaddleOCR v4"
    }

    fn is_available(&self) -> bool {
        self.model_files_exist()
    }

    fn recognize_bgra(&self, _bgra: &[u8], _w: i32, _h: i32) -> Result<OcrResult, String> {
        if !self.model_files_exist() {
            return Err(format!(
                "PaddleOCR model files not found in {}",
                self.model_root.display()
            ));
        }

        // Inference pipeline placeholder.
        Err("PaddleOCR inference pipeline is not wired yet".to_string())
    }
}
