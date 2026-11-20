//! Offscreen diagnostic: real Desk Controls and Composers on Linux.

#[cfg(target_os = "linux")]
mod packet;
#[cfg(target_os = "linux")]
mod raster;

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use ev_desk::app::Desk;
    use ev_desk::chrome::gallery::Section;
    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::atlas::Atlas;
    use ev_draw::text::{LinuxShaper, ShapeCache, Shaper};
    use ev_host::{Appearance, Event, Script, WindowOptions};
    use ev_ui::{Context, Driver, surface::Pool};
    use std::sync::Arc;

    let args: Vec<_> = std::env::args().skip(1).collect();
    let [path, section, theme, width] = args.as_slice() else {
        return Err("usage: linux_capture OUT.png controls|composers light|dark WIDTH".into());
    };
    let section = match section.as_str() {
        "controls" => Section::Buttons,
        "composers" => Section::Composers,
        _ => return Err("expected controls or composers".into()),
    };
    let (dark, appearance) = match theme.as_str() {
        "light" => (false, Appearance::Light),
        "dark" => (true, Appearance::Dark),
        _ => return Err("expected light or dark".into()),
    };
    let replay = std::env::var_os("EV_LINUX_GL_PACKET");
    let width: u16 = width.parse()?;
    if !(420..=1600).contains(&width) {
        return Err("capture width must be 420..=1600 points".into());
    }

    let blocks = Arc::new(HeapBlocks::new());
    let arena = Arena::new(blocks.clone(), 1 << 18);
    let atlas = Atlas::default();
    let shaper: Arc<dyn Shaper> = Arc::new(LinuxShaper::new());
    let pool = Arc::new(Pool::inline(shaper.clone(), atlas.clone(), arena.clone()));
    let (mut setup, _firehose) = ev_desk::showcase::setup(
        ev_live::Params {
            sessions: 0,
            summary_changes_per_sec: 0.0,
            events_per_sec: 0.0,
            ..ev_live::Params::default()
        },
        0,
    );
    setup.gallery = Some(section);
    setup.forced_dark = Some(dark);
    let size = (f32::from(width), 800.0);
    let mut script = Script::with_waker(|waker| {
        let cx = Context {
            shaper: shaper.clone(),
            shapes: Arc::new(ShapeCache::new(1 << 22)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool,
            scale: 1.0,
            appearance,
            waker,
        };
        let desk = Desk::new(&cx, setup);
        let theme = desk.theme();
        Driver::new(
            desk,
            raster::Raster::new(blocks, atlas.clone(), replay.is_some()),
            shaper,
            atlas,
            arena,
            WindowOptions {
                size,
                ..WindowOptions::default()
            },
            theme,
        )
    });
    let window = script.windows()[0];
    script.send(window, Event::Resized { size, scale: 1.0 });
    script.set_appearance(appearance);
    for _ in 0..16 {
        script.wake_pending();
        if !script.frame(window) {
            break;
        }
    }
    let handler = script.handler();
    assert!(
        handler
            .geometry()
            .iter()
            .any(|n| n.label() == "Synthetic component states")
    );
    let image = handler.presenter();
    assert_eq!((image.width, image.height), (usize::from(width), 800));
    assert!(
        image
            .pixels
            .chunks_exact(4)
            .any(|p| p != &image.pixels[..4]),
        "nonuniform screenshot"
    );
    let mut encoder = png::Encoder::new(
        std::fs::File::create(path)?,
        u32::try_from(image.width)?,
        u32::try_from(image.height)?,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&image.pixels)?;
    if let Some(replay) = replay {
        image.export(std::io::BufWriter::new(std::fs::File::create(replay)?))?;
    }
    std::fs::write(format!("{path}.json"), handler.layout_json())?;
    println!(
        "actual Desk gallery, {}×{} offscreen; {} non-atlas images and {} segments omitted; no display timing",
        image.width, image.height, image.images_omitted, image.segments_omitted
    );
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This diagnostic example runs on Linux only.");
    std::process::exit(2);
}
