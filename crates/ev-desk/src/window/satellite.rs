//! One live session in a second window. The drivers own distinct toolkit
//! scenes; only the main app pumps the shared Desk's mail and records.

use std::cell::RefCell;
use std::rc::Rc;

use ev_draw::geom::Point;
use ev_host::mac::{ScreenPoint, from_screen, move_canvas_to, to_screen};
use ev_host::{
    Button, Command, Event, Handler, Host, PointerKind, Window, WindowId, WindowOptions,
};
use ev_ui::{
    App, Capture, Driver, EventCx, Id, LogicalLayoutCx, MetalPresenter, MetalStack, PaintCx, Style,
    Ui,
};

use crate::app::{Desk, Setup};
use crate::chrome::titlebar::TabAction;
use crate::keys::Action;
use crate::meter::{Script, Sink};
use crate::panes::{Arrangement, PaneId, Resource};
use crate::theme::{make_theme, size};
use crate::workbench::Workbench;

#[cfg(test)]
mod tests;

const MAIN_TIMER: u64 = 0x6576_6d61_696e;
const PEER_TIMER: u64 = 0x6576_7065_6572;
const GUTTER: f32 = 16.0;

type Owner = Rc<RefCell<Desk>>;

struct Main(Owner);

// Keep the normal Desk window and its automation on the same callback path.
macro_rules! forward {
    ($name:ident($($arg:ident: $ty:ty),*) $(-> $output:ty)?) => {
        fn $name(&mut self, $($arg: $ty),*) $(-> $output)? {
            self.0.borrow_mut().$name($($arg),*)
        }
    };
}

impl App for Main {
    fn build(&mut self, ui: &mut Ui) {
        self.0.borrow_mut().build(ui);
        #[cfg(test)]
        tests::capture_frame(ui);
    }
    forward!(after_build(cx: &mut EventCx));
    forward!(place_native_browsers(cx: &mut EventCx));
    forward!(pre_input(cx: &mut EventCx, target: Option<Id>, event: &Event));
    forward!(pointer_gesture_canceled(cx: &mut EventCx));
    forward!(logical_layout(cx: &mut LogicalLayoutCx));
    forward!(paint(cx: &mut PaintCx));
    forward!(paint_float(cx: &mut PaintCx, float: Id));
    forward!(event(cx: &mut EventCx, target: Option<Id>, event: &Event));
    forward!(host_wake(host: &mut dyn Host) -> bool);
    forward!(start(cx: &mut EventCx));
    forward!(command(cx: &mut EventCx, command: Command));
    forward!(captured(tag: u64, capture: &Capture));

    fn drain_input_before_wake(&self) -> bool {
        self.0.borrow().drain_input_before_wake()
    }
}

#[derive(Default)]
struct Presentation {
    panes: Arrangement,
    workbench: Workbench,
    tab_drag: Option<crate::pane_drag::TabDrag>,
    marks: Vec<crate::icons::Mark>,
    mark_clips: Vec<(usize, usize, Id)>,
    strip_spans: Vec<crate::chrome::titlebar::StripSpan>,
    float_marks: crate::icons::FloatMarks,
    actions: Vec<TabAction>,
    focused: crate::palette_ops::Focused,
    feed_pan: crate::feed_pan_ops::Input,
    preview: Option<(crate::preview::Preview, Option<crate::pane_ops::Origin>)>,
    preview_frame: crate::preview::Placed,
    restore_focus: bool,
    restore_to: Option<Id>,
    content_focus: Vec<(Resource, Id)>,
    focus_feed: bool,
    sidebar_open: bool,
    again: bool,
}

impl Presentation {
    fn exchange(&mut self, desk: &mut Desk) {
        macro_rules! swap {
            ($($field:ident),+) => { $(std::mem::swap(&mut self.$field, &mut desk.$field);)+ };
        }
        swap!(
            panes,
            workbench,
            tab_drag,
            marks,
            mark_clips,
            strip_spans,
            float_marks,
            actions,
            focused,
            feed_pan,
            preview,
            preview_frame,
            restore_focus,
            restore_to,
            content_focus,
            focus_feed,
            sidebar_open,
            again
        );
    }
}

