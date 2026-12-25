use image::{ImageFormat, RgbaImage};

const ICON_BYTES: &[u8] = include_bytes!("../gpu-widget-clean.ico");

pub fn load() -> Result<RgbaImage, String> {
    image::load_from_memory_with_format(ICON_BYTES, ImageFormat::Ico)
        .map(|image| image.into_rgba8())
        .map_err(|error| format!("Failed to decode application icon: {error}"))
}