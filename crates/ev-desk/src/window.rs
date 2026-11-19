//! The real window: the Metal stack of `ev_ui::run` around a [`Desk`].
//!
//! macOS only. Everything the window decides is in `app`; this module
//! builds the stack, opens the window, and writes screenshots.

use std::io::BufWriter;
use std::path::Path;
use std::time::Duration;

use ev_host::WindowOptions;
use ev_ui::Capture;

use crate::app::{Desk, Setup};
use crate::meter::{Script, Sink};
use crate::theme::make_theme;

/// The window's size at start, in logical pixels.
pub const SIZE: (f32, f32) = (1400.0, 900.0);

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
        // latch input 3 ms before the refresh: fresh input, and a frame
        // takes far less (measured on the M4 Pro at 120 Hz by ev-host)
        frame_lead: Some(Duration::from_millis(3)),
        // one drawable can be on its way from the acquisition worker
        // while the other two are still in the presentation pipeline.
        drawable_count: 3,
        prefetch_drawables: true,
        ..WindowOptions::default()
    }
}

/// Opens the window and runs until it quits; never returns. `script`
/// steers it (the scripted run), `sink` receives its screenshots.
pub fn run(setup: Setup, script: Option<Box<dyn Script>>, sink: Option<Sink>) -> ! {
    let forced = setup.forced_dark;
    // the shaper registers the faces before the desk or the theme asks
    // for a font
    let fonts = ev_fonts::all().iter().map(|font| font.data).collect();
    ev_ui::run_with_fonts(
        fonts,
        move |cx| {
            let mut desk = Desk::new(cx, setup);
            if let Some(script) = script {
                desk.set_script(script);
            }
            if let Some(sink) = sink {
                desk.set_sink(sink);
            }
            desk
        },
        options(),
        move |cx| {
            let dark = forced.unwrap_or(cx.appearance == ev_host::Appearance::Dark);
            make_theme(&*cx.shaper, dark)
        },
    )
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
