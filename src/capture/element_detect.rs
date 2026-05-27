// File: src/capture/element_detect.rs
//
// Enhanced UI element detection using Win32 WindowFromPoint + child enumeration
// and UI Automation for deeper sub-element detection.  Falls back gracefully
// when UIA is unavailable.

use std::collections::HashSet;

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::capture_types::{DetectedElement, ScreenRect};

/// Detect all candidate elements at a screen position, sorted deepest-first.
pub struct ElementDetector {
    /// Cached hierarchy at last detection.
    hierarchy: Vec<DetectedElement>,
    /// Index into `hierarchy` currently selected (0 = deepest).
    depth_index: usize,
    /// HWNDs to ignore during detection (e.g. overlay windows).
    ignore_hwnds: HashSet<isize>,
    /// HWNDs to make hit-test transparent during detection (e.g. sticker windows).
    /// These windows get `WS_EX_TRANSPARENT` toggled on/off around `WindowFromPoint`.
    passthrough_hwnds: Vec<isize>,
    /// Last position where full detection was performed (for throttling).
    last_detect_pos: Option<(i32, i32)>,
    /// When true, the user scrolled to pick parent/child — suppress re-detection
    /// until the cursor moves far enough from the scroll position.
    scroll_locked: bool,
}

impl ElementDetector {
    pub fn new() -> Self {
        Self {
            hierarchy: Vec::new(),
            depth_index: 0,
            ignore_hwnds: HashSet::new(),
            passthrough_hwnds: Vec::new(),
            last_detect_pos: None,
            scroll_locked: false,
        }
    }

    /// Set HWNDs to ignore during detection (e.g. overlay windows).
    pub fn set_ignore_hwnds(&mut self, hwnds: Vec<isize>) {
        self.ignore_hwnds = hwnds.into_iter().collect();
    }

    /// Set HWNDs to make hit-test transparent during detection (e.g. sticker windows).
    /// These windows will temporarily gain `WS_EX_TRANSPARENT` so that
    /// `WindowFromPoint` / UIA `ElementFromPoint` sees through them.
    pub fn set_passthrough_hwnds(&mut self, hwnds: Vec<isize>) {
        self.passthrough_hwnds = hwnds;
    }

    /// Detect elements at screen (x, y), rebuilding the hierarchy.
    ///
    /// Cheap reuse: if the cursor is still inside the deepest element from
    /// the previous detection, skip the work entirely. This makes complex
    /// windows (e.g. browsers) feel snappy because we only pay the UIA cost
    /// when the cursor actually crosses an element boundary.
    pub fn detect_at(&mut self, x: i32, y: i32) {
        // Tiny pixel jitter — keep the existing hierarchy.
        if let Some((lx, ly)) = self.last_detect_pos {
            let dist = ((x - lx).abs()).max((y - ly).abs());
            let threshold = if self.scroll_locked { 15 } else { 2 };
            if dist < threshold && !self.hierarchy.is_empty() {
                return;
            }
        }

        // Reuse the previous deep hierarchy while the cursor remains inside
        // the currently selected element. This is the key optimisation for
        // pages with thousands of nested controls.
        if !self.scroll_locked {
            if let Some(curr) = self.hierarchy.get(self.depth_index) {
                if curr.rect.contains(x, y) {
                    self.last_detect_pos = Some((x, y));
                    return;
                }
            }
        }

        // Clear scroll lock when re-detecting at a new position.
        self.scroll_locked = false;
        self.last_detect_pos = Some((x, y));

        self.hierarchy.clear();
        self.depth_index = 0;

        // Ensure all Win32/UIA calls see physical-pixel coordinates.
        let old_ctx = unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        };

        // Make sticker/group/overlay windows transparent to hit-testing so that
        // WindowFromPoint / ElementFromPoint sees the desktop windows behind them.
        self.set_passthrough(true);

        // First try UI Automation for deep element detection (DOM nodes, etc).
        if let Some(uia_elements) = detect_via_uia(x, y) {
            if !uia_elements.is_empty() {
                self.hierarchy = uia_elements;
                self.filter_ignored();
                self.set_passthrough(false);
                unsafe { SetThreadDpiAwarenessContext(old_ctx); }
                return;
            }
        }

        // Fallback: Win32 window hierarchy.
        self.hierarchy = detect_via_win32(x, y);
        self.filter_ignored();