#[derive(Clone, Copy)]
struct Tab {
    home: PaneId,
    resource: Resource,
}

struct Satellite {
    owner: Owner,
    presentation: Presentation,
    tab: Tab,
    title: String,
    provisional: bool,
    dark: bool,
    rejoin: Option<(PaneId, Option<Resource>)>,
    close: bool,
}

impl Satellite {
    fn present<R>(&mut self, f: impl FnOnce(&mut Desk) -> R) -> R {
        let mut desk = self.owner.borrow_mut();
        self.presentation.exchange(&mut desk);
        desk.satellite_scope = true;
        let result = f(&mut desk);
        desk.satellite_scope = false;
        self.presentation.exchange(&mut desk);
        // Session actions can open a companion or linked session. Only the
        // satellite's own session stays here; other tabs belong in the desk.
        if self
            .presentation
            .panes
            .panes()
            .iter()
            .any(|pane| pane.tabs().iter().any(|&r| r != self.tab.resource))
        {
            let arrivals: Vec<_> = self
                .presentation
                .panes
                .panes()
                .iter()
                .flat_map(|pane| {
                    pane.tabs()
                        .iter()
                        .filter(|&&r| r != self.tab.resource)
                        .map(|&r| (pane.id(), r))
                })
                .collect();
            for (source, resource) in arrivals {
                let target = desk.panes.command();
                if desk.panes.placement(resource).is_some() {
                    self.presentation.panes.remove(resource);
                } else {
                    self.presentation.panes.transfer_tab(
                        source,
                        &mut desk.panes,
                        target,
                        resource,
                        None,
                    );
                }
            }
            self.presentation.panes.select(self.tab.resource);
            desk.tabs_changed();
        } else {
            desk.derive_selection();
        }
        result
    }

    fn drag(&self) -> bool {
        self.presentation.tab_drag.is_some()
    }
}

impl App for Satellite {
    fn start(&mut self, cx: &mut EventCx) {
        let forced = self.owner.borrow().forced;
        if let Some(window) = cx.native_window() {
            window.set_traffic_lights(size::TRAFFIC_LIGHTS);
            if let Some(dark) = forced {
                window.set_appearance(if dark {
                    ev_host::Appearance::Dark
                } else {
                    ev_host::Appearance::Light
                });
            }
        }
        cx.request_frame();
    }

    fn captured(&mut self, _tag: u64, _capture: &Capture) {
        #[cfg(test)]
        tests::save_frame(_capture);
    }

    fn build(&mut self, ui: &mut Ui) {
        #[cfg(test)]
        tests::capture_frame(ui);
        {
            let desk = self.owner.borrow();
            if self.dark != desk.dark {
                self.dark = desk.dark;
                ui.set_palette(desk.palettes.get(self.dark).clone());
            }
        }
        if self.provisional {
            ui.container(
                Id::new("satellite-preview"),
                &Style::column().grow(),
                |ui| {
                    ui.label(
                        Id::new("title"),
                        &self.title,
                        &self.owner.borrow().styles.control,
                        false,
                    );
                },
            );
            return;
        }
        let resource = self.tab.resource;
        self.close |= self.present(|desk| {
            desk.apply_pane_drop(ui);
            desk.prepare_workbench(ui);
            if let Resource::Session(serial) = resource
                && let Some(tab) = desk
                    .tabs
                    .find_serial(serial)
                    .and_then(|i| desk.tabs.get_mut(i))
            {
                tab.data.sync(desk.wiring.hub(), ui);
                if tab.data.frame_search(ui) | tab.data.frame_reveal(ui)
                    && let Some(persist) = &desk.persist
                {
                    persist.folds(&tab.key, &tab.data, desk.compact);
                }
            }
            desk.marks.clear();
            desk.mark_clips.clear();
            desk.strip_spans.clear();
            desk.float_marks.clear();
            desk.draft_frames += 1;
            if desk.preview.is_some() {
                ui.without_input_preserving_press(&[], |ui| desk.declare_panes(ui));
            } else {
                desk.declare_panes(ui);
            }
            desk.declare_preview(ui);
            desk.finish_shell_copy(ui);
            desk.see_active();
            desk.remember_draft();
            if std::mem::take(&mut desk.restore_focus)
                && !desk
                    .restore_to
                    .take()
                    .is_some_and(|node| ui.focus_node(node))
            {
                desk.focus_selected();
                desk.again = true;
            }
            desk.focused.at = ui.focused();
            if std::mem::take(&mut desk.again) {
                ui.request_frame();
            }
            desk.actions
                .drain(..)
                .any(|action| action == TabAction::Close(resource))
        });
    }

