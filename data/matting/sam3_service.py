#!/usr/bin/env python3
import json
import os
import sys
import uuid
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import numpy as np
import torch
from PIL import Image, ImageFilter


def _to_jsonable(value: Any) -> Any:
    if isinstance(value, torch.Tensor):
        return value.detach().cpu().tolist()
    if isinstance(value, np.ndarray):
        return value.tolist()
    if isinstance(value, (np.floating, np.integer)):
        return value.item()
    if isinstance(value, Path):
        return str(value)
    if isinstance(value, dict):
        return {k: _to_jsonable(v) for k, v in value.items()}
    if isinstance(value, list):
        return [_to_jsonable(v) for v in value]
    if isinstance(value, tuple):
        return [_to_jsonable(v) for v in value]
    return value


def _ensure_dir(path: Path) -> None:
    path.mkdir(parents=True, exist_ok=True)


def _save_mask_png(mask: np.ndarray, out_path: Path) -> str:
    _ensure_dir(out_path.parent)
    mask_u8 = (mask.astype(np.float32) * 255.0).clip(0, 255).astype(np.uint8)
    Image.fromarray(mask_u8, mode="L").save(out_path)
    return str(out_path)


def _mask_array(mask_obj: Any) -> np.ndarray:
    if isinstance(mask_obj, torch.Tensor):
        arr = mask_obj.detach().cpu().numpy()
    elif isinstance(mask_obj, np.ndarray):
        arr = mask_obj
    else:
        arr = np.array(mask_obj)

    if arr.ndim == 2:
        arr = arr[None, :, :]
    return arr


