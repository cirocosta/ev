//! The editor and the preview in a real window. Run it with
//!
//! ```sh
//! cargo run --release -p ev-edit --example edit_demo
//! cargo run --release -p ev-edit --example edit_demo -- --auto --screenshot /tmp/ev-edit
//! cargo run --release -p ev-edit --example edit_demo -- path/to/file.rs
//! ```
//!
//! The left pane edits a file (this repository's `transcript.rs` unless a
//! path is given), the right pane previews the same text read-only. `--auto`
//! runs scripted phases (typing, selecting, find, undo, VISUAL BLOCK,
//! scrolling a 100,000-line file, a file with a 1 MiB line) by feeding input
//! events to the editor, and prints a report per phase; with `--screenshot DIR`
//! it writes PNGs of the window into `DIR` and nowhere else.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]

#[cfg(target_os = "macos")]
mod auto;
#[cfg(target_os = "macos")]
mod demo;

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
    let path = args
        .iter()
        .enumerate()
        .find(|(i, a)| !a.starts_with("--") && (*i == 0 || args[*i - 1] != "--screenshot"))
        .map_or_else(
            || {
                std::path::PathBuf::from(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../ev-protocol/src/transcript.rs"
                ))
            },
            |(_, a)| std::path::PathBuf::from(a),
        );
    if let Some(dir) = &shots
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        eprintln!("edit_demo: cannot create {}: {e}", dir.display());
        std::process::exit(2);
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("edit_demo: cannot read {}: {e}", path.display());
            std::process::exit(2);
        }
    };
    let options = WindowOptions {
        title: "ev-edit demo".into(),
        size: (1500.0, 900.0),
        ..WindowOptions::default()
    };
    let screenshots = shots.is_some();
    ev_ui::run(
        move |cx| {
            let mut app = demo::Demo::new(cx, &path.to_string_lossy(), &text);
            if auto {
                app.set_script(auto::Auto::new(screenshots));
            }
            if let Some(dir) = shots {
                app.set_sink(Box::new(move |tag, capture| {
                    let name = auto::shot_name(tag);
                    if let Err(e) = write_png(&dir, name, capture) {
                        eprintln!("edit_demo: cannot write {name}: {e}");
                    }
                }));
            }
            app
        },
        options,
        |cx| demo::make_theme(cx, cx.appearance == ev_host::Appearance::Dark),
    )
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("the demo needs macOS");
}
