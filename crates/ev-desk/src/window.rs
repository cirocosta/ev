//! The real window: the Metal stack of `ev_ui::run` around a [`Desk`].
//!
//! macOS only. Everything the window decides is in `app`; this module
//! opens it in the `shell` and writes screenshots.

use std::io::BufWriter;
use std::path::Path;
use std::time::Duration;

use ev_host::WindowOptions;
use ev_ui::Capture;

use crate::app::Setup;
use crate::meter::{Script, Sink};

/// The window's size at start, in logical pixels.
pub const SIZE: (f32, f32) = (1400.0, 900.0);

/// How long before the refresh a frame starts: fresh input, and a frame
/// takes far less (measured on the M4 Pro at 120 Hz by ev-host).
pub(crate) const LEAD: Duration = Duration::from_millis(3);

/// The window's options.
fn options() -> WindowOptions {
    WindowOptions {
        title: "ev".into(),
        size: crate::entry::window_size(std::env::var("EV_DESK_WINDOW").ok().as_deref())
            .unwrap_or(SIZE),
        min_size: (640.0, 420.0),
        // the toolbar is the title bar: the content runs under it and the
        // traffic lights sit on it (old `main.rs`)
        transparent_titlebar: true,
        frame_lead: Some(LEAD),
        ..WindowOptions::default()
    }
}

/// Opens the window and runs until it quits; never returns. `script`
/// steers it (the scripted run), `sink` receives its screenshots.
pub fn run(setup: Setup, script: Option<Box<dyn Script>>, sink: Option<Sink>) -> ! {
    let shell = crate::shell::Shell::new(setup, script, sink, options());
    ev_host::mac::run(shell);
    std::process::exit(0)
}

/// Writes a capture as a PNG file.
pub fn write_png(path: &Path, capture: &Capture) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), capture.width, capture.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    // the pixels are BGRA with an opaque alpha
    let (pixels, _) = capture.bgra.as_chunks::<4>();
    let rgba: Vec<u8> = pixels
        .iter()
        .flat_map(|p| [p[2], p[1], p[0], 255])
        .collect();
    let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
    writer
        .write_image_data(&rgba)
        .map_err(std::io::Error::other)
}
