//! The terminal through the whole stack, headless: the synthetic source
//! on a hub, the snapshot through the adapter into a grid in a scripted
//! window (null presenter, fixed-metrics shaper). Keys typed into the
//! window reach the shell, its screen reaches the grid, the grid's size
//! reaches the shell, and a drag and a copy read what the shell printed.

use crate::terminal_support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, ShapeCache};
use ev_host::{
    Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, Script, Time,
    WindowId, WindowOptions,
};
use ev_live::terminal::{KeyName, Mods, Size, TerminalHandle, TerminalOptions};
use ev_live::{
    Batch, BoxFuture, Config, DirectoryUpdate, Hub, SessionKey, Source, SyntheticTerminals,
    TerminalSnap, Wakes,
};
use ev_ui::grid::{GridEvent, GridStyle, GridView};
use ev_ui::{App, Driver, Id, NullPresenter, PaintCx, Theme, Ui};
use terminal_support::adapter::{TermLines, grid_colors};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

const WAIT: Duration = Duration::from_secs(30);
const CELL: f32 = 6.0;
const LINE: f32 = 14.0;

struct NoSessions;

impl Source for NoSessions {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        _: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            cancel.cancelled().await;
            drop(out);
        })
    }
}

/// The application the demo is made of, minus the window chrome.
struct Term {
    handle: TerminalHandle,
    snap: Arc<TerminalSnap>,
    seen: u64,
    view: GridView,
    told: Option<(u16, u16)>,
    built_most: u32,
    frames: u32,
}

impl App for Term {
    fn build(&mut self, ui: &mut Ui) {
        let generation = self.handle.slot().generation();
        if generation != self.seen {
            self.seen = generation;
            self.snap = self.handle.slot().load();
            self.view.set_colors(grid_colors(&self.snap, None));
        }
        let lines = TermLines(&self.snap, None);
        let r = self.view.declare(ui, &lines);
        for event in self.view.take_events() {
            let _ = match event {
                GridEvent::Key {
                    name,
                    text,
                    modifiers,
                } => self.handle.key(KeyName { name, text }, Mods(modifiers)),
                GridEvent::Text(text) => self.handle.text(&text),
                GridEvent::Paste(text) => self.handle.paste(&text),
            };
        }
        let size = (r.cols, r.rows);
        if size.0 > 0 && self.told != Some(size) {
            self.told = Some(size);
            let _ = self.handle.resize(Size::new(size.0, size.1));
        }
    }

    fn paint(&mut self, cx: &mut PaintCx) {
        let lines = TermLines(&self.snap, None);
        self.view.paint(cx, &lines);
        self.built_most = self.built_most.max(self.view.stats().built_last_frame);
        self.frames += 1;
    }
}

struct Rig {
    script: Script<Driver<Term, NullPresenter>>,
    window: WindowId,
    /// Kept so the runtime lives as long as the window.
    _hub: Hub,
    source: Arc<SyntheticTerminals>,
}

fn rig() -> Rig {
    let hub = Hub::new(
        Arc::new(NoSessions),
        Wakes::new(|| {}),
        Config {
            workers: 2,
            ..Config::default()
        },
    );
    let source = SyntheticTerminals::new();
    hub.set_terminal_source(source.clone());
    let handle = hub.open_terminal(
        &SessionKey::new("synthetic", "demo"),
        TerminalOptions::default(),
    );
    handle.slot().watch(true);
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap.clone(), 1 << 16);
    let atlas = Atlas::default();
    let renderer = NullRenderer::new(arena.clone(), heap, atlas.clone());
    let shaper = Arc::new(FixedShaper);
    let theme = Theme::dark(&*shaper);
    let view = GridView::new(
        Id::new("terminal"),
        shaper.clone(),
        Arc::new(ShapeCache::default()),
        atlas.clone(),
        arena.clone(),
        GridStyle {
            family: "mono".into(),
            size: 10.0,
            line_height: 1.4,
        },
    );
    let snap = handle.slot().load();
    let driver = Driver::new(
        Term {
            handle,
            snap,
            seen: 0,
            view,
            told: None,
            built_most: 0,
            frames: 0,
        },
        NullPresenter(renderer),
        shaper,
        atlas,
        arena,
        WindowOptions {
            size: (300.0, 200.0),
            ..WindowOptions::default()
        },
        theme,
    );
    let mut script = Script::new(driver);
    let window = script.windows()[0];
    script.send(
        window,
        Event::Resized {
            size: (300.0, 200.0),
            scale: 1.0,
        },
    );
    let mut rig = Rig {
        script,
        window,
        _hub: hub,
        source,
    };
    rig.settle();
    // a click inside the grid focuses it
    rig.click(3.0, 3.0);
    rig
}

impl Rig {
    fn settle(&mut self) {
        let mut n = 0;
        while self.script.frame(self.window) {
            n += 1;
            assert!(n < 1000, "the window never went idle");
        }
    }

    fn send(&mut self, event: Event) {
        self.script.send(self.window, event);
        self.settle();
    }

    fn click(&mut self, x: f32, y: f32) {
        for kind in [PointerKind::Down, PointerKind::Up] {
            self.send(Event::Pointer(Pointer {
                kind,
                position: (x, y),
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: Time::default(),
            }));
        }
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.send(Event::Key(
            KeyEvent::new(KeyState::Down, key).with_modifiers(modifiers),
        ));
    }

