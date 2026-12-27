//! The real window: the Metal stack of `ev_ui::run` around a [`Desk`].
//!
//! macOS only. Everything the window decides is in `app`; this module
//! opens it in the `shell` and writes screenshots.

use std::io::BufWriter;
use std::path::Path;
use std::time::Duration;

use ev_host::{FrameTime, Time, WindowOptions};
use ev_ui::Capture;

use crate::app::Setup;
use crate::meter::{Script, Sink};

/// The window's size at start, in logical pixels.
pub const SIZE: (f32, f32) = (1400.0, 900.0);

const DEFAULT_LEAD: Duration = Duration::from_millis(3);

/// On a 60 Hz Mac, shaping new rows and waiting for a drawable can use up
/// the normal lead and cost a refresh. Keep it steady across short gaps in
/// wheel input: each change resets the host's presentation feedback.
pub(crate) fn frame_lead(frame: FrameTime, last_scroll: Option<Time>) -> Duration {
    if frame.interval >= 15_000_000
        && last_scroll.is_some_and(|at| frame.now.since(at) < Duration::from_millis(100))
    {
        Duration::from_millis(10)
    } else {
        DEFAULT_LEAD
    }
}

#[test]
fn transcript_lead_spans_short_scroll_gaps_and_expires_without_a_timer() {
    let at = Time::from_nanos(1_000_000_000);
    let frame = |ms, interval| {
        let now = at + Duration::from_millis(ms);
        FrameTime::new(now, now + Duration::from_nanos(interval), interval)
    };
    for interval in [16_666_666, 16_666_667, 20_000_000] {
        assert_eq!(frame_lead(frame(0, interval), None), DEFAULT_LEAD);
        for ms in [0, 17, 50, 99] {
            assert_eq!(
                frame_lead(frame(ms, interval), Some(at)),
                Duration::from_millis(10)
            );
        }
        assert_eq!(frame_lead(frame(100, interval), Some(at)), DEFAULT_LEAD);
    }
    for interval in [0, 8_333_333, 8_333_334, 13_333_333] {
        assert_eq!(frame_lead(frame(0, interval), Some(at)), DEFAULT_LEAD);
    }
}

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
        frame_lead: Some(DEFAULT_LEAD),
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
