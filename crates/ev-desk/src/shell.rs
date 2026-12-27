//! The windows of the viewer: the main one, and the panel under the menu bar
//! item, which is made the first time it is asked for. Each has a driver and
//! a [`Desk`] of its own over one source; this hands each its events, and
//! carries what the panel asks for to the main one.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use ev_dictation::mouse_down;
use ev_host::{
    Appearance, Command, Event, Handler, Host, Pointer, PointerKind, WindowId, WindowOptions,
};
use ev_ui::{Driver, MetalPresenter, WindowConfig};
use objc2::MainThreadMarker;

use crate::app::{Desk, Setup};
use crate::meter::{Script, Sink};
use crate::panel::{self, Act};
use crate::theme::make_theme;
use crate::voice_menu::PanelRequest;

/// The timer that looks whether a click elsewhere has ended.
const LEAVE: u64 = u64::from_be_bytes(*b"ev-leave");
const LOOK: Duration = Duration::from_millis(40);
const TITLE: &str = "ev assistant panel";

struct Pane {
    window: WindowId,
    driver: Driver<Desk, MetalPresenter>,
    native: ev_dictation::Panel,
    /// Another window has the keyboard, and for how many looks in a row no
    /// button was down.
    leaving: Option<u8>,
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
        });
        Ok(())
    }

    fn show_panel(&mut self, host: &mut dyn Host, request: &PanelRequest) {
        let (place, toggle) = match request {
            PanelRequest::Toggle(place) => (place, true),
            PanelRequest::Show(place) => (place, false),
        };
        if let Some(pane) = &mut self.pane {
            if pane.native.is_shown() {
                if toggle {
                    return self.hide(host);
                }
                host.cancel_timer(LEAVE);
                pane.leaving = None;
                pane.native.take_keyboard();
                return;
            }
        } else if let Err(error) = self.open_pane(host) {
            eprintln!("ev-view: the assistant panel cannot open: {error}");
            // fall back to the same Default conversation, not New Session
            if let Some((window, main)) = &mut self.main {
                main.app_mut().open_local_default_in_window();
                frame(host, *window);
            }
            return;
        }
        let (Some(pane), Some((_, main))) = (&mut self.pane, &mut self.main) else {
            return;
        };
        let (desk, main) = (pane.driver.app_mut(), main.app_mut());
        desk.keys = main.keys.clone();
        desk.set_compact(main.compact());
        desk.keep_questions_with(main);
        // the first time, the panel has no list of the sessions yet
        if let Some(key) = main.own_assistant() {
            panel::move_words(main, desk, &key);
        }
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
            let desk = pane.driver.app_mut();
            desk.panel_shown(false);
            // no event says so when a window goes from under the pointer, and
            // what was pressed would still be lit when it opens again
            let left = Pointer::new(PointerKind::Left, (-1.0, -1.0));
            pane.driver.event(host, pane.window, Event::Pointer(left));
            let desk = pane.driver.app_mut();
            // for the next chapter of the conversation, which it may ask for
            frame(host, pane.window);
            ev_dictation::highlight(false);
            if let Some((window, main)) = &mut self.main {
                let main = main.app_mut();
                main.set_compact(desk.compact());
                // the panel can be on the session before, until it draws
                for key in [desk.panel_session(), main.own_assistant()] {
                    let Some(key) = key else { continue };
                    panel::move_words(desk, main, &key);
                }
                frame(host, *window);
            }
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
            self.hide(host);
        } else {
            host.set_timer(now + LOOK, LEAVE);
        }
    }

    /// Does what the last callback asked for across the windows.
    fn settle(&mut self, host: &mut dyn Host) {
        let request = self
            .main
            .as_mut()
            .and_then(|(_, main)| main.app_mut().take_panel_request());
        if let Some(request) = request {
            self.show_panel(host, &request);
        }
        // only the main window saves what is not sent, and it looks for
        // changes again before it ends
        if self
            .main
            .as_ref()
            .is_some_and(|(_, main)| main.app().quitting())
        {
            self.hide(host);
            if let (Some(pane), Some((_, main))) = (&self.pane, &self.main) {
                panel::save_for_quit(pane.driver.app(), main.app());
            }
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
            Act::Main(..) => self.hide(host),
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
            let frame = match &event {
                Event::Frame(time) => Some(*time),
                _ => None,
            };
            main.event(host, window, event);
            // Use the panes just drawn, including a Transcript in a split.
            if let Some(time) = frame
                && let Some(window) = host.window(window)
            {
                let last = main.app().workbench.last_transcript_scroll;
                window.set_frame_lead(Some(crate::window::frame_lead(time, last)));
            }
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
