//! Experimental SDL/X11 Desk preview.

use std::sync::{Arc, OnceLock};

use ev_draw::arena::{Arena, DEFAULT_BLOCK_CAPACITY};
use ev_draw::atlas::Atlas;
use ev_draw::image::ImageStore;
use ev_draw::linux_egl::{GraphicsConfig, GraphicsWorker, RetainedBlocks};
use ev_draw::text::{LinuxShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Event, Host, Script, Waker, WindowId, WindowOptions};
use ev_ui::{Context, Driver, Theme, surface::Pool};

mod live;
mod presenter;
#[cfg(feature = "probe")]
mod probe;

#[cfg(feature = "probe")]
pub use {live::key_input, probe::NativeWindow};

/// Opens the experimental Linux window and runs until it closes.
pub fn preview(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::FileTypeExt;
    use std::path::PathBuf;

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
    // SAFETY: the preview is dispatched at process entry, before any SDL or Xlib use.
    #[allow(unsafe_code)]
    let (mut script, window) = unsafe {
        open((1120, 760), images, |cx| {
            let desk = crate::app::Desk::new(cx, setup);
            let theme = desk.theme();
            (desk, theme)
        })
    }?;
    live::run(&mut script, window)?;
    Ok(())
}

/// Opens the native window and starts `app` in it.
///
/// # Safety
/// As for `GraphicsWorker::start_x11_with_title`. Call on the process's
/// initial thread, before any SDL video or Xlib use. Nothing else in the
/// process may use them while the window is open.
#[allow(unsafe_code)]
unsafe fn open<A: ev_ui::App>(
    (width, height): (u16, u16),
    images: ImageStore,
    app: impl FnOnce(&Context) -> (A, Theme),
) -> Result<(live::PreviewScript<A>, WindowId), Box<dyn std::error::Error>> {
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
    // SAFETY: the caller is on the initial thread and is the only user of SDL
    // video and Xlib.
    let mut graphics = unsafe { GraphicsWorker::start_x11_with_title(graphics, c"ev", notify) }
        .map_err(std::io::Error::other)?;
    let signal = graphics.native_events().map_err(std::io::Error::other)?;
    let backend = presenter::Preview::new(graphics);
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
        let (app, theme) = app(&cx);
        Driver::new(
            app,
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
    let wake = script.host().waker();
    script.handler_mut().enable_x11_paste(wake)?;
    let window = script.windows()[0];
    script.send(window, Event::Resized { size, scale: 1.0 });
    script.set_appearance(Appearance::Dark);
    Ok((script, window))
}
