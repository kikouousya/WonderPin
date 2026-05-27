// File: src/capture/monitor.rs
//
// Multi-monitor enumeration with per-monitor DPI awareness.

use windows::core::BOOL;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::GetDpiForMonitor;

#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub scale: f32,
    pub is_primary: bool,
    pub hmonitor: isize,
}

/// Enumerate all attached monitors with physical pixel rect and DPI.
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let ptr = &mut monitors as *mut Vec<MonitorInfo>;

    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_proc),
            LPARAM(ptr as isize),
        );
    }

    monitors
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let monitors = unsafe { &mut *(lparam.0 as *mut Vec<MonitorInfo>) };

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;

    if unsafe { GetMonitorInfoW(hmonitor, &mut info as *mut _ as *mut _) }.as_bool() {
        let r = info.monitorInfo.rcMonitor;
        let is_primary = (info.monitorInfo.dwFlags & 1) != 0; // MONITORINFOF_PRIMARY

        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        // MDT_EFFECTIVE_DPI = 0
        let _ = unsafe {
            GetDpiForMonitor(
                hmonitor,
                windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI,
                &mut dpi_x,
                &mut dpi_y,
            )
        };

        let scale = dpi_x as f32 / 96.0;

        monitors.push(MonitorInfo {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
            dpi_x,
            dpi_y,
            scale,
            is_primary,
            hmonitor: hmonitor.0 as isize,
        });
    }

    BOOL(1)
}

/// Get the single monitor info that contains the given screen point.
pub fn monitor_at(x: i32, y: i32) -> Option<MonitorInfo> {
    let monitors = enumerate_monitors();
    monitors.into_iter().find(|m| {
        x >= m.x && x < m.x + m.w && y >= m.y && y < m.y + m.h
    })
}

/// Get the primary monitor info.
pub fn primary_monitor() -> Option<MonitorInfo> {
    enumerate_monitors().into_iter().find(|m| m.is_primary)
}