class Sam3Runtime:
    def __init__(self) -> None:
        self.device = "cuda" if torch.cuda.is_available() else "cpu"
        self.models: Dict[str, Any] = {}
        self.processors: Dict[str, Any] = {}
        self.sessions: Dict[str, Dict[str, Any]] = {}
        self.auto_generators: Dict[str, Any] = {}

        self._imports_ready = False
        self._import_err = ""

    def _require_imports(self) -> None:
        if self._imports_ready:
            return

        try:
            from transformers import (  # noqa: F401
                Sam3Model,
                Sam3Processor,
                Sam3TrackerModel,
                Sam3TrackerProcessor,
                Sam3VideoModel,
                Sam3VideoProcessor,
                Sam3TrackerVideoModel,
                Sam3TrackerVideoProcessor,
                pipeline,
            )
            from transformers.video_utils import load_video  # noqa: F401
        except Exception as err:
            self._import_err = str(err)
            raise RuntimeError(
                "Failed to import SAM3 classes from transformers. "
                "Please install dependencies in data/matting/requirements.txt. "
                f"Detail: {err}"
            )

        self._imports_ready = True

    def _torch_dtype(self, name: str) -> torch.dtype:
        table = {
            "float32": torch.float32,
            "fp32": torch.float32,
            "float16": torch.float16,
            "fp16": torch.float16,
            "bfloat16": torch.bfloat16,
            "bf16": torch.bfloat16,
        }
        return table.get(str(name).lower(), torch.float32)

    def _load_image_model(self, mode: str, model_id: str, dtype: str = "float32") -> Tuple[Any, Any]:
        self._require_imports()
        from transformers import Sam3Model, Sam3Processor, Sam3TrackerModel, Sam3TrackerProcessor

        key = f"image:{mode}:{model_id}:{dtype}"
        if key in self.models:
            return self.models[key], self.processors[key]

        torch_dtype = self._torch_dtype(dtype)
        if mode == "pcs":
            model = Sam3Model.from_pretrained(model_id).to(self.device, dtype=torch_dtype)
            processor = Sam3Processor.from_pretrained(model_id)
        elif mode == "tracker":
            model = Sam3TrackerModel.from_pretrained(model_id).to(self.device, dtype=torch_dtype)
            processor = Sam3TrackerProcessor.from_pretrained(model_id)
        else:
            raise ValueError(f"Unsupported image mode: {mode}")

        model.eval()
        self.models[key] = model
        self.processors[key] = processor
        return model, processor

    def _load_video_model(self, mode: str, model_id: str, dtype: str = "bfloat16") -> Tuple[Any, Any]:
        self._require_imports()
        from transformers import (
            Sam3TrackerVideoModel,
            Sam3TrackerVideoProcessor,
            Sam3VideoModel,
            Sam3VideoProcessor,
        )

        key = f"video:{mode}:{model_id}:{dtype}"
        if key in self.models:
            return self.models[key], self.processors[key]

        torch_dtype = self._torch_dtype(dtype)
        if mode == "pcs":
            model = Sam3VideoModel.from_pretrained(model_id).to(self.device, dtype=torch_dtype)
            processor = Sam3VideoProcessor.from_pretrained(model_id)
        elif mode == "tracker":
            model = Sam3TrackerVideoModel.from_pretrained(model_id).to(self.device, dtype=torch_dtype)
            processor = Sam3TrackerVideoProcessor.from_pretrained(model_id)
        else:
            raise ValueError(f"Unsupported video mode: {mode}")

        model.eval()
        self.models[key] = model
        self.processors[key] = processor
        return model, processor

    def health(self) -> Dict[str, Any]:
        return {
            "device": self.device,
            "cuda_available": torch.cuda.is_available(),
            "loaded_models": list(self.models.keys()),
            "active_sessions": list(self.sessions.keys()),
            "imports_ready": self._imports_ready,
            "import_error": self._import_err,
        }

    def load_model(self, params: Dict[str, Any]) -> Dict[str, Any]:
        model_type = params.get("model_type", "image")
        mode = params.get("mode", "pcs")
        model_id = params.get("model_id", "facebook/sam3")
        dtype = params.get("dtype", "float32")

        if model_type == "image":
            self._load_image_model(mode, model_id, dtype=dtype)
        elif model_type == "video":
            self._load_video_model(mode, model_id, dtype=dtype)
        else:
            raise ValueError(f"Unsupported model_type: {model_type}")

        return {
            "ok": True,
            "model_type": model_type,
            "mode": mode,
            "model_id": model_id,
            "dtype": dtype,
            "device": self.device,
        }

    def image_pcs_segment(self, params: Dict[str, Any]) -> Dict[str, Any]:
        image_path = Path(params["image_path"])
        model_id = params.get("model_id", "facebook/sam3")
        dtype = params.get("dtype", "float32")
        threshold = float(params.get("threshold", 0.5))
        mask_threshold = float(params.get("mask_threshold", 0.5))
        output_dir = params.get("output_mask_dir")

        text = params.get("text")
        input_boxes = params.get("input_boxes")
        input_boxes_labels = params.get("input_boxes_labels")

        model, processor = self._load_image_model("pcs", model_id, dtype=dtype)

        image = Image.open(image_path).convert("RGB")
        inputs = processor(
            images=image,
            text=text,
            input_boxes=input_boxes,
            input_boxes_labels=input_boxes_labels,
            return_tensors="pt",
        ).to(self.device)

        with torch.no_grad():
            outputs = model(**inputs)

        results = processor.post_process_instance_segmentation(
            outputs,
            threshold=threshold,
            mask_threshold=mask_threshold,
            target_sizes=inputs.get("original_sizes").tolist(),
        )[0]

        masks = _mask_array(results.get("masks", []))
        mask_paths: List[str] = []
        if output_dir:
            out_root = Path(output_dir)
            for idx, mask in enumerate(masks):
                out_file = out_root / f"pcs_mask_{idx:03d}.png"
                mask_paths.append(_save_mask_png(mask > 0.5, out_file))

        return {
            "mask_count": int(masks.shape[0]) if masks.size else 0,
            "boxes": _to_jsonable(results.get("boxes", [])),
            "scores": _to_jsonable(results.get("scores", [])),
            "mask_paths": mask_paths,
            "image_size": [image.width, image.height],
        }

    def image_tracker_segment(self, params: Dict[str, Any]) -> Dict[str, Any]:
        image_path = Path(params["image_path"])
        model_id = params.get("model_id", "facebook/sam3")
        dtype = params.get("dtype", "float32")
        multimask_output = bool(params.get("multimask_output", True))
        output_dir = params.get("output_mask_dir")

        input_points = params.get("input_points")
        input_labels = params.get("input_labels")
        input_boxes = params.get("input_boxes")

        model, processor = self._load_image_model("tracker", model_id, dtype=dtype)

        image = Image.open(image_path).convert("RGB")
        inputs = processor(
            images=image,
            input_points=input_points,
            input_labels=input_labels,
            input_boxes=input_boxes,
            return_tensors="pt",
        ).to(self.device)

        with torch.no_grad():
            outputs = model(**inputs, multimask_output=multimask_output)

        masks = processor.post_process_masks(outputs.pred_masks.cpu(), inputs["original_sizes"])[0]
        masks_arr = _mask_array(masks)

        mask_paths: List[str] = []
        if output_dir:
            out_root = Path(output_dir)
            for idx, mask in enumerate(masks_arr):
                out_file = out_root / f"tracker_mask_{idx:03d}.png"
                mask_paths.append(_save_mask_png(mask > 0.5, out_file))

        return {
            "mask_count": int(masks_arr.shape[0]) if masks_arr.size else 0,
            "scores": _to_jsonable(getattr(outputs, "iou_scores", [])),
            "mask_paths": mask_paths,
            "image_size": [image.width, image.height],
        }

    def image_auto_mask_generation(self, params: Dict[str, Any]) -> Dict[str, Any]:
        self._require_imports()
        from transformers import pipeline

        image_path = params["image_path"]
        model_id = params.get("model_id", "facebook/sam3")
        points_per_batch = int(params.get("points_per_batch", 64))
        output_dir = params.get("output_mask_dir")

        key = f"auto:{model_id}:{self.device}"
        if key not in self.auto_generators:
            device_id = 0 if self.device == "cuda" else -1
            self.auto_generators[key] = pipeline("mask-generation", model=model_id, device=device_id)

        generator = self.auto_generators[key]
        outputs = generator(image_path, points_per_batch=points_per_batch)
        masks = outputs.get("masks", [])

        mask_paths: List[str] = []
        if output_dir:
            out_root = Path(output_dir)
            for idx, mask in enumerate(masks):
                mask_arr = _mask_array(mask)[0]
                out_file = out_root / f"auto_mask_{idx:03d}.png"
                mask_paths.append(_save_mask_png(mask_arr > 0.5, out_file))

        return {
            "mask_count": len(masks),
            "mask_paths": mask_paths,
            "scores": _to_jsonable(outputs.get("scores", [])),
        }

    def image_cutout(self, params: Dict[str, Any]) -> Dict[str, Any]:
        image_path = Path(params["image_path"])
        output_path = Path(params["output_path"])
        mode = params.get("mode", "tracker")
        feather_px = float(params.get("feather_px", 0.0))

        if mode == "pcs":
            seg = self.image_pcs_segment(params)
            mask_paths = seg.get("mask_paths", [])
            if not mask_paths:
                raise RuntimeError("image_cutout requires output_mask_dir for pcs mode")
            mask_arrays = [np.array(Image.open(p).convert("L"), dtype=np.float32) / 255.0 for p in mask_paths]
        elif mode == "tracker":
            seg = self.image_tracker_segment(params)
            mask_paths = seg.get("mask_paths", [])
            if not mask_paths:
                raise RuntimeError("image_cutout requires output_mask_dir for tracker mode")
            mask_arrays = [np.array(Image.open(p).convert("L"), dtype=np.float32) / 255.0 for p in mask_paths]
        else:
            raise ValueError(f"Unsupported cutout mode: {mode}")

        if not mask_arrays:
            raise RuntimeError("No masks generated for cutout")

        alpha = np.maximum.reduce(mask_arrays)
        alpha_img = Image.fromarray((alpha * 255.0).clip(0, 255).astype(np.uint8), mode="L")
        if feather_px > 0.0:
            alpha_img = alpha_img.filter(ImageFilter.GaussianBlur(radius=feather_px))

        rgba = Image.open(image_path).convert("RGBA")
        rgba.putalpha(alpha_img)

        _ensure_dir(output_path.parent)
        rgba.save(output_path)

        return {
            "ok": True,
            "output_path": str(output_path),
            "warning": "SAM3 outputs segmentation masks, not true alpha matting. Semi-transparent reconstruction may be limited.",
        }

    def start_video_session(self, params: Dict[str, Any]) -> Dict[str, Any]:
        self._require_imports()
        from transformers.video_utils import load_video

        mode = params.get("mode", "pcs")
        model_id = params.get("model_id", "facebook/sam3")
        dtype = params.get("dtype", "bfloat16")
        streaming = bool(params.get("streaming", False))
        video_path = params.get("video_path")

        model, processor = self._load_video_model(mode, model_id, dtype=dtype)

        init_kwargs: Dict[str, Any] = {
            "inference_device": self.device,
            "dtype": self._torch_dtype(dtype),
        }

        if mode == "pcs":
            init_kwargs["processing_device"] = params.get("processing_device", "cpu")
            init_kwargs["video_storage_device"] = params.get("video_storage_device", "cpu")

        frames = None
        if not streaming:
            if not video_path:
                raise ValueError("video_path is required when streaming=false")
            frames, _ = load_video(video_path)
            init_kwargs["video"] = frames

        session = processor.init_video_session(**init_kwargs)
        session_id = str(uuid.uuid4())
        self.sessions[session_id] = {
            "mode": mode,
            "model": model,
            "processor": processor,
            "session": session,
            "streaming": streaming,
        }

        return {
            "session_id": session_id,
            "mode": mode,
            "streaming": streaming,
            "frame_count": len(frames) if frames is not None else None,
        }

    def video_add_text_prompt(self, params: Dict[str, Any]) -> Dict[str, Any]:
        session_id = params["session_id"]
        text = params["text"]

        state = self.sessions[session_id]
        if state["mode"] != "pcs":
            raise ValueError("video_add_text_prompt only supports pcs mode")

        session = state["processor"].add_text_prompt(inference_session=state["session"], text=text)
        state["session"] = session

        return {"ok": True, "session_id": session_id}

    def video_add_tracker_inputs(self, params: Dict[str, Any]) -> Dict[str, Any]:
        session_id = params["session_id"]
        frame_idx = int(params["frame_idx"])

        state = self.sessions[session_id]
        if state["mode"] != "tracker":
            raise ValueError("video_add_tracker_inputs only supports tracker mode")

        kwargs = {
            "inference_session": state["session"],
            "frame_idx": frame_idx,
            "obj_ids": params.get("obj_ids", 1),
            "input_points": params.get("input_points"),
            "input_labels": params.get("input_labels"),
            "input_boxes": params.get("input_boxes"),
        }
        if "original_size" in params:
            kwargs["original_size"] = params["original_size"]

        state["processor"].add_inputs_to_inference_session(**kwargs)
        return {"ok": True, "session_id": session_id}

    def video_propagate(self, params: Dict[str, Any]) -> Dict[str, Any]:
        session_id = params["session_id"]
        max_frames = params.get("max_frame_num_to_track")
        output_mask_dir = params.get("output_mask_dir")

        state = self.sessions[session_id]
        model = state["model"]
        processor = state["processor"]
        session = state["session"]

        iterator_kwargs: Dict[str, Any] = {"inference_session": session}
        if max_frames is not None:
            iterator_kwargs["max_frame_num_to_track"] = int(max_frames)

        frame_results: List[Dict[str, Any]] = []
        for out in model.propagate_in_video_iterator(**iterator_kwargs):
            frame_idx = int(getattr(out, "frame_idx", len(frame_results)))
            item: Dict[str, Any] = {"frame_idx": frame_idx}

            if state["mode"] == "pcs":
                processed = processor.postprocess_outputs(session, out)
                item["object_ids"] = _to_jsonable(processed.get("object_ids", []))
                item["scores"] = _to_jsonable(processed.get("scores", []))

                masks = processed.get("masks")
                if output_mask_dir and masks is not None:
                    arr = _mask_array(masks)
                    frame_files = []
                    for i, mask in enumerate(arr):
                        mask_path = Path(output_mask_dir) / f"pcs_f{frame_idx:05d}_m{i:03d}.png"
                        frame_files.append(_save_mask_png(mask > 0.5, mask_path))
                    item["mask_paths"] = frame_files

            else:
                original_sizes = [[session.video_height, session.video_width]]
                masks = processor.post_process_masks([out.pred_masks], original_sizes=original_sizes, binarize=False)[0]
                arr = _mask_array(masks)
                item["object_count"] = int(arr.shape[0]) if arr.size else 0
                if output_mask_dir:
                    frame_files = []
                    for i, mask in enumerate(arr):
                        mask_path = Path(output_mask_dir) / f"trk_f{frame_idx:05d}_m{i:03d}.png"
                        frame_files.append(_save_mask_png(mask > 0.5, mask_path))
                    item["mask_paths"] = frame_files

            frame_results.append(item)

        return {
            "session_id": session_id,
            "frames": frame_results,
            "frame_count": len(frame_results),
        }

    def close_video_session(self, params: Dict[str, Any]) -> Dict[str, Any]:
        session_id = params["session_id"]
        existed = self.sessions.pop(session_id, None) is not None
        return {"ok": existed, "session_id": session_id}


