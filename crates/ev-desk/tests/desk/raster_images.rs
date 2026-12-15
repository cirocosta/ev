//! The store joined to real pixels from `ev-raster`: decoding off-thread,
//! diagram tiles that load only near the view, a re-rastered SVG that keeps
//! its old picture until the new one is ready, and failures as states.

// fixture arithmetic on small counts
#![allow(clippy::cast_precision_loss)]

use std::fmt::Write as _;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::color::{Palette, Rgba};
use ev_draw::frame::{Frame, Slot};
use ev_draw::geom::{Point, Rect, Scale, Size};
use ev_draw::image::{
    ImageKey, ImageState, ImageStore, ImageStyle, Pixels, Placed, place_image_with,
};
use ev_draw::render::{Drawn, NullRenderer, Renderer};
use ev_raster::{Raster, decode, diagram, svg};

const WAIT: Duration = Duration::from_secs(20);

fn pixels(raster: Raster) -> Result<Pixels, String> {
    if raster.premultiplied {
        Pixels::from_premultiplied(raster.width, raster.height, raster.rgba)
    } else {
        Pixels::from_straight(raster.width, raster.height, raster.rgba)
    }
}

struct Rig {
    arena: Arena,
    renderer: NullRenderer,
    frame: Frame,
    store: ImageStore,
}

fn rig() -> Rig {
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap.clone(), 1 << 12);
    let store = ImageStore::new();
    let renderer =
        NullRenderer::new(arena.clone(), heap, Atlas::default()).with_images(store.clone());
    Rig {
        arena,
        renderer,
        frame: Frame::new(),
        store,
    }
}

impl Rig {
    fn render(&mut self, chunk: &Chunk, at: Point) -> ev_draw::render::RenderStats {
        self.frame
            .begin(Size::new(400.0, 600.0), Scale(1.0), Rgba::hex(0xffff_ffff));
        let clip = Rect::new(0.0, 0.0, 400.0, 600.0);
        let slot = self.frame.slot(Slot::new(at, clip, 1.0));
        self.frame.draw(chunk, slot);
        self.renderer.render(&self.frame, &Palette::default())
    }
}

/// A PNG of `width` by `height` with a gradient, made with the plain
/// encoder, so the test holds no binary.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            data.extend([(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8, 255]);
        }
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(Cursor::new(&mut out), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&data)
        .unwrap();
    out
}

#[test]
fn a_big_png_decodes_and_downscales_on_a_worker_never_on_the_caller() {
    let bytes = Arc::new(png(2880, 1800));
    let store = ImageStore::new();
    let key = ImageKey::of(&bytes[..64]);
    let caller: ThreadId = std::thread::current().id();
    let ran_on = Arc::new(parking_lot::Mutex::new(None));
    let started = Instant::now();
    {
        let (bytes, ran_on) = (bytes.clone(), ran_on.clone());
        store.request(key, move |ctx| {
            *ran_on.lock() = Some(std::thread::current().id());
            let raster = decode::decode(
                &bytes,
                &decode::Limits::default(),
                decode::Target::default(),
                |w, h| ctx.set_size(w, h),
            )?;
            pixels(raster)
        });
    }
    let asked = started.elapsed();
    assert!(
        asked < Duration::from_millis(50),
        "request took {asked:?} on the caller"
    );
    assert!(store.wait_idle(WAIT));
    assert_ne!(*ran_on.lock(), Some(caller));
    let ImageState::Ready(image) = store.get(key) else {
        panic!("not ready")
    };
    // 2880x1800 shrinks to 2048 on the long side, at decode time
    assert_eq!(image.size(), (2048, 1280));
    assert_eq!(store.stats().decoded_bytes, 2048 * 1280 * 4);
}

#[test]
fn a_corrupt_file_is_a_failed_state_with_the_product_message() {
    let store = ImageStore::new();
    let key = ImageKey::of(b"corrupt");
    store.request(key, |ctx| {
        decode::decode(
            b"this is not a picture",
            &decode::Limits::default(),
            decode::Target::default(),
            |w, h| ctx.set_size(w, h),
        )
        .and_then(pixels)
    });
    assert!(store.wait_idle(WAIT));
    assert!(matches!(store.get(key), ImageState::Failed(r) if &*r == decode::NOT_AN_IMAGE));
}

