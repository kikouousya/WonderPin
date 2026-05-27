use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

pub struct Sam3Bridge {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Sam3Bridge {
    pub fn spawn_default() -> Result<Self, String> {
        let python = default_python_path();
        let script = default_service_script();
        Self::spawn_with(&python, &script)
    }

    pub fn spawn_with(python_exe: &Path, service_script: &Path) -> Result<Self, String> {
        if !service_script.exists() {
            return Err(format!(
                "SAM3 service script not found: {}",
                service_script.display()
            ));
        }

        let mut cmd = Command::new(python_exe);
        apply_no_window(&mut cmd);
        cmd.arg(service_script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn SAM3 service: {e}"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Failed to capture SAM3 stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to capture SAM3 stdout".to_string())?;

        let mut bridge = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        };

        bridge.health()?;
        Ok(bridge)
    }

    pub fn health(&mut self) -> Result<Value, String> {
        self.call("health", json!({}))
    }

    pub fn load_model(
        &mut self,
        model_type: &str,
        mode: &str,
        model_id: Option<&str>,
        dtype: Option<&str>,
    ) -> Result<Value, String> {
        self.call(
            "load_model",
            json!({
                "model_type": model_type,
                "mode": mode,
                "model_id": model_id.unwrap_or("facebook/sam3"),
                "dtype": dtype.unwrap_or("float32")
            }),
        )
    }

    pub fn image_pcs_segment(
        &mut self,
        image_path: &Path,
        text: Option<&str>,
        input_boxes: Option<Value>,
        input_boxes_labels: Option<Value>,
        output_mask_dir: Option<&Path>,
    ) -> Result<Value, String> {
        self.call(
            "image_pcs_segment",
            json!({
                "image_path": image_path,
                "text": text,
                "input_boxes": input_boxes,
                "input_boxes_labels": input_boxes_labels,
                "output_mask_dir": output_mask_dir,
            }),
        )
    }

    pub fn image_tracker_segment(
        &mut self,
        image_path: &Path,
        input_points: Option<Value>,
        input_labels: Option<Value>,
        input_boxes: Option<Value>,
        output_mask_dir: Option<&Path>,
        multimask_output: bool,
    ) -> Result<Value, String> {
        self.call(
            "image_tracker_segment",
            json!({
                "image_path": image_path,
                "input_points": input_points,
                "input_labels": input_labels,
                "input_boxes": input_boxes,
                "output_mask_dir": output_mask_dir,
                "multimask_output": multimask_output,
            }),
        )
    }

    pub fn image_auto_mask_generation(
        &mut self,
        image_path: &Path,
        output_mask_dir: Option<&Path>,
        points_per_batch: Option<u32>,
    ) -> Result<Value, String> {
        self.call(
            "image_auto_mask_generation",
            json!({
                "image_path": image_path,
                "output_mask_dir": output_mask_dir,
                "points_per_batch": points_per_batch.unwrap_or(64),
            }),
        )
    }

    pub fn image_cutout(
        &mut self,
        image_path: &Path,
        output_path: &Path,
        mode: &str,
        output_mask_dir: &Path,
        feather_px: Option<f32>,
        text: Option<&str>,
        input_points: Option<Value>,
        input_labels: Option<Value>,
        input_boxes: Option<Value>,
    ) -> Result<Value, String> {
        self.call(
            "image_cutout",
            json!({
                "image_path": image_path,
                "output_path": output_path,
                "mode": mode,
                "output_mask_dir": output_mask_dir,
                "feather_px": feather_px.unwrap_or(0.0),
                "text": text,
                "input_points": input_points,
                "input_labels": input_labels,
                "input_boxes": input_boxes,
            }),
        )
    }

    pub fn start_video_session(
        &mut self,
        mode: &str,
        video_path: Option<&Path>,
        streaming: bool,
        dtype: Option<&str>,
    ) -> Result<Value, String> {
        self.call(
            "start_video_session",
            json!({
                "mode": mode,
                "video_path": video_path,
                "streaming": streaming,
                "dtype": dtype.unwrap_or("bfloat16"),
            }),
        )
    }