    fn paint(&mut self, cx: &mut PaintCx) {
        if !self.provisional {
            self.present(|desk| {
                desk.paint_surfaces(cx);
                desk.paint_pane_drag(cx);
                desk.paint_workbench(cx);
            });
        }
    }

    fn paint_float(&mut self, cx: &mut PaintCx, float: Id) {
        if !self.provisional {
            self.present(|desk| {
                desk.paint_preview(cx, float);
                for marks in desk.float_marks.of(float) {
                    desk.icons.paint(cx, marks);
                }
            });
        }
    }

    fn pre_input(&mut self, cx: &mut EventCx, target: Option<Id>, event: &Event) {
        if !self.provisional {
            self.present(|desk| {
                if !desk.preview_click_input(cx, event) && !desk.feed_pan_input(cx, target, event) {
                    desk.pane_drag_input(cx, target, event);
                    desk.workbench_input(cx, target, event);
                    desk.pane_input(cx, target, event);
                }
            });
        }
    }

    fn event(&mut self, cx: &mut EventCx, target: Option<Id>, event: &Event) {
        if self.provisional {
            return;
        }
        if let Event::Key(key) = event {
            let action = self
                .owner
                .borrow()
                .keys
                .action(key, crate::shortcuts::Focus::default());
            match action {
                Some(Action::CloseTab) => self.close = true,
                Some(Action::Search) => {
                    self.present(|desk| {
                        if let Some(Resource::Session(serial)) = desk.command_resource()
                            && let Some(at) = desk.tabs.find_serial(serial)
                        {
                            desk.start_search_at(at);
                        }
                    });
                    cx.request_frame();
                }
                _ => {}
            }
        }
        if let Event::Pointer(pointer) = event {
            Desk::press_on_bar(cx, pointer);
        }
        if let Event::FilesDropped { position, paths } = event {
            self.present(|desk| desk.files_dropped(cx.geometry(), target, *position, paths));
            cx.request_frame();
        }
    }

    fn wake(&mut self) -> bool {
        let Resource::Session(serial) = self.tab.resource else {
            return false;
        };
        if self.provisional {
            return false;
        }
        let mut desk = self.owner.borrow_mut();
        desk.tabs
            .find_serial(serial)
            .and_then(|at| desk.tabs.get_mut(at))
            .is_some_and(|tab| {
                tab.data.stale()
                    || tab.data.search_ready()
                    || tab
                        .data
                        .view()
                        .layout()
                        .is_some_and(|layout| layout.needs_frame)
            })
    }
}

// the scripted host substitutes only coordinate conversion and native motion
struct Position {
    to_screen: fn(&mut dyn Window, (f32, f32)) -> Option<ScreenPoint>,
    from_screen: fn(&mut dyn Window, ScreenPoint) -> Option<(f32, f32)>,
    move_canvas: fn(&mut dyn Window, ScreenPoint) -> bool,
}

