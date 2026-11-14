//! The driver joins a host window, a renderer and an [`App`]: it
//! implements `ev_host::Handler`.
//!
//! A frame, in order: **input** (events are resolved the moment they
//! arrive against the geometry table of the frame on screen), **build**
//! (`App::build` declares nodes), **layout** (three passes), **paint**
//! (retained chunks, then `App::paint`, then floats and transients),
//! **commit** (the geometry table is replaced by this frame's), then the
//! frame goes to the renderer.
//!
//! Scheduling (an idle window draws nothing). The driver asks the host
//! for a frame only when something can change pixels:
//!
//! - an input event changed interaction state (hover, press, focus, a
//!   drag, a click, a scroll offset) or was delivered to the application;
//! - `App::wake` returned true, or `App::command` ran;
//! - the last frame called `Ui::request_frame` or `PaintCx::request_frame`;
//! - the window was resized, changed scale, or became visible, or the
//!   appearance changed;
//! - the layout of a frame moved a different node under a stationary
//!   pointer.
//!
//! A pointer move that changes no hover state requests nothing, and a
//! frame with none of these reasons requests no next frame.
//!
//! Limits: one window; the first `Resized` event of the window starts the
//! first frame.

use std::sync::Arc;
use std::time::Instant;

use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::frame::Frame;
use ev_draw::geom::{Point, Scale, Size};
use ev_draw::render::{RenderStats, Renderer};
use ev_draw::text::Shaper;
use ev_host::{Command, Event, Handler, Host, Window, WindowId, WindowOptions};

use crate::core::Core;
use crate::geometry::Geometry;
use crate::id::Id;
use crate::interact::Routed;
use crate::layout::{self, Env};
use crate::paint::{PaintCx, PaintEnv, Painter};
use crate::theme::Theme;
use crate::ui::Ui;

/// What the application implements.
pub trait App {
    /// Declares this frame's chrome.
    fn build(&mut self, ui: &mut Ui);

    /// Draws custom content (surfaces) into the rectangles `build`
    /// reserved. It runs after the toolkit's tree and before floating
    /// layers.
    fn paint(&mut self, _cx: &mut PaintCx) {}

    /// An event the toolkit did not consume (keys with no focused widget
    /// that wants them, scroll over a reserved node, files dropped, text
    /// from the input method, appearance changes), with the id of the node
    /// under the pointer or holding focus.
    fn event(&mut self, _cx: &mut EventCx, _target: Option<Id>, _event: &Event) {}

    /// Another thread woke the UI: check published state and return true
    /// if a frame is needed.
    fn wake(&mut self) -> bool {
        false
    }

    /// A menu item, a timer, or a system request.
    fn command(&mut self, _command: Command) {}
}

/// What `App::event` can do besides reading the event.
pub struct EventCx<'a> {
    host: &'a mut dyn Host,
    window: WindowId,
    request: bool,
    handled: bool,
    theme: Option<Theme>,
    focus: Option<Id>,
}

impl EventCx<'_> {
    /// The host, for the clipboard, timers, menus and the like.
    pub fn host(&mut self) -> &mut dyn Host {
        self.host
    }

    /// The driver's window.
    pub fn window(&mut self) -> Option<&mut dyn Window> {
        self.host.window(self.window)
    }

    /// Asks for a frame. Delivering an event to the application already
    /// does, so this matters only for state that changes later.
    pub fn request_frame(&mut self) {
        self.request = true;
    }

    /// Moves keyboard focus to a node; it takes effect before the next
    /// build.
    pub fn focus(&mut self, id: Id) {
        self.focus = Some(id);
    }

    /// Replaces the theme before the next frame: appearance changes are
    /// handled here. A switch of palette alone rebuilds no chunk.
    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = Some(theme);
    }

    /// Says the application dealt with the event. For `CloseRequested`
    /// this keeps the window open; without it the driver closes the window
    /// and quits.
    pub fn handled(&mut self) {
        self.handled = true;
    }
}

/// How long each phase of the last frame took, in nanoseconds.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PhaseTimes {
    /// Resolving the events that arrived since the frame before.
    pub input: u64,
    /// `App::build`.
    pub build: u64,
    /// The three layout passes.
    pub layout: u64,
    /// Hashing the paint units.
    pub hash: u64,
    /// Rebuilding chunks, assembling the frame, `App::paint`, commit.
    pub paint: u64,
    /// `Renderer::render`.
    pub render: u64,
}

/// What the last frame did.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    /// Frames drawn so far.
    pub frames: u64,
    /// Nodes declared, the implicit root included.
    pub nodes: u32,
    /// Texts shaped (a string or style changed).
    pub texts_shaped: u32,
    /// Texts broken into lines again (a width changed).
    pub texts_wrapped: u32,
    /// Ids declared twice under one parent. Debug builds stop at the
    /// first; release builds give the later node a derived id and count
    /// it here.
    pub duplicate_ids: u32,
    /// Paint units in the frame.
    pub layers: u32,
    /// Chunks rebuilt because their hash changed or they were new.
    pub layers_rebuilt: u32,
    /// Instances emitted: those of rebuilt chunks and the transients.
    pub instances_emitted: u32,
    /// What the renderer reported.
    pub render: RenderStats,
    /// Time per phase.
    pub phases: PhaseTimes,
    /// The host's timestamp of the oldest input event processed for this
    /// frame, for input-to-screen latency; `None` when no event came or
    /// the host does not stamp events yet (see `event_time`).
    pub oldest_input: Option<ev_host::Time>,
}