RUNTIME = Sam3Runtime()


def _dispatch(method: str, params: Dict[str, Any]) -> Any:
    table = {
        "health": RUNTIME.health,
        "load_model": RUNTIME.load_model,
        "image_pcs_segment": RUNTIME.image_pcs_segment,
        "image_tracker_segment": RUNTIME.image_tracker_segment,
        "image_auto_mask_generation": RUNTIME.image_auto_mask_generation,
        "image_cutout": RUNTIME.image_cutout,
        "start_video_session": RUNTIME.start_video_session,
        "video_add_text_prompt": RUNTIME.video_add_text_prompt,
        "video_add_tracker_inputs": RUNTIME.video_add_tracker_inputs,
        "video_propagate": RUNTIME.video_propagate,
        "close_video_session": RUNTIME.close_video_session,
    }

    if method == "shutdown":
        return {"ok": True, "message": "shutting down"}

    fn = table.get(method)
    if fn is None:
        raise ValueError(f"Unknown method: {method}")
    return fn(params)


def main() -> int:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue

        req_id: Any = None
        method = ""
        try:
            req = json.loads(line)
            req_id = req.get("id")
            method = req.get("method", "")
            params = req.get("params", {})

            result = _dispatch(method, params)
            resp = {"id": req_id, "ok": True, "result": _to_jsonable(result)}
            sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
            sys.stdout.flush()

            if method == "shutdown":
                break

        except Exception as err:
            resp = {
                "id": req_id,
                "ok": False,
                "error": {
                    "message": str(err),
                    "method": method,
                },
            }
            sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
            sys.stdout.flush()

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
