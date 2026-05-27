// File: src/capture/ocr_windows.rs
//! Windows built-in OCR engine (Windows.Media.Ocr).

use super::ocr_engine::{OcrEngine, OcrLine, OcrResult};

pub struct WindowsOcrEngine;

impl OcrEngine for WindowsOcrEngine {
    fn name(&self) -> &str {
        "Windows OCR"
    }

    fn is_available(&self) -> bool {
        true // always present on Windows 10+
    }

    fn recognize_bgra(&self, bgra: &[u8], w: i32, h: i32) -> Result<OcrResult, String> {
        let text = ocr_winrt(bgra, w, h)?;
        let lines: Vec<OcrLine> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| OcrLine {
                text: l.to_string(),
                confidence: 1.0,
                bbox: None,
            })
            .collect();
        Ok(OcrResult { lines })
    }
}

/// Perform OCR via WinRT Media.Ocr — identical to the previous inline implementation.
fn ocr_winrt(bgra: &[u8], w: i32, h: i32) -> Result<String, String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::Buffer;

    let len = bgra.len() as u32;
    let buffer = Buffer::Create(len).map_err(|e| format!("Buffer::Create: {e}"))?;
    buffer.SetLength(len).map_err(|e| format!("SetLength: {e}"))?;

    unsafe {
        use windows::Win32::System::WinRT::IBufferByteAccess;
        use windows::core::Interface;
        let byte_access: IBufferByteAccess =
            buffer.cast().map_err(|e| format!("IBufferByteAccess cast: {e}"))?;
        let ptr = byte_access.Buffer().map_err(|e| format!("Buffer ptr: {e}"))?;
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), ptr, bgra.len());
    }

    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        w,
        h,
    )
    .map_err(|e| format!("CreateCopyFromBuffer: {e}"))?;

    let engine =
        OcrEngine::TryCreateFromUserProfileLanguages().map_err(|e| format!("OcrEngine: {e}"))?;
    let async_op = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("RecognizeAsync: {e}"))?;

    wait_async(&async_op)?;

    let result = async_op.GetResults().map_err(|e| format!("GetResults: {e}"))?;
    let text = result.Text().map_err(|e| format!("Text: {e}"))?.to_string();
    Ok(text)
}

fn wait_async<T: windows::core::RuntimeType + 'static>(
    op: &windows_future::IAsyncOperation<T>,
) -> Result<(), String> {
    use windows_future::AsyncStatus;
    let status = op.Status().map_err(|e| format!("Status: {e}"))?;
    if status != AsyncStatus::Started {
        return Ok(());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    op.SetCompleted(&windows_future::AsyncOperationCompletedHandler::new(
        move |_, _| {
            let _ = tx.send(());
            Ok(())
        },
    ))
    .map_err(|e| format!("SetCompleted: {e}"))?;
    let _ = rx.recv();
    Ok(())
}