        self.set_passthrough(false);
        unsafe { SetThreadDpiAwarenessContext(old_ctx); }
    }

    /// Toggle `WS_EX_TRANSPARENT` on all passthrough HWNDs.
    fn set_passthrough(&self, transparent: bool) {
        for &raw_hwnd in &self.passthrough_hwnds {
            let hwnd = HWND(raw_hwnd as *mut _);
            unsafe {
                let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
                let new_style = if transparent {
                    style | WS_EX_TRANSPARENT.0 as i32
                } else {
                    style & !(WS_EX_TRANSPARENT.0 as i32)
                };
                if new_style != style {
                    SetWindowLongW(hwnd, GWL_EXSTYLE, new_style);
                }
            }
        }
    }

    /// Remove elements belonging to ignored HWNDs (such as overlay windows).
    fn filter_ignored(&mut self) {
        if self.ignore_hwnds.is_empty() {
            return;
        }
        self.hierarchy
            .retain(|e| e.hwnd == 0 || !self.ignore_hwnds.contains(&e.hwnd));
    }

    /// Scroll up in depth → select parent element.
    /// Returns `true` if depth advanced; `false` if already at the topmost
    /// element of the hierarchy (caller can fall back to e.g. whole monitor).
    pub fn select_parent(&mut self) -> bool {
        if self.depth_index + 1 < self.hierarchy.len() {
            self.depth_index += 1;
            self.scroll_locked = true;
            true
        } else {
            false
        }
    }

    /// Scroll down in depth → select child element.
    pub fn select_child(&mut self) {
        if self.depth_index > 0 {
            self.depth_index -= 1;
            self.scroll_locked = true;
        }
    }

    /// Get the currently selected element.
    pub fn current(&self) -> Option<&DetectedElement> {
        self.hierarchy.get(self.depth_index)
    }

    /// Get the current rect.
    pub fn current_rect(&self) -> Option<ScreenRect> {
        self.current().map(|e| e.rect)
    }

    pub fn reset(&mut self) {
        self.hierarchy.clear();
        self.depth_index = 0;
        self.last_detect_pos = None;
        self.scroll_locked = false;
    }
}

// ─── Win32 hierarchy detection ───────────────────────────────────────

fn detect_via_win32(x: i32, y: i32) -> Vec<DetectedElement> {
    let mut result = Vec::new();

    unsafe {
        let pt = POINT { x, y };
        let top_hwnd = WindowFromPoint(pt);
        if top_hwnd.0.is_null() {
            return result;
        }

        // Walk parents upward to build the ancestor chain
        let mut chain = Vec::new();
        let mut h = top_hwnd;
        loop {
            let mut rect = RECT::default();
            if GetWindowRect(h, &mut rect).is_ok() {
                let class_name = get_window_class(h);
                chain.push(DetectedElement {
                    rect: ScreenRect::new(
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                    ),
                    hwnd: h.0 as isize,
                    class_name,
                    depth: 0,
                });
            }
            let parent = GetAncestor(h, GA_PARENT);
            if parent.0.is_null() || parent == h {
                break;
            }
            h = parent;
        }

        // Assign depths and reverse so deepest (child) is first
        for (i, elem) in chain.iter_mut().enumerate() {
            elem.depth = i as u32;
        }
        chain.reverse();

        // Enumerate children of the top-level window at the point
        let children = enumerate_children_at(top_hwnd, x, y);
        for (i, child) in children.into_iter().enumerate() {
            let mut rect = RECT::default();
            if GetWindowRect(child, &mut rect).is_ok() {
                let r = ScreenRect::new(
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                );
                if r.contains(x, y) && r.area() > 0 {
                    let class_name = get_window_class(child);
                    result.push(DetectedElement {
                        rect: r,
                        hwnd: child.0 as isize,
                        class_name,
                        depth: i as u32,
                    });
                }
            }
        }

        // Sort by area (smallest first = deepest element), then add ancestors
        result.sort_by_key(|e| e.rect.area());
        result.extend(chain);
    }

    // Deduplicate by hwnd
    let mut seen = std::collections::HashSet::new();
    result.retain(|e| seen.insert(e.hwnd));

    result
}

#[repr(C)]
struct EnumChildCtx {
    children: Vec<HWND>,
    x: i32,
    y: i32,
}