/// Joins a host window, a renderer and an application.
pub struct Driver<A: App, R: Renderer> {
    app: A,
    renderer: R,
    shaper: Arc<dyn Shaper>,
    atlas: Atlas,
    arena: Arena,
    options: WindowOptions,
    window: Option<WindowId>,
    core: Core,
    painter: Painter,
    frozen: Vec<bool>,
    laid: layout::Laid,
    frame: Frame,
    size: Size,
    scale: Scale,
    stats: FrameStats,
    cursor: Option<ev_host::Cursor>,
    input_nanos: u64,
    oldest_input: Option<ev_host::Time>,
}

/// The host's timestamp of an input event. This is the one place that
/// reads it: the events carry no timestamp yet, so latency is not
/// measured; when they do, return it here.
fn event_time(_event: &Event) -> Option<ev_host::Time> {
    None
}

fn nanos(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

impl<A: App, R: Renderer> Driver<A, R> {
    /// A driver for one window. `atlas` and `arena` must be the ones the
    /// renderer draws from.
    pub fn new(
        app: A,
        renderer: R,
        shaper: Arc<dyn Shaper>,
        atlas: Atlas,
        arena: Arena,
        options: WindowOptions,
        theme: Theme,
    ) -> Self {
        Self {
            app,
            renderer,
            shaper,
            atlas,
            arena,
            options,
            window: None,
            core: Core::new(theme),
            painter: Painter::new(),
            frozen: Vec::new(),
            laid: layout::Laid::default(),
            frame: Frame::new(),
            size: Size::default(),
            scale: Scale::default(),
            stats: FrameStats::default(),
            cursor: None,
            input_nanos: 0,
            oldest_input: None,
        }
    }

    /// The application.
    pub fn app(&self) -> &A {
        &self.app
    }

    /// The application, mutably.
    pub fn app_mut(&mut self) -> &mut A {
        &mut self.app
    }

    /// What the last frame did.
    pub fn stats(&self) -> &FrameStats {
        &self.stats
    }

    /// The renderer, for tests that read back what it drew.
    pub fn renderer(&self) -> &R {
        &self.renderer
    }

    /// The nodes of the frame on screen.
    pub fn geometry(&self) -> Geometry<'_> {
        Geometry::new(&self.core.prev)
    }

    /// The theme.
    pub fn theme(&self) -> &Theme {
        &self.core.theme
    }

    /// Replaces the theme; it takes effect at the next frame, which this
    /// does not request (`EventCx::set_theme` does).
    pub fn set_theme(&mut self, theme: Theme) {
        self.core.theme = theme;
    }

    /// The window the driver opened.
    pub fn window_id(&self) -> Option<WindowId> {
        self.window
    }

    fn want(&self, host: &mut dyn Host) {
        if let Some(w) = self.window.and_then(|id| host.window(id)) {
            w.request_frame();
        }
    }

    fn deliver(&mut self, host: &mut dyn Host, target: Option<Id>, event: &Event) -> bool {
        let Some(window) = self.window else {
            return false;
        };
        let mut cx = EventCx {
            host,
            window,
            request: true,
            handled: false,
            theme: None,
            focus: None,
        };
        self.app.event(&mut cx, target, event);
        let EventCx {
            request,
            handled,
            theme,
            focus,
            ..
        } = cx;
        if let Some(theme) = theme {
            self.core.theme = theme;
        }
        if let Some(id) = focus {
            self.core.inter.focus = Some(id);
        }
        if request {
            self.want(host);
        }
        handled
    }

    fn input(&mut self, host: &mut dyn Host, event: &Event) {
        let started = Instant::now();
        if let Some(t) = event_time(event) {
            self.oldest_input = Some(self.oldest_input.map_or(t, |oldest| oldest.min(t)));
        }
        let core = &mut self.core;
        match event {
            Event::Pointer(p) => {
                if core.inter.pointer(&core.prev, &mut core.input, p) {
                    self.want(host);
                }
            }
            Event::Scroll(s) => {
                let line = core.theme.scroll_line;
                match core
                    .inter
                    .scroll(&core.prev, &mut core.states, &mut core.input, s, line)
                {
                    Routed::Consumed { changed: true } => self.want(host),
                    Routed::Consumed { changed: false } => {}
                    Routed::ToApp { target } => {
                        self.deliver(host, target, event);
                    }
                }
            }
            Event::Key(k) => match core.inter.key(&core.prev, &mut core.input, k) {
                Routed::Consumed { changed: true } => self.want(host),
                Routed::Consumed { changed: false } => {}
                Routed::ToApp { target } => {
                    self.deliver(host, target, event);
                }
            },
            _ => {}
        }
        self.input_nanos += nanos(started);
    }

    /// Where a position falls, for events that carry one.
    fn target_at(&self, (x, y): (f32, f32)) -> Option<Id> {
        let table = &self.core.prev;
        let i = table.hit(Point::new(x, y))?;
        table.has(i, crate::node::flag::HIT).then(|| table.id(i))
    }

    fn run_frame(&mut self, host: &mut dyn Host, now: ev_host::Time) {
        let mut phases = PhaseTimes {
            input: std::mem::take(&mut self.input_nanos),
            ..PhaseTimes::default()
        };
        let t = Instant::now();
        self.core.begin(self.size, self.scale, now);
        {
            let mut ui = Ui {
                core: &mut self.core,
                shaper: &*self.shaper,
            };
            self.app.build(&mut ui);
        }
        self.core.finish_build();
        self.core.inter.end_frame();
        phases.build = nanos(t);

        let t = Instant::now();
        let env = Env {
            window: self.size,
            scale: self.scale.0,
        };
        let core = &mut self.core;
        let unchanged = layout::layout(
            &mut core.table,
            &mut core.prev,
            &mut self.frozen,
            &mut core.texts,
            env,
            &mut self.laid,
        );
        phases.layout = nanos(t);

        let t = Instant::now();
        self.painter.begin();
        let paint_env = PaintEnv {
            table: &core.table,
            texts: &core.texts,
            shaper: &*self.shaper,
            atlas: &self.atlas,
            arena: &self.arena,
            scale: self.scale.0,
        };
        if !unchanged {
            self.painter.hash(&paint_env);
        }
        phases.hash = nanos(t);

        let t = Instant::now();
        self.painter.build(&paint_env);
        self.frame
            .begin(self.size, self.scale, core.theme.clear_color());
        self.painter.draw(&paint_env, &mut self.frame, false);
        let mut paint_request = false;
        self.app.paint(&mut PaintCx {
            table: &core.table,
            frame: &mut self.frame,
            scale: self.scale,
            request: &mut paint_request,
        });
        self.painter.draw(&paint_env, &mut self.frame, true);
        self.painter
            .transients(&paint_env, &mut self.frame, &core.inter, &core.theme);
        self.painter.sweep();
        self.stats.nodes = u32::try_from(core.table.len()).unwrap_or(u32::MAX);
        self.stats.texts_shaped = core.texts.shaped;
        self.stats.texts_wrapped = core.texts.wrapped;
        self.stats.duplicate_ids = core.duplicate_ids;
        self.stats.layers = u32::try_from(core.table.units.len()).unwrap_or(u32::MAX);
        self.stats.layers_rebuilt = self.painter.rebuilt;
        self.stats.instances_emitted = self.painter.emitted;
        let hover_moved = core.commit();
        phases.paint = nanos(t);

        let t = Instant::now();
        self.stats.render = self.renderer.render(&self.frame, &core.theme.palette);
        phases.render = nanos(t);

        self.stats.frames += 1;
        self.stats.phases = phases;
        self.stats.oldest_input = self.oldest_input.take();
        let cursor = core.cursor;
        let again = core.request || paint_request || hover_moved;
        if let Some(w) = self.window.and_then(|id| host.window(id)) {
            if self.cursor != Some(cursor) {
                w.set_cursor(cursor);
                self.cursor = Some(cursor);
            }
            if again {
                w.request_frame();
            }
        }
    }
}

