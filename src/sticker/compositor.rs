//! DirectComposition compositor for hardware-accelerated sticker rendering.
//!
//! Replaces `UpdateLayeredWindow` with GPU-composited DComp surfaces, giving:
//! - Single `Commit()` per frame instead of N `UpdateLayeredWindow` calls
//! - Zero-cost position changes (HWND moves, DComp visual follows)
//! - Hardware alpha compositing
//! - GPU-cached surfaces (no re-upload when content unchanged)
//!
//! Uses D3D11 `UpdateSubresource` for pixel upload (avoids D2D dependency).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_BOX, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface, IDCompositionTarget,
    IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};

// ─── Global singleton ────────────────────────────────────────────────

static DCOMP: OnceLock<Mutex<DCompCompositor>> = OnceLock::new();
static DCOMP_AVAILABLE: AtomicBool = AtomicBool::new(false);

/// Initialise the global DirectComposition compositor.
/// Call once at startup, before any sticker windows are created.
/// On failure the app falls back to GDI layered windows automatically.
pub fn init() -> Result<(), String> {
    match DCompCompositor::new() {
        Ok(comp) => {
            DCOMP
                .set(Mutex::new(comp))
                .map_err(|_| "DComp already initialised".to_string())?;
            DCOMP_AVAILABLE.store(true, Ordering::Relaxed);
            eprintln!("[WonderPin] DirectComposition initialised OK");
            Ok(())
        }
        Err(e) => {
            eprintln!("[WonderPin] DirectComposition init failed: {e} — falling back to GDI");
            Ok(()) // Don't fail the app; GDI fallback handles rendering.
        }
    }
}

/// Whether DirectComposition is available and initialised.
pub fn is_available() -> bool {
    DCOMP_AVAILABLE.load(Ordering::Relaxed)
}

/// Obtain a lock on the global compositor.
/// Returns `None` when DComp is not available.
pub fn get() -> Option<std::sync::MutexGuard<'static, DCompCompositor>> {
    DCOMP.get().and_then(|m| m.lock().ok())
}

// ─── Per-window DComp state ──────────────────────────────────────────

struct PerWindowDComp {
    _target: IDCompositionTarget,
    visual: IDCompositionVisual,
    surface: Option<IDCompositionSurface>,
    surface_w: i32,
    surface_h: i32,
}

// ─── Compositor ──────────────────────────────────────────────────────

pub struct DCompCompositor {
    #[allow(dead_code)]
    d3d_device: ID3D11Device,
    d3d_context: ID3D11DeviceContext,
    dcomp_device: IDCompositionDevice,
    targets: HashMap<isize, PerWindowDComp>,
    dirty: bool,
}

// All COM interfaces live on the single UI thread.
unsafe impl Send for DCompCompositor {}

impl DCompCompositor {
    fn new() -> windows::core::Result<Self> {
        unsafe {
            let mut d3d_device = None;
            let mut d3d_context = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_context),
            )?;
            let d3d_device = d3d_device.unwrap();
            let d3d_context = d3d_context.unwrap();

            let dxgi_device: IDXGIDevice = d3d_device.cast()?;
            let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;

