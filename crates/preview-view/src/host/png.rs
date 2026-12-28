//! WebView2 reports screenshots as base64 PNGs in physical pixels.
//! A tab chooses its detail level. An agent's page has a fixed CSS size.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageEncoder as _, RgbaImage, codecs::png::PngEncoder};
use tern_protocol::preview_automation::Screenshot;

pub(super) fn decode(data: &str) -> Result<RgbaImage, String> {
    let bytes = STANDARD.decode(data).map_err(|error| error.to_string())?;
    image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .map(|image| image.into_rgba8())
        .map_err(|error| error.to_string())
}

pub(super) fn screenshot(image: RgbaImage, width: u32, height: u32) -> Result<Screenshot, String> {
    let image = if image.dimensions() == (width, height) {
        image
    } else {
        image::imageops::resize(&image, width, height, image::imageops::FilterType::Triangle)
    };
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&image, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|error| error.to_string())?;
    Ok(Screenshot {
        data: STANDARD.encode(png),
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_png_and_its_report_agree_at_each_display_scale() {
        for (width, height) in [(31, 19), (39, 24), (62, 38)] {
            let color = image::Rgba([29, 100, 205, 255]);
            let picture = screenshot(RgbaImage::from_pixel(width, height, color), 31, 19).unwrap();
            assert_eq!((picture.width, picture.height), (31, 19));
            let image = decode(&picture.data).unwrap();
            assert_eq!(image.dimensions(), (31, 19));
            assert_eq!(*image.get_pixel(15, 9), color);
        }
    }

    #[test]
    fn an_invalid_frame_is_not_a_picture() {
        assert!(decode("not base64").is_err());
        assert!(decode(&STANDARD.encode(b"not a PNG")).is_err());
    }
}
