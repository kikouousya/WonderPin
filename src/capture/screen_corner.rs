// File: src/screen_corner.rs

use serde::{Deserialize, Serialize};

use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{GetDeviceCaps, GetDC, HORZRES, ReleaseDC, VERTRES};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum CornerAction {
    StartCapture,
    ToggleLayout,
    ShowAllHidden,
    PasteClipboard,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CornerBinding {
    pub corner: Corner,
    pub action: CornerAction,
    pub dwell_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CornerConfig {
    pub enabled: bool,
    pub trigger_size: i32,
    pub bindings: Vec<CornerBinding>,
}

impl Default for CornerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            trigger_size: 4,
            bindings: vec![
                CornerBinding {
                    corner: Corner::TopLeft,
                    action: CornerAction::StartCapture,
                    dwell_ms: 300,
                },
                CornerBinding {
                    corner: Corner::TopRight,
                    action: CornerAction::ToggleLayout,
                    dwell_ms: 300,
                },
            ],
        }
    }
}

pub struct ScreenCornerTrigger {
    config: CornerConfig,
    screen_w: i32,
    screen_h: i32,
    dwell_start: Option<(Corner, std::time::Instant)>,
    last_triggered: Option<Corner>,
}

impl ScreenCornerTrigger {
    pub fn new(config: &CornerConfig) -> Self {
        let (sw, sh) = unsafe {
            let dc = GetDC(None);
            let w = GetDeviceCaps(Some(dc), HORZRES);
            let h = GetDeviceCaps(Some(dc), VERTRES);
            let _ = ReleaseDC(None, dc);
            (w, h)
        };

        Self {
            config: config.clone(),
            screen_w: sw,
            screen_h: sh,
            dwell_start: None,
            last_triggered: None,
        }
    }

    pub fn poll(&mut self) -> Option<CornerAction> {
        if !self.config.enabled {
            return None;
        }

        let mut pt = POINT::default();
        unsafe {
            if GetCursorPos(&mut pt).is_err() {
                return None;
            }
        }

        let corner = self.detect_corner(pt.x, pt.y);

        match (&corner, &self.dwell_start) {
            (Some(c), Some((dc, start))) if c == dc => {
                // Find binding
                if let Some(binding) = self.config.bindings.iter().find(|b| b.corner == *c) {
                    if start.elapsed().as_millis() >= binding.dwell_ms as u128 {
                        if self.last_triggered != Some(*c) {
                            self.last_triggered = Some(*c);
                            return Some(binding.action);
                        }
                    }
                }
            }
            (Some(c), _) => {
                self.dwell_start = Some((*c, std::time::Instant::now()));
                self.last_triggered = None;
            }
            (None, _) => {
                self.dwell_start = None;
                self.last_triggered = None;
            }
        }

        None
    }

    fn detect_corner(&self, x: i32, y: i32) -> Option<Corner> {
        let t = self.config.trigger_size;
        if x <= t && y <= t {
            Some(Corner::TopLeft)
        } else if x >= self.screen_w - t && y <= t {
            Some(Corner::TopRight)
        } else if x <= t && y >= self.screen_h - t {
            Some(Corner::BottomLeft)
        } else if x >= self.screen_w - t && y >= self.screen_h - t {
            Some(Corner::BottomRight)
        } else {
            None
        }
    }
}