    fn type_str(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                ' ' => self.key(Key::Space, Modifiers::NONE),
                '\n' => self.key(Key::Enter, Modifiers::NONE),
                c => self.key(Key::char(c), Modifiers::NONE),
            }
        }
    }

    /// Draws frames until `check` holds; a frame is what a woken UI does.
    fn until(&mut self, what: &str, mut check: impl FnMut(&mut Rig) -> bool) {
        let start = Instant::now();
        while !check(self) {
            assert!(start.elapsed() < WAIT, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(1));
            self.send(Event::Visibility(true));
        }
    }

    fn app(&mut self) -> &mut Term {
        self.script.handler_mut().app_mut()
    }

    fn screen(&mut self) -> String {
        self.app()
            .snap
            .lines()
            .map(|l| l.text.trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[test]
fn keys_typed_into_the_window_reach_the_shell_and_its_screen_reaches_the_grid() {
    let mut rig = rig();
    rig.until("live", |r| r.app().snap.status.is_live());
    rig.type_str("echo hello grid\n");
    rig.until("the echo", |r| r.screen().contains("\nhello grid"));
    // the line the shell printed was built into a chunk: the grid drew it
    assert!(rig.app().view.stats().built >= 2);
    // typing a character changes one line, and the grid builds one chunk
    let built = rig.app().view.stats().built;
    rig.type_str("z");
    rig.until("the typed character", |r| r.screen().contains("$ z"));
    rig.until("a settled frame", |r| {
        r.app().view.stats().built_last_frame == 0
    });
    assert_eq!(rig.app().view.stats().built - built, 1);
    assert!(rig.source.stats().inputs.len() >= 16);
}

#[test]
fn the_grids_size_reaches_the_shell_and_follows_the_window() {
    let mut rig = rig();
    // 300 x 200 px of 6 x 14 px cells
    rig.until("the shell to take the size", |r| {
        let s = r.app().snap.size;
        (s.cols, s.rows) == (50, 14)
    });
    rig.script.resize(rig.window, (150.0, 100.0), 1.0);
    rig.settle();
    rig.until("the shell to take the new size", |r| {
        let s = r.app().snap.size;
        (s.cols, s.rows) == (25, 7)
    });
    assert_eq!(rig.app().snap.live().len(), 7);
}

#[test]
fn a_burst_of_100000_lines_builds_only_the_lines_in_view() {
    let mut rig = rig();
    rig.until("live", |r| r.app().snap.status.is_live());
    rig.type_str("burst\n");
    let before = rig.app().frames;
    rig.until("the burst", |r| r.screen().contains("line  99999"));
    let frames = rig.app().frames - before;
    let app = rig.app();
    // 14 rows, one more for a fractional top: never more chunks per frame
    // than the lines in view, however many arrived
    assert!(
        app.built_most <= 15,
        "{} chunks in one frame",
        app.built_most
    );
    assert!(frames > 0);
    assert!(app.snap.history_len() <= ev_live::terminal::SCROLLBACK);
}

#[test]
fn a_drag_over_the_screen_and_command_c_copy_what_the_shell_printed() {
    let mut rig = rig();
    rig.until("live", |r| r.app().snap.status.is_live());
    rig.type_str("boxes\n");
    rig.until("the table", |r| r.screen().contains("│ cell     │ grid"));
    rig.until("a settled frame", |r| {
        r.app().view.stats().built_last_frame == 0
    });
    // the table's header row and the three below it are on the screen:
    // find its row among the visible lines
    let table: u16 = {
        let app = rig.app();
        let top = app.view.stats().top;
        (0..14u16)
            .find(|&r| {
                app.snap
                    .line(top + usize::from(r))
                    .is_some_and(|l| l.text.contains("│ cell     │ grid"))
            })
            .expect("the header is in view")
    };
    let at = |col: f32, row: u16| (col * CELL + CELL / 2.0, f32::from(row) * LINE + LINE / 2.0);
    let (a, b) = (at(0.0, table), at(20.0, table + 2));
    rig.send(Event::Pointer(Pointer {
        kind: PointerKind::Down,
        position: a,
        button: Some(Button::Left),
        clicks: 1,
        modifiers: Modifiers::NONE,
        time: Time::default(),
    }));
    rig.send(Event::Pointer(Pointer {
        kind: PointerKind::Moved,
        position: b,
        button: Some(Button::Left),
        clicks: 1,
        modifiers: Modifiers::NONE,
        time: Time::default(),
    }));
    rig.send(Event::Pointer(Pointer {
        kind: PointerKind::Up,
        position: b,
        button: Some(Button::Left),
        clicks: 1,
        modifiers: Modifiers::NONE,
        time: Time::default(),
    }));
    rig.key(Key::char('c'), Modifiers::META);
    let copied = rig.script.host().clipboard.clone().expect("a copy");
    // from the table's header row, column 0, to column 20 of the row two
    // below it: whole rows, then the part of the last that the drag covers
    let mut lines = copied.lines();
    assert_eq!(lines.next(), Some("│ cell     │ grid     │"));
    assert_eq!(lines.next(), Some("├──────────┼──────────┤"));
    let last = lines.next().expect("three rows");
    assert!(last.starts_with("│ 日本語   │ "), "{last:?}");
    assert!(last.chars().count() < "│ 日本語   │ ＡＢＣ   │".chars().count());
    assert_eq!(lines.next(), None);
}
