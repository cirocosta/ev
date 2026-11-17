//! A headless rig for the editor: the real driver over the scripted host,
//! the null presenter and the fixed-metrics shaper. Tests and perf cases
//! type into an [`Editor`] through it and read what a frame did.

use std::sync::Arc;

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, Shaper};
use ev_host::{
    Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, Script, TextEvent,
    Time, WindowId, WindowOptions,
};
use ev_ui::{App, Driver, FrameStats, Id, NullPresenter, PaintCx, Sizing, Style, Theme, Ui};

use crate::editor::{EditEnv, Editor};
use crate::palette::set_palette;

/// The id of the editor's text area in the rig.
pub const EDITOR: Id = Id::new("editor");

/// An application of one editor, filling the window.
pub struct EditApp {
    /// The editor.
    pub editor: Editor,
    /// Ask for focus on the next frame.
    pub focus: bool,
    /// Whether the editor is inside the presented viewport.
    pub presentation_visible: bool,
    /// Optional viewport and full layout widths for clipping cases.
    pub clip_widths: Option<(f32, f32)>,
}

impl App for EditApp {
    fn build(&mut self, ui: &mut Ui) {
        if self.focus {
            self.focus = false;
            self.editor.request_focus();
        }
        ui.with_presentation_visible(self.presentation_visible, |ui| {
            if let Some((viewport, full)) = self.clip_widths {
                ui.container(
                    Id::new("viewport"),
                    &Style::column()
                        .size(Sizing::Fixed(viewport), Sizing::GROW)
                        .clip(),
                    |ui| {
                        ui.container(
                            Id::new("full"),
                            &Style::column().size(Sizing::Fixed(full), Sizing::GROW),
                            |ui| {
                                self.editor.show(ui);
                            },
                        );
                    },
                );
            } else {
                self.editor.show(ui);
            }
        });
    }

    fn wake(&mut self) -> bool {
        self.editor.wants_frame()
    }

    fn paint(&mut self, cx: &mut PaintCx) {
        self.editor.paint(cx);
    }
}

/// The scripted host with the editor's application.
pub type Bench = Script<Driver<EditApp, NullPresenter>>;

/// A window with an editor in it.
pub struct Rig {
    /// The scripted host.
    pub script: Bench,
    /// The window.
    pub window: WindowId,
    /// Time of the next scripted input, in nanoseconds.
    clock: u64,
}

impl Rig {
    /// A focused editor of `width` by `height` logical pixels at scale 2,
    /// open on `text` as the file `path`, with the dark theme.
    pub fn new(path: &str, text: &str, width: f32, height: f32) -> Rig {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 16);
        let atlas = Atlas::default();
        let renderer = NullRenderer::new(arena.clone(), heap, atlas.clone());
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let mut theme = Theme::dark(&*shaper);
        set_palette(&mut theme.palette, true);
        let options = WindowOptions {
            size: (width, height),
            ..WindowOptions::default()
        };
        // the workers wake the scripted host as they do the product's
        let mut script = Script::with_waker(|waker| {
            let env = EditEnv {
                shaper: Arc::clone(&shaper),
                atlas: atlas.clone(),
                arena: arena.clone(),
                waker: Some(waker),
            };
            let mut editor = Editor::new(EDITOR, env);
            editor.open(path, text, Some("v1".into()), 1);
            let app = EditApp {
                editor,
                focus: true,
                presentation_visible: true,
                clip_widths: None,
            };
            Driver::new(
                app,
                NullPresenter(renderer),
                Arc::clone(&shaper),
                atlas.clone(),
                arena.clone(),
                options,
                theme,
            )
        });
        let window = script.windows()[0];
        script.send(
            window,
            Event::Resized {
                size: (width, height),
                scale: 2.0,
            },
        );
        let mut rig = Rig {
            script,
            window,
            clock: 1_000_000_000,
        };
        rig.settle();
        rig
    }

    /// The editor.
    pub fn editor(&self) -> &Editor {
        &self.script.handler().app().editor
    }

    /// The editor, mutably.
    pub fn editor_mut(&mut self) -> &mut Editor {
        &mut self.script.handler_mut().app_mut().editor
    }

    /// Draws frames until none is wanted.
    pub fn settle(&mut self) {
        let mut guard = 0;
        while self.script.frame(self.window) && guard < 200 {
            guard += 1;
        }
    }

    /// Draws exactly one frame.
    pub fn frame(&mut self) -> bool {
        self.script.frame(self.window)
    }

    /// What the last frame did.
    pub fn stats(&self) -> FrameStats {
        *self.script.handler().stats()
    }

    /// The time of the next input: it moves forward by `ms`.
    pub fn tick(&mut self, ms: u64) -> Time {
        self.clock += ms * 1_000_000;
        Time::from_nanos(self.clock)
    }

    /// Sends an event and draws the frame it asks for.
    pub fn send(&mut self, event: Event) {
        self.script.send(self.window, event);
        self.settle();
    }

    /// A key press.
    pub fn key(&mut self, key: Key, modifiers: Modifiers) {
        let time = self.tick(50);
        self.send(Event::Key(
            KeyEvent::new(KeyState::Down, key)
                .with_modifiers(modifiers)
                .with_time(time),
        ));
    }

    /// A plain character as a key: NORMAL and VISUAL mode commands.
    pub fn press(&mut self, c: char) {
        let time = self.tick(50);
        self.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char(c))
                .with_text(&c.to_string())
                .with_time(time),
        ));
    }

    /// Text from the input method: INSERT mode typing.
    pub fn commit(&mut self, text: &str) {
        let time = self.tick(50);
        self.send(Event::Text(TextEvent::Commit(text.to_owned()), time));
    }

    /// A pointer event.
    pub fn pointer(&mut self, kind: PointerKind, x: f32, y: f32, clicks: u8) {
        let time = self.tick(20);
        self.send(Event::Pointer(Pointer {
            kind,
            position: (x, y),
            button: Some(Button::Left),
            clicks,
            modifiers: Modifiers::NONE,
            time,
        }));
    }

    /// A click.
    pub fn click(&mut self, x: f32, y: f32) {
        self.pointer(PointerKind::Down, x, y, 1);
        self.pointer(PointerKind::Up, x, y, 1);
    }

    /// Lets `span` of simulated time pass with no input: workers' wakes
    /// are delivered each 10 ms step, due timers fire, and every frame
    /// they ask for is drawn. Waits in real time for the workers to
    /// answer first when `workers` is set. Returns the frames drawn.
    pub fn idle(&mut self, span: std::time::Duration, workers: bool) -> u64 {
        if workers {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let before = self.script.frames_delivered(self.window);
        let step = std::time::Duration::from_millis(10);
        let mut spent = std::time::Duration::ZERO;
        while spent < span {
            self.script.advance(step);
            self.script.wake_pending();
            while self.script.frame(self.window) {}
            spent += step;
        }
        self.script.frames_delivered(self.window) - before
    }

    /// A frame of nothing: the window becomes visible again.
    pub fn nudge(&mut self) {
        self.script.send(self.window, Event::Visibility(true));
        self.script.frame(self.window);
    }
}