pub(super) struct Windows {
    setup: Option<(Setup, Option<Box<dyn Script>>, Option<Sink>)>,
    stack: Option<MetalStack>,
    main: Option<Driver<Main, MetalPresenter>>,
    peer: Option<Driver<Satellite, MetalPresenter>>,
    position: Position,
    tear_out: bool,
}

impl Windows {
    pub(super) fn new(setup: Setup, script: Option<Box<dyn Script>>, sink: Option<Sink>) -> Self {
        Self {
            setup: Some((setup, script, sink)),
            stack: None,
            main: None,
            peer: None,
            position: Position {
                to_screen,
                from_screen,
                move_canvas: move_canvas_to,
            },
            tear_out: false,
        }
    }

    fn open_preview(&mut self, host: &mut dyn Host, tab: Tab) {
        let main = self.main.as_ref().expect("started");
        let owner = Rc::clone(&main.app().0);
        let desk = owner.borrow();
        let dark = desk.dark;
        let title =
            crate::chrome::titlebar::drag_tab(&desk.tabs, (&desk.views, &desk.pages), tab.resource)
                .map_or_else(|| "Session".into(), |(_, title)| title.to_string());
        drop(desk);
        let options = WindowOptions {
            title: title.clone(),
            size: (720.0, 620.0),
            min_size: (420.0, 360.0),
            transparent_titlebar: true,
            focus_on_open: false,
            ..WindowOptions::default()
        };
        let peer = self.stack.as_ref().expect("started").open_driver(
            host,
            |_| Satellite {
                owner,
                presentation: Presentation::default(),
                tab,
                title,
                provisional: true,
                dark,
                close: false,
                rejoin: None,
            },
            options,
            |cx| make_theme(&*cx.shaper, dark),
        );
        self.peer = Some(peer.with_frame_timer(PEER_TIMER));
    }

    fn close_peer(&mut self, host: &mut dyn Host) {
        if let Some(peer) = self.peer.take() {
            host.cancel_timer(PEER_TIMER);
            host.close_window(peer.window_id().expect("opened"));
        }
        self.tear_out = false;
    }

    fn move_preview(&mut self, host: &mut dyn Host, source: WindowId, released: bool) {
        if self.peer.as_ref().is_some_and(|p| !p.app().provisional) {
            return;
        }
        let drag = self
            .main
            .as_ref()
            .expect("started")
            .app()
            .0
            .borrow()
            .satellite_drag();
        let at = drag
            .zip(host.window(source))
            .and_then(|((home, resource, point), window)| {
                let (w, h) = window.size();
                (point.x < -GUTTER
                    || point.y < -GUTTER
                    || point.x >= w + GUTTER
                    || point.y >= h + GUTTER)
                    .then(|| (self.position.to_screen)(window, (point.x, point.y)))
                    .flatten()
                    .map(|at| (Tab { home, resource }, at))
            });
        if let Some((tab, at)) = at {
            if self.peer.is_none() {
                self.open_preview(host, tab);
            }
            let peer = self.peer.as_ref().expect("opened");
            let origin = ScreenPoint {
                x: at.x - 112.0,
                y: at.y + 21.0,
            };
            if !host
                .window(peer.window_id().expect("opened"))
                .is_some_and(|window| (self.position.move_canvas)(window, origin))
            {
                self.close_peer(host);
            } else {
                self.tear_out = released;
            }
        } else {
            self.close_peer(host);
        }
    }

    fn commit(&mut self, host: &mut dyn Host, release: (PaneId, Resource)) {
        let Some(peer) = self
            .peer
            .as_mut()
            .filter(|peer| self.tear_out && peer.app().provisional)
        else {
            return;
        };
        let app = peer.app_mut();
        let mut desk = app.owner.borrow_mut();
        let target = app.presentation.panes.command();
        if (app.tab.home, app.tab.resource) == release
            && desk.panes.transfer_tab(
                release.0,
                &mut app.presentation.panes,
                target,
                release.1,
                None,
            )
        {
            desk.satellite_tab = Some(release);
            desk.tabs_changed();
            app.provisional = false;
            if let Resource::Session(serial) = release.1
                && let Some(tab) = desk
                    .tabs
                    .find_serial(serial)
                    .and_then(|i| desk.tabs.get_mut(i))
            {
                tab.data.composer.focus();
            }
            drop(desk);
            if let Some(id) = peer.window_id() {
                host.activate_window(id);
            }
            Self::request(host, peer.window_id());
            Self::request(host, self.main.as_ref().and_then(Driver::window_id));
        }
        self.tear_out = false;
    }

