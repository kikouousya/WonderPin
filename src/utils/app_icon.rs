use std::sync::{Arc, OnceLock};

const APP_ICON_JPEG_BYTES: &[u8] = include_bytes!(env!("WONDERPIN_ICON_JPEG"));

static ICON_DATA_CACHE: OnceLock<Option<Arc<egui::IconData>>> = OnceLock::new();

pub fn icon_data() -> Option<Arc<egui::IconData>> {
    ICON_DATA_CACHE
        .get_or_init(|| {
            let image = image::load_from_memory(APP_ICON_JPEG_BYTES).ok()?;
            let rgba = image.to_rgba8();
            let (width, height) = rgba.dimensions();
            Some(Arc::new(egui::IconData {
                rgba: rgba.into_raw(),
                width,
                height,
            }))
        })
        .clone()
}

pub fn apply_viewport_icon(builder: egui::ViewportBuilder) -> egui::ViewportBuilder {
    if let Some(icon) = icon_data() {
        builder.with_icon(icon)
    } else {
        builder
    }
}

#[cfg(target_os = "windows")]
pub fn load_tray_hicon() -> windows::Win32::UI::WindowsAndMessaging::HICON {
    use windows::Win32::Foundation::HINSTANCE;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, LoadIconW};
    use windows::core::PCWSTR;

    unsafe {
        if let Ok(module) = GetModuleHandleW(None) {
            let hinst = HINSTANCE(module.0);
            // Resource id 1 is where winres places the main application icon.
            if let Ok(icon) = LoadIconW(Some(hinst), PCWSTR(1 as *const u16)) {
                return icon;
            }
        }

        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}