impl<A: App, R: Renderer> Handler for Driver<A, R> {
    fn start(&mut self, host: &mut dyn Host) {
        self.window = Some(host.open_window(self.options.clone()));
    }

    fn event(&mut self, host: &mut dyn Host, window: WindowId, event: Event) {
        if self.window != Some(window) {
            return;
        }
        match &event {
            Event::Frame(time) => self.run_frame(host, time.now),
            Event::Resized { size, scale } => {
                let size = Size::new(size.0.max(0.0), size.1.max(0.0));
                let scale = Scale(if *scale > 0.0 { *scale } else { 1.0 });
                self.size = size;
                self.scale = scale;
                self.want(host);
            }
            Event::Pointer(_) | Event::Scroll(_) | Event::Key(_) => self.input(host, &event),
            Event::Focus(focused) => {
                // losing key focus cancels a press: no click can follow
                if !focused && self.core.inter.cancel_press() {
                    self.want(host);
                }
            }
            Event::Visibility(true) => self.want(host),
            Event::Visibility(false) => {}
            Event::FilesDropped { position, .. } | Event::FilesHover { position } => {
                let target = self.target_at(*position);
                self.deliver(host, target, &event);
            }
            Event::Text(_) => {
                let target = self.core.inter.focus;
                self.deliver(host, target, &event);
            }
            Event::FilesLeft | Event::Appearance(_) => {
                self.deliver(host, None, &event);
            }
            Event::CloseRequested => {
                if !self.deliver(host, None, &event) {
                    host.close_window(window);
                    host.quit();
                }
            }
        }
    }

    fn wake(&mut self, host: &mut dyn Host) {
        if self.app.wake() {
            self.want(host);
        }
    }

    fn command(&mut self, host: &mut dyn Host, command: Command) {
        self.app.command(command);
        self.want(host);
    }
}
