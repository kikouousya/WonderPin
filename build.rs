use std::env;
use std::path::{Path, PathBuf};

fn pick_icon_jpeg() -> Option<PathBuf> {
    const CANDIDATES: [&str; 3] = ["icon.png", ".idea/assets/icon.png", "src/assets/icon.png"];
    for rel in CANDIDATES {
        let path = Path::new(rel);
        if path.exists() {
            return Some(path.to_path_buf());
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=icon.png");
    println!("cargo:rerun-if-changed=.idea/assets/icon.png");
    println!("cargo:rerun-if-changed=src/assets/icon.png");

    let icon_jpeg = pick_icon_jpeg().unwrap_or_else(|| {
        panic!(
            "No icon JPEG found. Put icon.png at project root, .idea/assets/icon.png, or src/assets/icon.png"
        )
    });

    let icon_jpeg_abs = icon_jpeg
        .canonicalize()
        .unwrap_or_else(|err| panic!("Failed to resolve icon path '{}': {err}", icon_jpeg.display()));
    let icon_jpeg_for_rustc = icon_jpeg_abs
        .to_string_lossy()
        .replace("\\\\?\\", "");

    println!(
        "cargo:rustc-env=WONDERPIN_ICON_JPEG={}",
        icon_jpeg_for_rustc
    );

    if env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is missing"));
    let ico_path = out_dir.join("wonderpin_icon.ico");

    let image = image::open(&icon_jpeg_abs)
        .unwrap_or_else(|err| panic!("Failed to open icon JPEG '{}': {err}", icon_jpeg_abs.display()));
    let icon_image = image.thumbnail(256, 256);
    icon_image
        .save_with_format(&ico_path, image::ImageFormat::Ico)
        .unwrap_or_else(|err| panic!("Failed to generate ICO '{}': {err}", ico_path.display()));

    let mut res = winres::WindowsResource::new();
    res.set_icon(ico_path.to_string_lossy().as_ref());
    res.compile()
        .unwrap_or_else(|err| panic!("Failed to compile Windows resources: {err}"));
}
