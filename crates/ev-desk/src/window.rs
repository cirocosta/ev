//! The Desk window on the Metal backend of `ev_ui`.
//!
//! macOS only. Opens the window, writes screenshots, and adjusts the
//! frame lead while a visible transcript or session scrolls on a slower
//! display.

use std::io::BufWriter;
use std::path::Path;
use std::time::Duration;

use ev_host::{Event, FrameTime, PointerKind, WindowOptions};
use ev_ui::Capture;

use crate::app::{Desk, Setup};
use crate::meter::{Script, Sink};

/// The window's size at start, in logical pixels.
pub const SIZE: (f32, f32) = (1400.0, 900.0);

const DEFAULT_LEAD: Duration = Duration::from_millis(3);

const SCROLL_LEAD: Duration = Duration::from_millis(6);
const SLOW_REFRESH_NS: u64 = 15_000_000;
const SCROLL_GRACE: Duration = Duration::from_millis(100);

impl Desk {
    /// Leaves enough time for the drawable at 60 Hz and keeps the lead
    /// steady across short gaps so presentation feedback isn't reset. A
    /// feed needs it too: a code, SVG or Mermaid header in view asks for a
    /// frame after each scrolled one, which keeps the display link running
    /// and has the lead, not the whole refresh, bound the frame.
    pub(crate) fn frame_lead(&self) -> Duration {
        if self.workbench.last_scroll.is_some() {
            SCROLL_LEAD
        } else {
            DEFAULT_LEAD
        }
    }

    /// Ends the scroll lead when the grace period, cadence, or visibility changes.
    pub(crate) fn expire_scroll(&mut self, frame: FrameTime) {
        if let Some((resource, at)) = self.workbench.last_scroll
            && (frame.interval < SLOW_REFRESH_NS
                || frame.now.since(at) >= SCROLL_GRACE
                || !self.resource_visible(resource))
        {
            self.workbench.last_scroll = None;
        }
    }

    /// Resets the lead before input requests a frame. An already armed
    /// latch still belongs to the preceding scroll.
    pub(crate) fn interrupt_scroll(&mut self, cx: &mut ev_ui::EventCx, event: &Event) {
        let interrupt = matches!(event, Event::Key(_) | Event::Text(..) | Event::Focus(false))
            || matches!(event, Event::Pointer(p) if p.kind == PointerKind::Down);
        if interrupt {
            self.workbench.list_wheels.interrupt();
            self.workbench.feed_wheels.interrupt();
        }
        if let Some((_, at)) = self.workbench.last_scroll
            && (interrupt || cx.now().since(at) >= SCROLL_GRACE)
        {
            self.workbench.last_scroll = None;
            if let Some(window) = cx.native_window() {
                window.set_frame_lead(Some(DEFAULT_LEAD));
            }
        }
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
    let forced = setup.forced_dark;
    let config = ev_ui::WindowConfig {
        options: options(),
        fonts: ev_fonts::all().iter().map(|font| font.data).collect(),
        ..ev_ui::WindowConfig::default()
    };
    let result = config.run(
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
        move |cx| {
            let dark = forced.unwrap_or(cx.appearance == ev_host::Appearance::Dark);
            crate::theme::make_theme(&*cx.shaper, dark)
        },
    );
    if let Err(error) = result {
        eprintln!("ev-view: cannot start: {error}");
        std::process::exit(1);
    }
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
