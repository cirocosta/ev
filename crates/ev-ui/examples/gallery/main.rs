//! The gallery: the first real window of the ev-desk stack, with synthetic
//! content and real fonts. Run it with
//!
//! ```sh
//! cargo run --release -p ev-ui --example gallery
//! cargo run --release -p ev-ui --example gallery -- --auto --screenshot /tmp/ev-gallery
//! ```
//!
//! `--auto` runs scripted phases and prints a report, with no human; with
//! `--screenshot DIR` it also writes PNG files of the window's content at
//! a few moments of the run into `DIR` (and nowhere else).

// demo arithmetic on small counts and pixel values; rows are synthetic
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::unreadable_literal,
    clippy::too_many_lines
)]

#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod auto;
#[cfg(target_os = "macos")]
mod content;
#[cfg(target_os = "macos")]
mod rows;

#[cfg(target_os = "macos")]
use ev_gauge::alloc::Counting;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: Counting = Counting;

#[cfg(target_os = "macos")]
fn write_png(dir: &std::path::Path, name: &str, capture: &ev_ui::Capture) -> std::io::Result<()> {
    use std::io::BufWriter;
    let file = std::fs::File::create(dir.join(format!("{name}.png")))?;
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

#[cfg(target_os = "macos")]
fn main() {
    use ev_host::WindowOptions;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let auto = args.iter().any(|a| a == "--auto");
    let shots = args
        .iter()
        .position(|a| a == "--screenshot")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from);
    if let Some(dir) = &shots
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        eprintln!("gallery: cannot create {}: {e}", dir.display());
        std::process::exit(2);
    }
    let options = WindowOptions {
        title: "ev-ui gallery".into(),
        size: (1400.0, 900.0),
        // latch input 3 ms before the refresh: fresh input, and our frames
        // take far less (measured on the M4 Pro at 120 Hz by ev-host)
        frame_lead: Some(std::time::Duration::from_millis(3)),
        ..WindowOptions::default()
    };
    let screenshots = shots.is_some();
    ev_ui::run(
        move |cx| {
            let mut gallery = app::Gallery::new(cx);
            if auto {
                gallery.set_script(Box::new(auto::Auto::new(screenshots)));
            }
            if let Some(dir) = shots {
                gallery.set_sink(Box::new(move |tag, capture| {
                    let name = auto::shot_name(tag);
                    if let Err(e) = write_png(&dir, name, capture) {
                        eprintln!("gallery: cannot write {name}: {e}");
                    }
                }));
            }
            gallery
        },
        options,
        |cx| app::make_theme(cx, cx.appearance == ev_host::Appearance::Dark),
    )
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("the gallery needs macOS");
}