    fn rehome(&mut self, host: &mut dyn Host, slot: Option<(PaneId, Option<Resource>)>) {
        let Some(peer) = &mut self.peer else {
            return;
        };
        peer.drain_pending_input(host);
        let app = peer.app_mut();
        if !app.provisional {
            let mut desk = app.owner.borrow_mut();
            let Some(source) = app.presentation.panes.placement(app.tab.resource) else {
                return;
            };
            let (target, before) = slot.unwrap_or_else(|| {
                let target = desk
                    .panes
                    .pane(app.tab.home)
                    .map_or(desk.panes.command(), |_| app.tab.home);
                (target, None)
            });
            if !app.presentation.panes.transfer_tab(
                source,
                &mut desk.panes,
                target,
                app.tab.resource,
                before,
            ) {
                return;
            }
            desk.satellite_tab = None;
            desk.tabs_changed();
            desk.focus_selected();
        }
        self.close_peer(host);
        Self::request(host, self.main.as_ref().and_then(Driver::window_id));
    }

    fn request(host: &mut dyn Host, id: Option<WindowId>) {
        if let Some(window) = id.and_then(|id| host.window(id)) {
            window.request_frame();
        }
    }
}

impl Handler for Windows {
    fn start(&mut self, host: &mut dyn Host) {
        let Some((setup, script, sink)) = self.setup.take() else {
            return;
        };
        let fonts: Vec<_> = ev_fonts::all().iter().map(|font| font.data).collect();
        let stack = match MetalStack::new(host, &fonts) {
            Ok(stack) => stack,
            Err(error) => {
                eprintln!("ev-view: {error}");
                host.quit();
                return;
            }
        };
        let forced = setup.forced_dark;
        self.main = Some(
            stack
                .open_driver(
                    host,
                    |cx| {
                        let mut desk = Desk::new(cx, setup);
                        if let Some(script) = script {
                            desk.set_script(script);
                        }
                        if let Some(sink) = sink {
                            desk.set_sink(sink);
                        }
                        Main(Rc::new(RefCell::new(desk)))
                    },
                    super::options(),
                    |cx| {
                        make_theme(
                            &*cx.shaper,
                            forced.unwrap_or(cx.appearance == ev_host::Appearance::Dark),
                        )
                    },
                )
                .with_frame_timer(MAIN_TIMER),
        );
        self.stack = Some(stack);
    }