    pub fn video_add_text_prompt(&mut self, session_id: &str, text: &str) -> Result<Value, String> {
        self.call(
            "video_add_text_prompt",
            json!({
                "session_id": session_id,
                "text": text,
            }),
        )
    }

    pub fn video_add_tracker_inputs(
        &mut self,
        session_id: &str,
        frame_idx: usize,
        obj_ids: Value,
        input_points: Option<Value>,
        input_labels: Option<Value>,
        input_boxes: Option<Value>,
        original_size: Option<Value>,
    ) -> Result<Value, String> {
        self.call(
            "video_add_tracker_inputs",
            json!({
                "session_id": session_id,
                "frame_idx": frame_idx,
                "obj_ids": obj_ids,
                "input_points": input_points,
                "input_labels": input_labels,
                "input_boxes": input_boxes,
                "original_size": original_size,
            }),
        )
    }

    pub fn video_propagate(
        &mut self,
        session_id: &str,
        max_frame_num_to_track: Option<usize>,
        output_mask_dir: Option<&Path>,
    ) -> Result<Value, String> {
        self.call(
            "video_propagate",
            json!({
                "session_id": session_id,
                "max_frame_num_to_track": max_frame_num_to_track,
                "output_mask_dir": output_mask_dir,
            }),
        )
    }

    pub fn close_video_session(&mut self, session_id: &str) -> Result<Value, String> {
        self.call(
            "close_video_session",
            json!({
                "session_id": session_id,
            }),
        )
    }

    pub fn shutdown(mut self) -> Result<(), String> {
        let _ = self.call("shutdown", json!({}));
        let _ = self.child.kill();
        let _ = self.child.wait();
        Ok(())
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);

        let req = json!({
            "id": id,
            "method": method,
            "params": params,
        });

        let payload = serde_json::to_string(&req)
            .map_err(|e| format!("Failed to encode SAM3 request: {e}"))?;
        self.stdin
            .write_all(payload.as_bytes())
            .map_err(|e| format!("Failed to write SAM3 request: {e}"))?;
        self.stdin
            .write_all(b"\n")
            .map_err(|e| format!("Failed to write SAM3 request newline: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("Failed to flush SAM3 request: {e}"))?;

        let mut line = String::new();
        let n = self
            .stdout
            .read_line(&mut line)
            .map_err(|e| format!("Failed to read SAM3 response: {e}"))?;
        if n == 0 {
            return Err("SAM3 service exited unexpectedly".to_string());
        }

        let value: Value = serde_json::from_str(line.trim_end())
            .map_err(|e| format!("Failed to parse SAM3 response: {e}"))?;

        let got_id = value.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
        if got_id != id {
            return Err(format!(
                "Mismatched SAM3 response id, expected {id}, got {got_id}"
            ));
        }

        let ok = value.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        if ok {
            Ok(value.get("result").cloned().unwrap_or(Value::Null))
        } else {
            let msg = value
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown SAM3 error");
            Err(msg.to_string())
        }
    }
}

impl Drop for Sam3Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn default_service_script() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let p = parent.join("data").join("matting").join("sam3_service.py");
            if p.exists() {
                return p;
            }
        }
    }
    PathBuf::from("data").join("matting").join("sam3_service.py")
}

fn default_python_path() -> PathBuf {
    if let Ok(p) = std::env::var("SAM3_PYTHON") {
        let v = PathBuf::from(p);
        if v.exists() {
            return v;
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let venv_py = parent
                .join("data")
                .join("matting")
                .join(".venv-sam3")
                .join("Scripts")
                .join("python.exe");
            if venv_py.exists() {
                return venv_py;
            }
        }
    }

    PathBuf::from("python")
}

fn apply_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
}
