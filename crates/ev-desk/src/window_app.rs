//! One instance owns the main Desk and all local editor windows for its state.

use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use ev_host::{Command, Event, Handler, Host, WindowId};
use ev_ui::{Driver, MetalPresenter};

use crate::app::{Desk, Setup};
use crate::cli::Launch;
use crate::instance::{Owner, Request};
use crate::keys::Action;
use crate::local::{Kind, Open};
use crate::paths::Env;

type Window = Driver<Desk, MetalPresenter>;
const HANDOFF_BATCH: usize = 32;

pub(crate) fn run(owner: Owner, env: Env, launch: Launch) -> u8 {
    ev_host::mac::run(App {
        owner,
        env,
        first: Some(launch),
        incoming: None,
        held_handoff: None,
        windows: Vec::new(),
        main: None,
        starting_main: None,
        start_agent_root: None,
        front: None,
        quitting: None,
        terminating: false,
        handoffs_paused: false,
    });
    0
}

struct Quit {
    token: Option<u64>,
    waiting: Option<WindowId>,
}

struct App {
    owner: Owner,
    env: Env,
    first: Option<Launch>,
    incoming: Option<Receiver<Request>>,
    held_handoff: Option<Request>,
    windows: Vec<(WindowId, Window)>,
    main: Option<WindowId>,
    starting_main: Option<Receiver<std::io::Result<Setup>>>,
    start_agent_root: Option<String>,
    front: Option<WindowId>,
    quitting: Option<Quit>,
    terminating: bool,
    handoffs_paused: bool,
}

impl App {
    fn add(&mut self, host: &mut dyn Host, setup: Setup, local: Option<&Open>) -> Option<WindowId> {
        let mut options = crate::window::options();
        if let Some(target) = local {
            target.title().clone_into(&mut options.title);
            options.transparent_titlebar = false;
        }
        let fonts: Vec<_> = ev_fonts::all().iter().map(|font| font.data).collect();
        let forced = setup.forced_dark;
        match ev_ui::open_window(
            host,
            &fonts,
            |cx| {
                let mut desk = Desk::new(cx, setup);
                desk.managed_window = true;
                desk
            },
            options,
            |cx| {
                let dark = forced.unwrap_or(cx.appearance == ev_host::Appearance::Dark);
                crate::theme::make_theme(&*cx.shaper, dark)
            },
        ) {
            Ok((id, window)) => {
                self.windows.push((id, window));
                self.focus(host, id);
                Some(id)
            }
            Err(error) => {
                eprintln!("ev: cannot open Desk: {error}");
                None
            }
        }
    }

    fn get(&mut self, id: WindowId) -> Option<&mut Window> {
        self.windows
            .iter_mut()
            .find(|(key, _)| *key == id)
            .map(|(_, window)| window)
    }

    fn mark_front(&mut self, host: &mut dyn Host, id: WindowId) {
        let previous = self.front.replace(id);
        if let Some(previous) = previous.filter(|&previous| previous != id)
            && let Some(window) = self.get(previous)
        {
            window.app_mut().window_active = false;
        }
        if let Some(window) = self.get(id) {
            let desk = window.app_mut();
            if previous != Some(id) || !desk.window_active {
                desk.window_active = true;
                host.set_menus(&desk.menu_items());
            }
        }
    }

    fn focus(&mut self, host: &mut dyn Host, id: WindowId) {
        self.mark_front(host, id);
        host.activate_window(id);
        if let Some(window) = host.window(id) {
            window.request_frame();
        }
    }

    fn local_destination(&self, target: &Open) -> Option<WindowId> {
        if target.new_window {
            return None;
        }
        let locals = self
            .windows
            .iter()
            .filter_map(|(id, window)| Some((*id, window.app(), window.app().local.as_ref()?)));
        if target.kind == Kind::Directory {
            return locals
                .filter(|(_, _, local)| {
                    local.target.kind == Kind::Directory && local.target.path == target.path
                })
                .map(|(id, _, _)| id)
                .max_by_key(|&id| Some(id) == self.front);
        }
        if let Some(id) = locals
            .clone()
            .filter(|(_, desk, _)| desk.has_local_file(&target.path))
            .map(|(id, _, _)| id)
            .max_by_key(|&id| Some(id) == self.front)
        {
            return Some(id);
        }
        let file = Path::new(&target.path);
        locals
            .filter(|(_, _, local)| {
                local.target.kind == Kind::Directory && file.starts_with(local.root.as_ref())
            })
            .max_by_key(|(id, _, local)| {
                (
                    Path::new(local.root.as_ref()).components().count(),
                    Some(*id) == self.front,
                )
            })
            .map(|(id, _, _)| id)
    }