#[test]
fn only_the_tiles_near_the_view_are_rasterized_and_drawn() {
    let mut source = String::from("flowchart TD\n");
    for n in 0..120 {
        let _ = writeln!(
            source,
            "    N{n}[\"Step number {n} of the pipeline\"] --> N{}",
            n + 1
        );
    }
    let diagram = Arc::new(diagram::layout(&source).unwrap());
    let colors = diagram::Colors::dark();
    let themed = diagram.themed(colors);
    let grid = diagram.grid(1.0);
    assert!(grid.rows >= 8, "{grid:?}");

    let mut rig = rig();
    let made = Arc::new(AtomicUsize::new(0));
    let base = ImageKey::of(source.as_bytes());
    let mut builder = ChunkBuilder::new();
    let lazy = ImageStyle {
        lazy: true,
        ..ImageStyle::default()
    };
    let mut tiles = Vec::new();
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let (x, y, w, h) = grid.tile(col, row).unwrap();
            let key = base.derive(&[colors.id(), 1, u64::from(col), u64::from(row)]);
            let (themed, made) = (themed.clone(), made.clone());
            rig.store.register(key, Some((w, h)), move |_| {
                made.fetch_add(1, Ordering::SeqCst);
                pixels(themed.tile(1.0, col, row)?)
            });
            let rect = Rect::new(x as f32, y as f32, w as f32, h as f32);
            let placed = place_image_with(&mut builder, rect, key, &rig.store, &lazy);
            assert_eq!(
                placed,
                Placed::Pending { reprepare: false },
                "a known size needs no new prepare"
            );
            tiles.push(rect);
        }
    }
    let chunk = builder.finish(Size::new(grid.width as f32, grid.height as f32), &rig.arena);
    assert_eq!(chunk.images().len(), tiles.len());

    // scrolled 2000 points down a 600 point window: the view is y 2000..2600 of the diagram
    let at = Point::new(0.0, -2000.0);
    rig.render(&chunk, at);
    assert!(rig.store.wait_idle(WAIT));
    let stats = rig.render(&chunk, at);
    let near = |r: &Rect| r.y + at.y < 600.0 + 256.0 && r.y + r.h + at.y > -256.0;
    let visible = |r: &Rect| r.y + at.y < 600.0 && r.y + r.h + at.y > 0.0;
    let expected_made = tiles.iter().filter(|r| near(r)).count();
    let expected_drawn = tiles.iter().filter(|r| visible(r)).count();
    assert_eq!(
        made.load(Ordering::SeqCst),
        expected_made,
        "rasterized only near the view"
    );
    assert!(expected_made < tiles.len() / 2);
    assert_eq!(stats.images as usize, expected_drawn);
    // the tiles that drew sit in paint order with their own rectangles
    let drawn = rig.renderer.resolved_all();
    assert_eq!(
        drawn
            .iter()
            .filter(|d| matches!(d, Drawn::Image(..)))
            .count(),
        expected_drawn
    );

    // scrolling on finds the next tiles ready, and still never makes the far ones
    let at = Point::new(0.0, -2600.0);
    rig.render(&chunk, at);
    assert!(rig.store.wait_idle(WAIT));
    assert!(made.load(Ordering::SeqCst) < tiles.len());
}

#[test]
fn a_new_svg_scale_keeps_showing_the_old_raster_until_it_is_ready() {
    let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect width="50" height="50" fill="#ff0000"/><rect x="50" width="50" height="50" fill="#0000ff"/></svg>"##;
    let prepared = Arc::new(svg::prepare(source).unwrap());
    let key_at = |size: (u32, u32)| ImageKey::of(source.as_bytes()).derive(&[u64::from(size.0)]);
    let mut rig = rig();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let gate_rx = Arc::new(parking_lot::Mutex::new(gate_rx));

    let small = svg::raster_size((100.0, 50.0), 1.0, prepared.limit());
    let large = svg::raster_size((100.0, 50.0), 2.0, prepared.limit());
    assert_ne!(small, large);
    let load = |size: (u32, u32), wait: bool| {
        let (prepared, gate) = (prepared.clone(), gate_rx.clone());
        move |_: &ev_draw::image::LoadCtx<'_>| {
            if wait {
                gate.lock().recv().ok();
            }
            pixels(prepared.render(size.0, size.1)?)
        }
    };
    rig.store.request(key_at(small), load(small, false));
    assert!(rig.store.wait_idle(WAIT));

    // the window moved to a 2x display: the large raster is wanted, and is slow
    rig.store.request(key_at(large), load(large, true));
    let style = ImageStyle {
        fallback: key_at(small),
        ..ImageStyle::default()
    };
    let mut builder = ChunkBuilder::new();
    let rect = Rect::new(0.0, 0.0, 100.0, 50.0);
    place_image_with(&mut builder, rect, key_at(large), &rig.store, &style);
    let chunk = builder.finish(Size::new(100.0, 50.0), &rig.arena);
    rig.render(&chunk, Point::default());
    let first = rig.renderer.resolved_all();
    assert!(
        matches!(first.last(), Some(Drawn::Image(_, _, k)) if *k == key_at(small)),
        "the old one shows"
    );
    gate_tx.send(()).unwrap();
    assert!(rig.store.wait_idle(WAIT));
    rig.render(&chunk, Point::default());
    let second = rig.renderer.resolved_all();
    assert!(
        matches!(second.last(), Some(Drawn::Image(_, _, k)) if *k == key_at(large)),
        "then the new one"
    );
    let ImageState::Ready(image) = rig.store.get(key_at(large)) else {
        panic!()
    };
    assert_eq!(image.size(), large);
}

#[test]
fn a_refused_svg_and_a_bad_diagram_are_failed_states_with_reasons() {
    let store = ImageStore::new();
    let (bad_svg, bad_diagram) = (ImageKey::of(b"bad-svg"), ImageKey::of(b"bad-diagram"));
    store.request(bad_svg, |_| {
        let svg = svg::prepare(r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><script>alert(1)</script></svg>"#)?;
        pixels(svg.render(10, 10)?)
    });
    store.request(bad_diagram, |_| {
        let diagram = diagram::layout("flowchart LR\n  A --> B\n  A ??? B\n")?;
        let themed = Arc::new(diagram).themed(diagram::Colors::dark());
        pixels(themed.tile(1.0, 0, 0)?)
    });
    assert!(store.wait_idle(WAIT));
    let ImageState::Failed(reason) = store.get(bad_svg) else {
        panic!()
    };
    assert!(reason.contains("script"), "{reason}");
    let ImageState::Failed(reason) = store.get(bad_diagram) else {
        panic!()
    };
    assert!(reason.starts_with("line 3:"), "{reason}");
}