    fn event(&mut self, host: &mut dyn Host, id: WindowId, event: Event) {
        let Some(main) = &mut self.main else {
            return;
        };
        let up = matches!(&event, Event::Pointer(p) if p.kind == PointerKind::Up && p.button.is_none_or(|b| b == Button::Left));
        if main.window_id() == Some(id) {
            let motion = matches!(&event, Event::Pointer(p) if p.kind == PointerKind::Moved && p.button == Some(Button::Left));
            let lost = matches!(
                &event,
                Event::Focus(false) | Event::Visibility(false) | Event::CloseRequested
            );
            main.event(host, id, event);
            let mut desk = main.app().0.borrow_mut();
            if lost {
                desk.tab_drag = None;
            }
            let release = desk.satellite_release.take();
            let canceled = desk.tab_drag.is_none();
            let activate = std::mem::take(&mut desk.satellite_activate);
            let mail = std::mem::take(&mut desk.satellite_mail);
            drop(desk);
            if activate && let Some(id) = self.peer.as_ref().and_then(Driver::window_id) {
                host.activate_window(id);
            }
            if mail && let Some(peer) = self.peer.as_ref().filter(|p| !p.app().provisional) {
                Self::request(host, peer.window_id());
            }
            if motion || up {
                self.move_preview(host, id, up);
            }
            if up && self.tear_out {
                // Consume the source's queued release before a later focus
                // notification can cancel its toolkit press.
                let main = self.main.as_mut().expect("source driver");
                main.drain_pending_input(host);
                let release = main.app().0.borrow_mut().satellite_release.take();
                if let Some(release) = release {
                    self.commit(host, release);
                }
                if self.peer.as_ref().is_some_and(|p| p.app().provisional) {
                    self.close_peer(host);
                }
            } else if let Some(release) = release {
                self.commit(host, release);
            }
            if (canceled || lost) && self.peer.as_ref().is_some_and(|p| p.app().provisional) {
                self.close_peer(host);
            }
        } else if let Some(peer) = &mut self.peer
            && peer.window_id() == Some(id)
        {
            if matches!(event, Event::CloseRequested) {
                self.rehome(host, None);
                return;
            }
            if up
                && peer.app().drag()
                && let Event::Pointer(pointer) = &event
            {
                let slot = host
                    .window(id)
                    .and_then(|w| (self.position.to_screen)(w, pointer.position))
                    .and_then(|point| {
                        host.window(main.window_id()?)
                            .filter(|w| w.is_visible())
                            .and_then(|w| (self.position.from_screen)(w, point))
                    })
                    .and_then(|(x, y)| {
                        main.app().0.borrow().rejoin_slot(
                            main.geometry(),
                            Point::new(x, y),
                            peer.app().tab.resource,
                        )
                    });
                peer.app_mut().rejoin = slot;
            }
            peer.event(host, id, event);
            if up && peer.app().rejoin.is_some() {
                peer.drain_pending_input(host);
            }
            let app = peer.app_mut();
            let release = app.owner.borrow_mut().satellite_release.take();
            if !app.drag() && release.is_none() {
                app.rejoin = None;
            }
            if app.close {
                self.rehome(host, None);
            } else if release == Some((app.presentation.panes.command(), app.tab.resource)) {
                if let Some(slot) = app.rejoin.take() {
                    self.rehome(host, Some(slot));
                }
            }
        }
    }

    fn wake(&mut self, host: &mut dyn Host) {
        if let Some(peer) = &mut self.peer {
            peer.drain_pending_input(host);
        }
        if let Some(main) = &mut self.main {
            main.wake(host);
        }
        if let Some(peer) = &mut self.peer {
            peer.wake(host);
        }
    }

    fn command(&mut self, host: &mut dyn Host, command: Command) {
        if (matches!(command, Command::QuitRequested)
            || matches!(command, Command::Menu(menu) if Action::from_menu(menu) == Some(Action::Quit)))
            && let Some(peer) = &mut self.peer
        {
            peer.drain_pending_input(host);
        }
        if command == Command::Timer(PEER_TIMER) {
            if let Some(peer) = &mut self.peer {
                peer.command(host, command);
            }
        } else {
            if let Command::Menu(menu) = command
                && let Some(window) = self
                    .peer
                    .as_ref()
                    .filter(|peer| !peer.app().provisional)
                    .and_then(Driver::window_id)
                    .and_then(|id| host.window(id))
                    .filter(|w| w.is_focused())
            {
                match Action::from_menu(menu) {
                    Some(Action::CloseTab) => {
                        self.rehome(host, None);
                        return;
                    }
                    Some(Action::Minimize) => {
                        window.minimize();
                        return;
                    }
                    Some(
                        Action::Quit
                        | Action::Settings
                        | Action::NewSession
                        | Action::NewDirectory
                        | Action::ToggleCompact,
                    )
                    | None => {}
                    // Main-window navigation must not change a different tab.
                    _ => return,
                }
            }
            if let Some(main) = &mut self.main {
                main.command(host, command);
            }
        }
    }
}
