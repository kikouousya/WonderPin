// File: src/window_detect.rs

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetAncestor, GetForegroundWindow, GetWindowRect, IsWindowVisible,
    WindowFromPoint, GA_PARENT,
};

pub struct WindowDetector {
    cached_rects: Vec<(HWND, (i32, i32, i32, i32))>,
}

impl WindowDetector {
    pub fn new() -> Self {
        Self {
            cached_rects: Vec::new(),
        }
    }

    /// Detect the window or UI element at the given screen coordinates.
    /// Returns (x, y, width, height)
    pub fn detect_at(&mut self, x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
        unsafe {
            let pt = POINT { x, y };
            let hwnd = WindowFromPoint(pt);
            if hwnd.0 == std::ptr::null_mut() {
                return None;
            }

            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return None;
            }

            Some((
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
            ))
        }
    }

    /// Detect parent element of current detected window
    pub fn detect_parent(&self, x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
        unsafe {
            let pt = POINT { x, y };
            let hwnd = WindowFromPoint(pt);
            if hwnd.0 == std::ptr::null_mut() {
                return None;
            }

            let parent = GetAncestor(hwnd, GA_PARENT);
            if parent.0 == std::ptr::null_mut() {
                return None;
            }

            let mut rect = RECT::default();
            if GetWindowRect(parent, &mut rect).is_err() {
                return None;
            }

            Some((
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
            ))
        }
    }

    /// Detect child elements of the window at position
    pub fn detect_children(&mut self, x: i32, y: i32) -> Vec<(i32, i32, i32, i32)> {
        self.cached_rects.clear();

        unsafe {
            let pt = POINT { x, y };
            let hwnd = WindowFromPoint(pt);
            if hwnd.0 == std::ptr::null_mut() {
                return Vec::new();
            }

            let param = &mut self.cached_rects as *mut Vec<(HWND, (i32, i32, i32, i32))>;
            let _ = EnumChildWindows(
                Some(hwnd),
                Some(enum_child_proc),
                LPARAM(param as isize),
            );
        }

        self.cached_rects
            .iter()
            .map(|(_, rect)| *rect)
            .collect()
    }
}

unsafe extern "system" fn enum_child_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return windows::core::BOOL(1);
    }

    let rects = unsafe { &mut *(lparam.0 as *mut Vec<(HWND, (i32, i32, i32, i32))>) };
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
        rects.push((
            hwnd,
            (
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
            ),
        ));
    }
    windows::core::BOOL(1)
}