            Ok(Self {
                d3d_device,
                d3d_context,
                dcomp_device,
                targets: HashMap::new(),
                dirty: false,
            })
        }
    }

    // ── Window lifecycle ─────────────────────────────────────────────

    /// Create a DComp target + visual for a newly-created sticker HWND.
    pub fn create_for_hwnd(&mut self, hwnd: HWND) -> windows::core::Result<()> {
        unsafe {
            let target = self.dcomp_device.CreateTargetForHwnd(hwnd, true)?;
            let visual = self.dcomp_device.CreateVisual()?;
            target.SetRoot(&visual)?;

            self.targets.insert(
                hwnd.0 as isize,
                PerWindowDComp {
                    _target: target,
                    visual,
                    surface: None,
                    surface_w: 0,
                    surface_h: 0,
                },
            );
            self.dirty = true;
            Ok(())
        }
    }

    /// Remove DComp resources for a destroyed sticker HWND.
    pub fn destroy_for_hwnd(&mut self, hwnd: HWND) {
        self.targets.remove(&(hwnd.0 as isize));
    }

    // ── Content upload ───────────────────────────────────────────────

    /// Upload a pre-multiplied-alpha BGRA buffer to the DComp surface and
    /// apply global `opacity` (0–255).  This replaces `present_layered`.
    pub fn present(
        &mut self,
        hwnd: HWND,
        w: i32,
        h: i32,
        bgra: &[u8],
        opacity: u8,
    ) -> windows::core::Result<()> {
        let Some(pw) = self.targets.get_mut(&(hwnd.0 as isize)) else {
            return Ok(());
        };
        if w <= 0 || h <= 0 {
            return Ok(());
        }
        let expected = w as usize * h as usize * 4;
        if bgra.len() < expected {
            return Ok(());
        }

        unsafe {
            // Recreate surface when dimensions change.
            if pw.surface_w != w || pw.surface_h != h || pw.surface.is_none() {
                let surface = self.dcomp_device.CreateSurface(
                    w as u32,
                    h as u32,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_PREMULTIPLIED,
                )?;
                pw.visual.SetContent(&surface)?;
                pw.surface = Some(surface);
                pw.surface_w = w;
                pw.surface_h = h;
            }

            let surface = pw.surface.as_ref().unwrap();
            upload_bgra_d3d11(
                &self.d3d_context,
                surface,
                w,
                h,
                bgra,
                opacity,
            )?;
            self.dirty = true;
        }

        Ok(())
    }

    // ── Commit ───────────────────────────────────────────────────────

    /// Commit pending changes to the DWM (call once per frame).
    pub fn commit_if_dirty(&mut self) -> windows::core::Result<()> {
        if self.dirty {
            unsafe {
                self.dcomp_device.Commit()?;
            }
            self.dirty = false;
        }
        Ok(())
    }

    /// Force an immediate commit (used for interactive zoom/rotation
    /// where latency matters).
    pub fn commit(&mut self) -> windows::core::Result<()> {
        unsafe {
            self.dcomp_device.Commit()?;
        }
        self.dirty = false;
        Ok(())
    }
}

// ─── D3D11 surface upload (no D2D dependency) ────────────────────────

/// BeginDraw → D3D11 UpdateSubresource → EndDraw.
/// Gets the backing D3D11 texture via IDXGISurface and writes BGRA
/// pixels directly through the D3D11 immediate context.
unsafe fn upload_bgra_d3d11(
    d3d_ctx: &ID3D11DeviceContext,
    surface: &IDCompositionSurface,
    w: i32,
    h: i32,
    bgra: &[u8],
    opacity: u8,
) -> windows::core::Result<()> {
    let update_rect = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    let mut offset = POINT::default();

    // Request the backing DXGI surface from DComp.
    let dxgi_surface: IDXGISurface = unsafe {
        surface.BeginDraw(
            Some(&update_rect),
            &mut offset,
        )?
    };

    // Cast to D3D11 texture so we can use UpdateSubresource.
    let texture: ID3D11Texture2D = dxgi_surface.cast()?;

    // Bake global opacity into the pixel data when needed.
    let owned_buf;
    let final_bgra: &[u8] = if opacity < 255 {
        owned_buf = apply_global_opacity(bgra, opacity);
        &owned_buf
    } else {
        bgra
    };

    let dst_box = D3D11_BOX {
        left: offset.x as u32,
        top: offset.y as u32,
        front: 0,
        right: (offset.x + w) as u32,
        bottom: (offset.y + h) as u32,
        back: 1,
    };

    unsafe {
        d3d_ctx.UpdateSubresource(
            &texture,
            0,
            Some(&dst_box),
            final_bgra.as_ptr() as *const _,
            (w * 4) as u32,
            0,
        );
    }

    unsafe { surface.EndDraw()? };
    Ok(())
}

// ─── Helpers ─────────────────────────────────────────────────────────

/// Multiply every channel (including alpha) by the global opacity factor.
fn apply_global_opacity(bgra: &[u8], opacity: u8) -> Vec<u8> {
    let mut buf = bgra.to_vec();
    let f = opacity as u16;
    for chunk in buf.chunks_exact_mut(4) {
        chunk[0] = ((chunk[0] as u16 * f) / 255) as u8;
        chunk[1] = ((chunk[1] as u16 * f) / 255) as u8;
        chunk[2] = ((chunk[2] as u16 * f) / 255) as u8;
        chunk[3] = ((chunk[3] as u16 * f) / 255) as u8;
    }
    buf
}
