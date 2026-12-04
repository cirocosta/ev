//! Experimental SDL/X11 Desk preview.

mod live;
mod presenter;
#[cfg(feature = "linux-capture")]
mod profile_capture;

/// Opens the experimental Linux window and runs until it closes.
// keep window setup and graphics worker ownership together.
#[allow(clippy::too_many_lines)]
pub fn preview(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::FileTypeExt;
    use std::path::PathBuf;
    use std::sync::{Arc, OnceLock};

    use ev_draw::arena::{Arena, DEFAULT_BLOCK_CAPACITY};
    use ev_draw::atlas::Atlas;
    use ev_draw::image::ImageStore;
    use ev_draw::linux_egl::{GraphicsConfig, GraphicsWorker, RetainedBlocks};
    use ev_draw::text::{LinuxShaper, ShapeCache, Shaper};
    use ev_host::{Appearance, Event, Script, Waker, WindowOptions};
    use ev_ui::{Context, Driver, surface::Pool};

    #[cfg(feature = "linux-capture")]
    if let [flag, scenario, out] = args
        && flag == "--profile-capture"
    {
        return profile_capture::run(scenario, std::path::Path::new(out));
    }

    let socket = match args {
        [] => None,
        [mode] if mode == "--demo" => None,
        [flag, path] if flag == "--socket" => {
            let path = PathBuf::from(path);
            if !path.is_absolute() || !path.metadata().is_ok_and(|m| m.file_type().is_socket()) {
                return Err("--socket must name an existing absolute Unix socket".into());
            }
            Some(path)
        }
        _ => return Err("usage: ev-view --linux-preview [--demo | --socket ABSOLUTE_PATH]".into()),
    };

    let mut setup = if let Some(socket) = socket {
        let config = ev_live::ClientConfig::default().socket(socket);
        let client = config.client_id.clone();
        let terminals = ev_live::ClientTerminals::new(&config);
        let mut setup = crate::app::Setup::new(Arc::new(ev_live::ClientSource::new(config)));
        setup.config.client = client.into();
        setup.terminals = Some(Arc::new(terminals));
        setup
    } else {
        let (setup, firehose) = crate::showcase::setup(
            ev_live::Params {
                sessions: 1,
                replay_events: 1_000,
                summary_changes_per_sec: 0.0,
                events_per_sec: 0.0,
                ..ev_live::Params::default()
            },
            1,
        );
        firehose.pause_live();
        setup
    };

    let images = ImageStore::new();
    setup.images = Some(images.clone());
    let (width, height) = (1120_u16, 760_u16);
    let size = (f32::from(width), f32::from(height));
    let blocks = Arc::new(RetainedBlocks::default());
    let arena = Arena::new(blocks.clone(), DEFAULT_BLOCK_CAPACITY);
    let atlas = Atlas::default();
    let wake = Arc::new(OnceLock::<Waker>::new());
    let graphics = GraphicsConfig {
        blocks,
        arena: arena.clone(),
        atlas: atlas.clone(),
        pixel_size: (i32::from(width), i32::from(height)),
        images,
    };
    let notify = {
        let wake = wake.clone();
        move || {
            if let Some(wake) = wake.get() {
                wake.wake();
            }
        }
    };
    // SAFETY: the preview is dispatched at process entry, before any SDL or Xlib use.
    #[allow(unsafe_code)]
    let graphics = unsafe { GraphicsWorker::start_x11_with_title(graphics, c"ev", notify) }
        .map_err(std::io::Error::other)?;
    let mut backend = presenter::Preview::new(graphics);
    let signal = backend
        .graphics
        .native_events()
        .map_err(std::io::Error::other)?;
    let shaper: Arc<dyn Shaper> = Arc::new(LinuxShaper::new());
    let mut script = Script::with_wake_signal(Arc::new(move || signal.signal()), |waker| {
        let _ = wake.set(waker.clone());
        let prepare_wake = waker.clone();
        let pool = Pool::new(
            2,
            shaper.clone(),
            atlas.clone(),
            arena.clone(),
            Arc::new(move || prepare_wake.wake()),
        );
        let cx = Context {
            shaper: shaper.clone(),
            shapes: Arc::new(ShapeCache::new(1 << 22)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool: Arc::new(pool),
            scale: 1.0,
            appearance: Appearance::Dark,
            waker,
        };
        let desk = crate::app::Desk::new(&cx, setup);
        let theme = desk.theme();
        Driver::new(
            desk,
            backend,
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
    script.set_appearance(Appearance::Dark);
    live::run(&mut script, window)?;
    Ok(())
}