fn enumerate_children_at(parent: HWND, x: i32, y: i32) -> Vec<HWND> {
    let mut ctx = EnumChildCtx {
        children: Vec::new(),
        x,
        y,
    };

    unsafe {
        let _ = EnumChildWindows(
            Some(parent),
            Some(enum_child_for_detect),
            LPARAM(&mut ctx as *mut EnumChildCtx as isize),
        );
    }

    ctx.children
}

unsafe extern "system" fn enum_child_for_detect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumChildCtx) };

    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return BOOL(1);
    }

    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
        let x = ctx.x;
        let y = ctx.y;
        if x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom {
            ctx.children.push(hwnd);
        }
    }

    BOOL(1)
}

fn get_window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..len as usize])
}

// ─── UI Automation detection ─────────────────────────────────────────

fn detect_via_uia(x: i32, y: i32) -> Option<Vec<DetectedElement>> {
    unsafe {
        let uia: IUIAutomation = windows::Win32::System::Com::CoCreateInstance(
            &CUIAutomation,
            None,
            windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
        )
        .ok()?;

        let pt = POINT { x, y };
        let element = uia.ElementFromPoint(pt).ok()?;

        let walker = uia.ControlViewWalker().ok()?;

        // Walk children from the hit element to find deeper sub-elements at the point.
        let deepest = walk_to_deepest_child(&walker, &element, x, y, 0)
            .unwrap_or(element);

        // Now walk up from the deepest element, collecting the full hierarchy.
        let mut result = Vec::new();
        let mut current: Option<IUIAutomationElement> = Some(deepest);
        let mut depth = 0u32;

        while let Some(ref el) = current {
            if let Ok(rect) = el.CurrentBoundingRectangle() {
                let r = ScreenRect::new(
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                );

                if r.w > 0 && r.h > 0 {
                    let class = el
                        .CurrentClassName()
                        .map(|s| s.to_string())
                        .unwrap_or_default();

                    let hwnd_val = el
                        .CurrentNativeWindowHandle()
                        .map(|h| h.0 as isize)
                        .unwrap_or(0);

                    result.push(DetectedElement {
                        rect: r,
                        hwnd: hwnd_val,
                        class_name: class,
                        depth,
                    });
                }
            }

            depth += 1;
            current = walker.GetParentElement(el).ok();

            if depth > 20 {
                break;
            }
        }

        // Deduplicate by bounding rect to avoid duplicate entries at the same position.
        dedup_by_rect(&mut result);

        // Re-number depths after dedup.
        for (i, elem) in result.iter_mut().enumerate() {
            elem.depth = i as u32;
        }

        Some(result)
    }
}

/// Walk down from an element to find the deepest child whose bounding rect
/// contains the given point. Returns `None` if no child contains the point.
fn walk_to_deepest_child(
    walker: &IUIAutomationTreeWalker,
    element: &IUIAutomationElement,
    x: i32,
    y: i32,
    depth: u32,
) -> Option<IUIAutomationElement> {
    if depth > 15 {
        return None;
    }

    unsafe {
        let mut child_opt = walker.GetFirstChildElement(element).ok();
        let mut best: Option<IUIAutomationElement> = None;
        let mut smallest_area = i64::MAX;
        let mut siblings_checked = 0u32;

        while let Some(ref ch) = child_opt {
            siblings_checked += 1;
            if siblings_checked > 200 {
                break;
            }

            if let Ok(rect) = ch.CurrentBoundingRectangle() {
                let r = ScreenRect::new(
                    rect.left, rect.top,
                    rect.right - rect.left, rect.bottom - rect.top,
                );

                if r.w > 0 && r.h > 0 && r.contains(x, y) {
                    let area = r.area();
                    if area < smallest_area {
                        smallest_area = area;
                        // Try to go deeper.
                        if let Some(deeper) = walk_to_deepest_child(walker, ch, x, y, depth + 1) {
                            best = Some(deeper);
                        } else {
                            best = Some(ch.clone());
                        }
                    }
                }
            }

            child_opt = walker.GetNextSiblingElement(ch).ok();
        }

        best
    }
}

fn dedup_by_rect(elements: &mut Vec<DetectedElement>) {
    let mut seen = HashSet::new();
    elements.retain(|e| seen.insert((e.rect.x, e.rect.y, e.rect.w, e.rect.h)));
}
