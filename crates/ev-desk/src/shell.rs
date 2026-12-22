//! The windows of the viewer: the main one, and the panel under the menu bar
//! item, which is made the first time it is asked for. Each has a driver and
//! a [`Desk`] of its own over one source; this hands each its events, and
//! carries what the panel asks for to the main one.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use ev_dictation::{Place, mouse_down};
use ev_host::{Appearance, Command, Event, Handler, Host, Time, WindowId, WindowOptions};
use ev_ui::{Driver, MetalPresenter, WindowConfig};
use objc2::MainThreadMarker;

use crate::app::{Desk, Setup};
use crate::meter::{Script, Sink};
use crate::panel::{self, Act};
use crate::theme::make_theme;

/// The timer that looks whether a click elsewhere has ended.
const LEAVE: u64 = u64::from_be_bytes(*b"ev-leave");
const LOOK: Duration = Duration::from_millis(40);
/// The click on the item that closes the panel first takes the keyboard from
/// it. This soon after, it is the same click.
const SAME_CLICK: Duration = Duration::from_millis(400);
const TITLE: &str = "ev assistant panel";

struct Pane {
    window: WindowId,
    driver: Driver<Desk, MetalPresenter>,
    native: ev_dictation::Panel,
    /// Another window has the keyboard, and for how many looks in a row no
    /// button was down.
    leaving: Option<u8>,
    left: Option<Time>,
}

/// What the panel's [`Desk`] shares with the main one.
struct Shared {
    source: Arc<dyn ev_live::Source>,
    config: ev_live::Config,
    forced: Option<bool>,
}

type Dress = (Setup, Option<Box<dyn Script>>, Option<Sink>);

pub(crate) struct Shell {
    setup: Option<(Dress, WindowOptions)>,
    shared: Shared,
    main: Option<(WindowId, Driver<Desk, MetalPresenter>)>,
    pane: Option<Pane>,
}

fn fonts() -> Vec<&'static [u8]> {
    ev_fonts::all().iter().map(|font| font.data).collect()
}

fn dark(forced: Option<bool>, cx: &ev_ui::Context) -> bool {
    forced.unwrap_or(cx.appearance == Appearance::Dark)
}

impl Shell {
    pub(crate) fn new(
        setup: Setup,
        script: Option<Box<dyn Script>>,
        sink: Option<Sink>,
        options: WindowOptions,
    ) -> Self {
        let shared = Shared {
            source: Arc::clone(&setup.source),
            config: setup.config.clone(),
            forced: setup.forced_dark,
        };
        Self {
            setup: Some(((setup, script, sink), options)),
            shared,
            main: None,
            pane: None,
        }
    }

    fn open_pane(&mut self, host: &mut dyn Host) -> Result<(), String> {
        let mtm = MainThreadMarker::new().ok_or("off the main thread")?;
        let Some((_, main)) = &self.main else {
            return Err("no main window".into());
        };
        let mut setup = Setup::new(Arc::clone(&self.shared.source));
        setup.config = self.shared.config.clone();
        setup.keys = main.app().keys.clone();
        setup.forced_dark = self.shared.forced;
        setup.panel = true;
        let forced = self.shared.forced;
        let config = WindowConfig {
            options: WindowOptions {
                title: TITLE.into(),
                // it is on the screen until its content moves to the panel
                size: (1.0, 1.0),
                min_size: (1.0, 1.0),
                transparent_titlebar: true,
                frame_lead: Some(Duration::from_millis(3)),
                ..WindowOptions::default()
            },
            fonts: fonts(),
            // one conversation, 2 MiB a block
            arena_block_instances: NonZeroU32::new(1 << 16).expect("not zero"),
            ..WindowConfig::default()
        };
        let (window, driver) = config.open(
            host,
            |cx| Desk::new(cx, setup),
            |cx| panel::clear(make_theme(&*cx.shaper, dark(forced, cx))),
        )?;
        let Some(native) = ev_dictation::Panel::adopt(mtm, TITLE, panel::SIZE, panel::MARGIN)
        else {
            host.close_window(window);
            return Err("its window is gone".into());
        };
        self.pane = Some(Pane {
            window,
            driver,
            native,
            leaving: None,
            left: None,
        });
        Ok(())
    }

    fn toggle(&mut self, host: &mut dyn Host, place: &Place) {
        let now = host.now();
        if let Some(pane) = &mut self.pane {
            let same = pane.left.is_some_and(|left| now.since(left) < SAME_CLICK);
            if pane.native.is_shown() || same {
                pane.left = None;
                self.hide(host);
                return;
            }
        } else if let Err(error) = self.open_pane(host) {
            eprintln!("ev-view: the assistant panel cannot open: {error}");
            // the conversation is still one click away
            self.act(host, Act::Run(crate::keys::Action::NewSession));
            return;
        }
        let (Some(pane), Some((_, main))) = (&mut self.pane, &self.main) else {
            return;
        };
        let desk = pane.driver.app_mut();
        desk.keys = main.app().keys.clone();
        desk.panel_shown(true);
        pane.leaving = None;
        pane.native.show(place);
        ev_dictation::highlight(true);
        frame(host, pane.window);
    }

