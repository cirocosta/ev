//! Native desktop control: see [`desktop`] for the session-owned adapter.

pub mod desktop;
mod input;
#[cfg(target_os = "macos")]
mod native;
use input::Input;
use serde::{Deserialize, Serialize};
use std::{io::Cursor, sync::Mutex};
pub type Error = Box<dyn std::error::Error + Send + Sync>;
static DESKTOP: Mutex<()> = Mutex::new(());
// process fixtures measure protocol behavior, not concurrent cold executable startup.
#[cfg(test)]
static PROCESS_TESTS: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
#[cfg(target_os = "linux")]
impl Rect {
    fn contains(self, point: Point) -> bool {
        point.x >= self.x
            && point.y >= self.y
            && point.x < self.x + self.width
            && point.y < self.y + self.height
    }
}
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Window {
    pub id: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    pub bounds: Rect,
    pub birth: String,
    pub layer: i32,
    pub alpha: f64,
    #[serde(default)]
    pub cursor: bool,
}
#[derive(Debug, Default)]
pub struct Observation {
    pub text: String,
    pub image: Vec<u8>,
    pub failed: bool,
}

pub fn clean_png(data: &[u8]) -> Result<(Vec<u8>, u32, u32), Error> {
    use image::{ImageDecoder, ImageEncoder};
    if data.len() > 16 << 20 {
        return Err("window image exceeds 16 MiB; resize the window".into());
    }
    let mut decoder = image::codecs::png::PngDecoder::new(Cursor::new(data))?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || width > 8192
        || height > 8192
        || u64::from(width) * u64::from(height) > 16_000_000
    {
        return Err(
            "window image exceeds 8192 pixels per dimension or 16 megapixels; resize the window"
                .into(),
        );
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 << 20);
    decoder.set_limits(limits)?;
    let image = image::DynamicImage::from_decoder(decoder)?.into_rgba8();
    let mut clean = Vec::new();
    image::codecs::png::PngEncoder::new(&mut clean).write_image(
        image.as_raw(),
        width,
        height,
        image::ExtendedColorType::Rgba8,
    )?;
    if clean.len() > 16 << 20 {
        return Err("clean window image exceeds 16 MiB; resize the window".into());
    }
    Ok((clean, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn png_scrubbing_reencodes_pixels_and_enforces_size() {
        use image::ImageEncoder;
        let image = vec![255; 4 * 4 * 4];
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&image, 4, 4, image::ExtendedColorType::Rgba8)
            .unwrap();
        let (clean, width, height) = clean_png(&bytes).unwrap();
        assert_eq!((width, height), (4, 4));
        assert_ne!(clean, Vec::<u8>::new());
        assert!(clean_png(&vec![0; 16 * 1024 * 1024 + 1]).is_err());
        assert!(clean_png(b"not png").is_err());
    }
    #[test]
    fn clean_png_strips_native_capture_metadata() {
        use image::ImageEncoder;
        let marker = b"private-window-title-path";
        let mut original = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut original);
        encoder.set_exif_metadata(marker.to_vec()).unwrap();
        encoder
            .write_image(&[255; 16], 2, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        assert!(original.windows(marker.len()).any(|value| value == marker));
        let (clean, _, _) = clean_png(&original).unwrap();
        assert!(!clean.windows(marker.len()).any(|value| value == marker));
    }
}

fn private_tempdir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}
#[cfg(all(test, unix))]
mod scratch_permissions_test {
    #[test]
    fn native_artifacts_have_private_parent_directory() {
        use std::os::unix::fs::PermissionsExt;
        let directory = super::private_tempdir().unwrap();
        assert_eq!(
            std::fs::metadata(directory.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}