    fn launch(&mut self, host: &mut dyn Host, launch: Launch) {
        if let Launch::Editor(target) = launch {
            if let Some(id) = self.local_destination(&target) {
                if target.kind == Kind::File
                    && let Some(window) = self.get(id)
                {
                    window.app_mut().open_local_file(&target.path);
                }
                self.focus(host, id);
            } else {
                self.add(host, crate::local::setup(&target), Some(&target));
            }
        } else if let Some(id) = self.main {
            if !matches!(launch, Launch::Activate)
                && let Some(window) = self.get(id)
            {
                let desk = window.app();
                desk.inbox
                    .push(crate::wiring::Mail::Request(launch.into()), &desk.cx.waker);
            }
            self.focus(host, id);
        } else if self.starting_main.is_none() {
            let env = self.env.clone();
            let (tx, rx) = mpsc::sync_channel(1);
            let wake = host.waker();
            let thread = std::thread::Builder::new()
                .name("desk workbench restore".into())
                .spawn(move || {
                    let result = std::panic::catch_unwind(|| {
                        crate::entry::real_setup(&env, None, launch, false)
                    })
                    .unwrap_or_else(|_| Err(std::io::Error::other("workbench restore stopped")));
                    let _ = tx.send(result);
                    wake.wake();
                });
            match thread {
                Ok(_) => self.starting_main = Some(rx),
                Err(error) => {
                    self.start_agent_root = None;
                    eprintln!("ev: cannot restore Desk workbench: {error}");
                }
            }
        }
    }

    fn finish_main(&mut self, host: &mut dyn Host) {
        let Some(starting) = &self.starting_main else {
            return;
        };
        let result = match starting.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err(std::io::Error::other("workbench restore stopped"))
            }
        };
        self.starting_main = None;
        match result {
            Ok(mut setup) => {
                crate::bootstrap::start(&self.env.paths().panic_log());
                setup.dictation = Some(crate::dictation::Host::native());
                self.main = self.add(host, setup, None);
                self.apply_start_agent();
            }
            Err(error) => eprintln!("ev: cannot open Desk workbench: {error}"),
        }
        self.start_agent_root = None;
        if self.windows.is_empty() {
            self.terminating = true;
            host.quit();
        }
    }

    fn apply_start_agent(&mut self) {
        if let Some(id) = self.main
            && let Some(root) = self.start_agent_root.take()
            && let Some(window) = self.get(id)
        {
            window.app_mut().start_agent_here(&root);
        }
    }

    fn begin_quit(&mut self, host: &mut dyn Host, token: Option<u64>) {
        if let Some(id) = self.main
            && let Some(window) = self.get(id)
            && window.app().workbench_quitting()
        {
            window.app_mut().begin_quit(host, token);
            return;
        }
        if let Some(quit) = &mut self.quitting {
            quit.token = token.or(quit.token);
        } else {
            self.quitting = Some(Quit {
                token,
                waiting: None,
            });
        }
        self.continue_quit(host);
    }

    fn continue_quit(&mut self, host: &mut dyn Host) {
        let Some(quit) = self.quitting.as_mut() else {
            return;
        };
        if let Some(id) = quit.waiting {
            if let Some((_, window)) = self.windows.iter().find(|(key, _)| *key == id) {
                let local = window.app().local.as_ref().expect("local workspace");
                if local.close.is_some() {
                    return;
                }
                if !local.close_ready {
                    if let Some(token) = quit.token {
                        host.resolve_quit(token, false);
                    }
                    self.quitting = None;
                    return;
                }
            }
            quit.waiting = None;
        }
        for (_, window) in &mut self.windows {
            window.flush_pending_input(host);
        }
        if let Some((id, window)) = self.windows.iter_mut().find(|(_, window)| {
            window.app().local.is_some() && window.app().views.first_blocking_file().is_some()
        }) {
            let id = *id;
            window.app_mut().begin_local_close();
            quit.waiting = Some(id);
            self.focus(host, id);
            return;
        }
        let token = self.quitting.take().and_then(|quit| quit.token);
        if let Some(id) = self.main {
            if self.get(id).expect("main window").app_mut().quit_blocked() {
                if let Some(token) = token {
                    host.resolve_quit(token, false);
                }
                self.focus(host, id);
            } else {
                // No editor can become dirty while the workbench flushes its state.
                self.close_editors(host, true);
                self.get(id)
                    .expect("main window")
                    .app_mut()
                    .begin_quit(host, token);
            }
        } else {
            self.close_editors(host, true);
            self.terminating = true;
            if let Some(token) = token {
                host.resolve_quit(token, true);
            } else {
                host.quit();
            }
        }
    }

    fn close_editors(&mut self, host: &mut dyn Host, all: bool) {
        self.windows.retain(|(id, window)| {
            if window
                .app()
                .local
                .as_ref()
                .is_some_and(|local| all || local.close_ready)
            {
                host.cancel_timer(window.frame_timer());
                host.close_window(*id);
                if self.front == Some(*id) {
                    self.front = None;
                }
                return false;
            }
            true
        });
    }

    fn settle(&mut self, host: &mut dyn Host) {
        let mut start = None;
        let mut quit = false;
        for (_, window) in &mut self.windows {
            let desk = window.app_mut();
            quit |= std::mem::take(&mut desk.request_app_quit);
            if let Some(local) = desk.local.as_mut()
                && std::mem::take(&mut local.start_agent)
            {
                start = Some(local.root.to_string());
            }
        }
        self.close_editors(host, false);
        if let Some(root) = start {
            self.start_agent_root = Some(root);
        }
        if quit {
            self.begin_quit(host, None);
        }
        self.continue_quit(host);
        let blocked = self.quitting_or_closing();
        if !blocked && self.starting_main.is_none() && self.start_agent_root.is_some() {
            self.launch(host, Launch::Activate);
            self.apply_start_agent();
        }
        if std::mem::replace(&mut self.handoffs_paused, blocked) && !blocked {
            // A wake may have been consumed while the reader was answering.
            host.waker().wake();
        }
    }

    fn local_close_window(&self) -> Option<WindowId> {
        self.windows.iter().find_map(|(id, window)| {
            let desk = window.app();
            let local = desk.local.as_ref()?;
            (local.close.is_some()
                || desk.views.shown_file().is_some_and(|file| {
                    file.host.editor().files.discard == Some(ev_edit::session::Discard::Close)
                }))
            .then_some(*id)
        })
    }

    fn quitting_or_closing(&self) -> bool {
        self.terminating
            || self.quitting.is_some()
            || self.local_close_window().is_some()
            || self
                .windows
                .iter()
                .any(|(id, window)| Some(*id) == self.main && window.app().workbench_quitting())
    }

    fn read_handoff(&self) -> Option<Request> {
        self.incoming.as_ref()?.try_recv().ok()
    }

    fn drain_handoffs(&mut self, host: &mut dyn Host) {
        if self.held_handoff.is_none() {
            self.held_handoff = self.read_handoff();
        }
        if self.held_handoff.is_none() {
            return;
        }
        // A file switch follows input already sent to the current tab.
        for (_, window) in &mut self.windows {
            window.flush_pending_input(host);
        }
        self.settle(host);
        if self.handoffs_paused || self.starting_main.is_some() {
            return;
        }
        for _ in 0..HANDOFF_BATCH {
            let Some(request) = self.held_handoff.take().or_else(|| self.read_handoff()) else {
                return;
            };
            self.launch(host, request.into());
            if self.starting_main.is_some() {
                return;
            }
        }
        // A coalesced wake may cover more requests than this batch.
        host.waker().wake();
    }
}