    fn hide(&mut self, host: &mut dyn Host) {
        let Some(pane) = &mut self.pane else { return };
        host.cancel_timer(LEAVE);
        pane.leaving = None;
        if pane.native.is_shown() {
            pane.native.hide();
            pane.driver.app_mut().panel_shown(false);
            ev_dictation::highlight(false);
        }
    }

    /// The keyboard went to another window. That is a click elsewhere, which
    /// hides the panel once it is over: it may be the start of a drag of
    /// files that end here.
    fn look(&mut self, host: &mut dyn Host) {
        let now = host.now();
        let Some(pane) = &mut self.pane else { return };
        let Some(quiet) = &mut pane.leaving else {
            return;
        };
        *quiet = if mouse_down() { 0 } else { *quiet + 1 };
        if pane.native.is_key() {
            pane.leaving = None;
        } else if *quiet > 1 {
            pane.left = Some(now);
            self.hide(host);
        } else {
            host.set_timer(now + LOOK, LEAVE);
        }
    }

    /// Does what the last callback asked for across the windows.
    fn settle(&mut self, host: &mut dyn Host) {
        let place = self
            .main
            .as_mut()
            .and_then(|(_, main)| main.app_mut().take_panel_place());
        if let Some(place) = place {
            self.toggle(host, &place);
        }
        let Some(pane) = &mut self.pane else { return };
        for act in pane.driver.app_mut().panel_acts() {
            self.act(host, act);
        }
    }

    fn act(&mut self, host: &mut dyn Host, act: Act) {
        match act {
            Act::Hide => return self.hide(host),
            Act::Menu => return ev_dictation::open_menu_soon(),
            Act::Seen(..) => {}
            _ => self.hide(host),
        }
        if let Some((window, main)) = &mut self.main {
            main.app_mut().panel_act(act);
            frame(host, *window);
        }
    }

    /// The pane, when `window` is its own.
    fn pane_of(&mut self, window: WindowId) -> Option<&mut Pane> {
        self.pane.as_mut().filter(|pane| pane.window == window)
    }
}

fn frame(host: &mut dyn Host, window: WindowId) {
    if let Some(window) = host.window(window) {
        window.request_frame();
    }
}

impl Handler for Shell {
    fn start(&mut self, host: &mut dyn Host) {
        let Some(((setup, script, sink), options)) = self.setup.take() else {
            return;
        };
        let forced = self.shared.forced;
        // the shaper registers the faces before the desk or the theme asks
        // for a font
        let config = WindowConfig {
            options,
            fonts: fonts(),
            ..WindowConfig::default()
        };
        let opened = config.open(
            host,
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
            move |cx| make_theme(&*cx.shaper, dark(forced, cx)),
        );
        match opened {
            Ok(main) => self.main = Some(main),
            Err(error) => {
                eprintln!("ev-view: cannot start: {error}");
                std::process::exit(1);
            }
        }
    }

    fn event(&mut self, host: &mut dyn Host, window: WindowId, event: Event) {
        if let Some(pane) = self.pane_of(window) {
            match &event {
                Event::Focus(true) => pane.leaving = None,
                Event::Focus(false) if pane.native.is_shown() => {
                    pane.leaving = Some(0);
                    host.set_timer(host.now() + LOOK, LEAVE);
                }
                Event::FilesDropped { .. } => pane.native.take_keyboard(),
                // a driver quits when nobody takes this
                Event::CloseRequested => return self.hide(host),
                _ => {}
            }
            pane.driver.event(host, window, event);
        } else if let Some((_, main)) = &mut self.main {
            main.event(host, window, event);
        }
        self.settle(host);
    }

    fn wake(&mut self, host: &mut dyn Host) {
        if let Some((_, main)) = &mut self.main {
            main.wake(host);
        }
        if let Some(pane) = &mut self.pane {
            pane.driver.wake(host);
        }
        self.settle(host);
    }

    fn command(&mut self, host: &mut dyn Host, command: Command) {
        if command == Command::Timer(LEAVE) {
            return self.look(host);
        }
        let pane = self.pane.as_mut().filter(|pane| match command {
            Command::Timer(token) => token == pane.driver.frame_timer(),
            Command::Menu(_) => pane.native.is_key(),
            _ => false,
        });
        if let Some(pane) = pane {
            pane.driver.command(host, command);
        } else if let Some((_, main)) = &mut self.main {
            main.command(host, command);
        }
        self.settle(host);
    }
}
