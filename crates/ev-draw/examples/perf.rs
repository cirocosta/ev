//! `cargo run --release -p ev-draw --features perf --example perf [args]`.
//! The baseline path comes from `EV_DRAW_BASELINE`.
//!
//! The cases of the crate (`ev_draw::perf::CASES`), and `draw.image.decode`,
//! which needs the codecs of `ev-raster` (a dev-dependency: the library has
//! none) and so lives here.

use std::io::Cursor;
use std::sync::{Arc, OnceLock};

use ev_draw::image::{ImageKey, ImageState, ImageStore, Pixels};
use ev_gauge::alloc::Counting;
use ev_gauge::{Case, Run};
use ev_raster::decode::{self, Limits, Target};

#[global_allocator]
static ALLOC: Counting = Counting;

const WIDTH: u32 = 2880;
const HEIGHT: u32 = 1800;
const DECODES: u64 = 12;

/// A 2880x1800 screenshot-like PNG: flat areas and a gradient, as a
/// retina screenshot has.
fn screenshot() -> &'static Arc<Vec<u8>> {
    static PNG: OnceLock<Arc<Vec<u8>>> = OnceLock::new();
    PNG.get_or_init(|| {
        let mut data = Vec::with_capacity(WIDTH as usize * HEIGHT as usize * 4);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let panel = x > 600 && y > 120 && y < 1600;
                #[allow(clippy::cast_possible_truncation)] // a gradient that wraps
                let (r, g, b) = if panel {
                    (30, 32, 36)
                } else {
                    ((x / 12) as u8, (y / 8) as u8, 180)
                };
                data.extend([r, g, b, 255]);
            }
        }
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(Cursor::new(&mut out), WIDTH, HEIGHT);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut w| w.write_image_data(&data))
            .expect("encodes the fixture");
        Arc::new(out)
    })
}

/// What the measuring thread pays to have a 2880x1800 PNG decoded and
/// downscaled: `request` and the poll a frame makes. The decode itself
/// runs on the store's workers; its time is the `decode_ms` note, and the
/// samples show that none of it touches the measuring thread.
fn decode_case(run: &mut Run) {
    let bytes = screenshot().clone();
    let store = ImageStore::new();
    let request = |n: u64| {
        let key = ImageKey::of(&n.to_le_bytes());
        let bytes = bytes.clone();
        store.request(key, move |ctx| {
            let raster = decode::decode(&bytes, &Limits::default(), Target::default(), |w, h| {
                ctx.set_size(w, h);
            })?;
            Pixels::from_straight(raster.width, raster.height, raster.rgba)
        });
        key
    };
    // starts the workers outside the samples
    request(1_000);
    store.wait_idle(std::time::Duration::from_secs(60));
    let before = store.stats();
    for n in 0..DECODES {
        let key = run.sample(|| {
            let key = request(n);
            // a frame that polls while the image is pending
            let _ = std::hint::black_box(store.get(key));
            key
        });
        store.wait_idle(std::time::Duration::from_secs(60));
        assert!(matches!(store.get(key), ImageState::Ready(_)), "decoded");
    }
    let after = store.stats();
    let loads = (after.loads - before.loads).max(1);
    #[allow(clippy::cast_precision_loss)]
    let decode_ms = after
        .load_time
        .saturating_sub(before.load_time)
        .as_secs_f64()
        * 1e3
        / loads as f64;
    run.note("decode_ms", decode_ms);
    run.note("pixels", f64::from(2048 * 1280));
}

fn main() {
    let path =
        std::env::var("EV_DRAW_BASELINE").unwrap_or_else(|_| "/tmp/ev-draw-baseline.json".into());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cases: Vec<Case> = ev_draw::perf::CASES
        .iter()
        .map(|c| {
            let case = Case::new(
                c.name,
                u64::try_from(c.budget.as_micros()).unwrap_or(u64::MAX),
                c.run,
            );
            if c.zero_alloc {
                case.zero_alloc()
            } else {
                case
            }
        })
        .collect();
    cases.push(Case::new("draw.image.decode", 100, decode_case));
    std::process::exit(i32::from(ev_gauge::main(
        &cases,
        std::path::Path::new(&path),
        &args,
    )));
}
