# OCR Models

Place OCR model files under this folder.

## PaddleOCR v4 Mobile

Expected layout:

- `data/ocr_models/ppocr_v4_mobile/det.onnx`
- `data/ocr_models/ppocr_v4_mobile/rec.onnx`
- `data/ocr_models/ppocr_v4_mobile/cls.onnx`
- `data/ocr_models/ppocr_v4_mobile/ppocr_keys_v1.txt`

Notes:

- The app auto-detects these files.
- If files are missing or Paddle fails, OCR falls back to Windows OCR.