impl Handler for App {
    fn start(&mut self, host: &mut dyn Host) {
        // Preserve the instance listener's backpressure while the UI is busy.
        let (tx, rx) = mpsc::sync_channel(HANDOFF_BATCH);
        let wake = host.waker();
        if let Err(error) = self.owner.forward(move |request| {
            if tx.send(request).is_ok() {
                wake.wake();
            }
        }) {
            eprintln!("ev: cannot forward Desk requests: {error}");
        }
        self.incoming = Some(rx);
        let launch = self.first.take().expect("initial launch");
        self.launch(host, launch);
        if self.windows.is_empty() && self.starting_main.is_none() {
            self.terminating = true;
            host.quit();
        }
    }

    fn event(&mut self, host: &mut dyn Host, id: WindowId, event: Event) {
        if matches!(event, Event::Focus(true)) {
            self.mark_front(host, id);
        }
        if let Some(window) = self.get(id) {
            if matches!(event, Event::Focus(false)) {
                window.app_mut().window_active = false;
            }
            window.event(host, id, event);
        }
        self.settle(host);
    }

    fn wake(&mut self, host: &mut dyn Host) {
        if self.starting_main.is_some() {
            if !self.quitting_or_closing() {
                self.finish_main(host);
                if self.starting_main.is_none() && !self.terminating {
                    // Apply subsequent handoffs after the new window's callbacks.
                    host.waker().wake();
                }
            }
        } else if !self.handoffs_paused {
            self.drain_handoffs(host);
        }
        for (_, window) in &mut self.windows {
            window.wake(host);
        }
        self.settle(host);
    }

    fn command(&mut self, host: &mut dyn Host, command: Command) {
        match command {
            Command::QuitRequested => {
                let token = host.defer_quit();
                self.begin_quit(host, token);
            }
            Command::Menu(id) if Action::from_menu(id) == Some(Action::Quit) => {
                // The last editor can close while the application stays resident.
                self.begin_quit(host, None);
            }
            Command::Reopen => {
                if let Some(id) = self.local_close_window() {
                    self.focus(host, id);
                } else if !self.handoffs_paused {
                    self.launch(host, Launch::Activate);
                }
            }
            Command::Timer(token) => {
                if let Some((_, window)) = self
                    .windows
                    .iter_mut()
                    .find(|(_, window)| window.frame_timer() == token)
                {
                    window.command(host, command);
                } else if let Some(id) = self.main
                    && let Some(window) = self.get(id)
                {
                    window.command(host, command);
                }
            }
            _ => {
                if let Some(id) = self.front.or(self.main)
                    && let Some(window) = self.get(id)
                {
                    window.command(host, command);
                }
            }
        }
        self.settle(host);
    }
}
