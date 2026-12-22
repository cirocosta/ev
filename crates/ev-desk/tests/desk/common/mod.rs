//! A headless rig: the real `Desk` on the scripted host, the null
//! presenter, the fixed-metrics shaper and a firehose with a fixed seed.

// each test file uses a different part of this module
#![allow(dead_code)]

pub mod approval_waits;
pub mod async_cards;
pub mod barrier;
pub mod connection_display;
pub mod credentials;
pub mod details_view;
pub mod events;
pub mod feed_mcp;
pub mod feed_wait_states;
pub mod held_catalog;
pub mod image_queue;
pub mod ink;
pub mod listed;
pub mod machine;
pub mod memory_cache;
pub mod memory_retarget;
pub mod missing_reason;
pub mod plan;
pub mod preview_expand;
pub mod rest;
pub mod screen;
pub mod settings_recovery;
pub mod side_rows;
pub mod size;
pub mod slots;
pub mod timeline;
pub mod views;
pub mod wait_failure;
pub mod wakes;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_desk::app::{Desk, Setup};
use ev_desk::showcase;
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::geom::Point;
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_host::{
    Appearance, Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, Script,
    WindowId, WindowOptions, code,
};
use ev_live::{Firehose, Params, SessionKey, Status};
use ev_ui::surface::Pool;
use ev_ui::{Context, Driver, NullPresenter, Theme};

/// The blobs a fixture session keeps, or why one cannot be loaded.
pub type Blobs = Arc<std::sync::Mutex<std::collections::HashMap<String, Blob>>>;

#[derive(Clone)]
pub struct Blob {
    session: Option<SessionKey>,
    answer: Result<Vec<u8>, String>,
}

thread_local! {
    /// The shells the next `with_bus_and_terminals` window gets.
    static TERMINALS: std::cell::RefCell<Option<Arc<dyn ev_live::TerminalSource>>> =
        const { std::cell::RefCell::new(None) };
}

pub type Rigged = Script<Driver<Desk, NullPresenter>>;

pub const WIDTH: f32 = 1200.0;
pub const HEIGHT: f32 = 800.0;

pub struct Rig {
    pub script: Rigged,
    pub window: WindowId,
    pub firehose: Arc<Firehose>,
    pub pool: Arc<Pool>,
    /// The image store the window and its renderer share.
    pub images: ev_draw::image::ImageStore,
    pub atlas: Atlas,
    links: Arc<std::sync::Mutex<Vec<String>>>,
}

/// A calm world: small, deterministic, nothing streams unless asked.
pub fn calm() -> Params {
    Params {
        seed: 3,
        sessions: 40,
        summary_changes_per_sec: 0.0,
        replay_events: 300,
        events_per_sec: 50.0,
        approval_every: 0,
        question_every: 0,
        client: "firehose".into(),
        rich: true,
    }
}

impl Rig {
    /// The standard showcase fixture, with the sidebar available for gestures.
    pub fn new(params: Params, follows: usize) -> Rig {
        let (mut setup, firehose) = showcase::setup(params, follows);
        setup.restored.sidebar_open = true;
        Self::with_setup(setup, firehose)
    }

    /// Like `new`, with the live stream held from the first moment. A
    /// `pause_live` after `new` races the stream: events generated before
    /// it, and not yet folded into the snapshot, still arrive. Held at the
    /// start, the stream stops exactly where its replay ends, whatever the
    /// machine's load.
    pub fn new_paused(params: Params, follows: usize) -> Rig {
        let (mut setup, firehose) = showcase::setup(params, follows);
        setup.restored.sidebar_open = true;
        firehose.pause_live();
        Self::with_setup(setup, firehose)
    }

    pub fn with_setup(setup: Setup, firehose: Arc<Firehose>) -> Rig {
        Self::with_setup_wakes(setup, firehose, None)
    }

    pub fn with_setup_wakes(
        setup: Setup,
        firehose: Arc<Firehose>,
        notifications: Option<&wakes::Notifications>,
    ) -> Rig {
        Self::with_setup_wakes_atlas(setup, firehose, notifications, Atlas::default())
    }

    pub fn with_setup_wakes_atlas(
        setup: Setup,
        firehose: Arc<Firehose>,
        notifications: Option<&wakes::Notifications>,
        atlas: Atlas,
    ) -> Rig {
        Self::with_setup_backend(setup, firehose, notifications, atlas, Arc::new(FixedShaper))
    }

    fn with_setup_backend(
        mut setup: Setup,
        firehose: Arc<Firehose>,
        notifications: Option<&wakes::Notifications>,
        atlas: Atlas,
        shaper: Arc<dyn Shaper>,
    ) -> Rig {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 16);
        // a store of this window alone: tests of one binary run together
        let images = setup
            .images
            .get_or_insert_with(ev_draw::image::ImageStore::new)
            .clone();
        let renderer =
            NullRenderer::new(arena.clone(), heap, atlas.clone()).with_images(images.clone());
        let mut pool = None;
        let links = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = Arc::clone(&links);
        // the data plane needs the host's waker before the driver exists
        let mut script = Script::with_waker(|waker| {
            let wake = waker.clone();
            let prepares = Arc::new(Pool::new(
                0,
                shaper.clone(),
                atlas.clone(),
                arena.clone(),
                Arc::new(move || wake.wake()),
            ));
            pool = Some(prepares.clone());
            let waker = match notifications {
                Some(notifications) => notifications.observe(waker),
                None => waker,
            };
            let context = Context {
                shaper: Arc::clone(&shaper),
                shapes: Arc::new(ShapeCache::new(1 << 22)),
                atlas: atlas.clone(),
                arena: arena.clone(),
                pool: prepares,
                scale: 2.0,
                waker,
                appearance: Appearance::Dark,
            };
            let mut desk = Desk::new(&context, setup);
            desk.set_opener(Box::new(move |url| {
                record.lock().expect("links").push(url.to_owned());
            }));
            let theme: Theme = desk.theme();
            let options = WindowOptions {
                size: (WIDTH, HEIGHT),
                ..WindowOptions::default()
            };
            Driver::new(
                desk,
                NullPresenter(renderer),
                shaper,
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
                size: (WIDTH, HEIGHT),
                scale: 2.0,
            },
        );
        let mut rig = Rig {
            script,
            window,
            firehose,
            pool: pool.expect("the driver created its prepare pool"),
            images,
            atlas,
            links,
        };
        rig.pump();
        rig
    }

    pub fn desk(&mut self) -> &mut Desk {
        self.script.handler_mut().app_mut()
    }

    /// Delivers pending wakes and draws frames until the window asks for
    /// no more; returns how many frames it drew.
    pub fn pump(&mut self) -> u32 {
        let mut drawn = 0;
        for _ in 0..400 {
            self.pool.run_pending(usize::MAX);
            self.script.wake_pending();
            if !self.script.frame(self.window) {
                break;
            }
            drawn += 1;
        }
        drawn
    }

    /// Advances one host frame without consuming a worker answer on a later frame.
    pub fn frame_once(&mut self) -> bool {
        self.pool.run_pending(usize::MAX);
        self.script.wake_pending();
        self.script.frame(self.window)
    }

    /// Pumps, with short sleeps for the runtime's threads, until `done`.
    pub fn settle(&mut self, what: &str, mut done: impl FnMut(&mut Desk) -> bool) {
        let started = Instant::now();
        loop {
            self.pump();
            if done(self.desk()) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "never settled: {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until the first listing arrived, the tabs are live and their
    /// rows are in view.
    pub fn ready(&mut self) {
        self.settle("live and drawn", |desk| {
            !desk.sidebar().is_empty()
                && desk.feed().is_none_or(|f| {
                    matches!(f.snapshot().status, Status::Live)
                        && f.view().layout().is_some_and(|l| {
                            !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
                        })
                })
        });
    }

    /// Asks for a frame without changing anything, as a test that moves a
    /// view directly must (the host's events would have asked).
    pub fn nudge(&mut self) -> u32 {
        self.send(Event::Visibility(true));
        self.pump()
    }

    pub fn frames(&self) -> u64 {
        self.script.frames_delivered(self.window)
    }

    pub fn send(&mut self, event: Event) {
        self.script.send(self.window, event);
    }

    /// Drags a range and releases through the native pointer event path.
    pub fn drag_text(&mut self, start: Point, end: Point) {
        for (kind, point) in [
            (PointerKind::Down, start),
            (PointerKind::Moved, end),
            (PointerKind::Up, end),
        ] {
            self.send(Event::Pointer(Pointer::new(kind, (point.x, point.y))));
            self.pump();
        }
    }

    /// A click at a window point.
    pub fn click(&mut self, x: f32, y: f32) {
        let at = |kind| {
            Event::Pointer(Pointer {
                kind,
                position: (x, y),
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: ev_host::Time::default(),
            })
        };
        self.send(Event::Pointer(Pointer::new(PointerKind::Moved, (x, y))));
        self.pump();
        self.send(at(PointerKind::Down));
        self.pump();
        self.send(at(PointerKind::Up));
        self.pump();
    }

    /// A click of the middle button at a window point.
    pub fn middle_click(&mut self, x: f32, y: f32) {
        let at = |kind| {
            Event::Pointer(Pointer {
                kind,
                position: (x, y),
                button: Some(Button::Other(2)),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: ev_host::Time::default(),
            })
        };
        self.send(Event::Pointer(Pointer::new(PointerKind::Moved, (x, y))));
        self.pump();
        self.send(at(PointerKind::Down));
        self.pump();
        self.send(at(PointerKind::Up));
        self.pump();
    }

    /// The rectangle of the node with this label, from the frame on
    /// screen, and the window's size.
    pub fn rect_of(&self, label: &str) -> Option<(f32, f32, f32, f32)> {
        let geometry = self.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|n| n.label() == label)
            .map(|n| {
                let r = n.rect();
                (r.x, r.y, r.w, r.h)
            })
    }

    /// The rectangles of every node with this label: a control and the
    /// text inside it share theirs.
    pub fn rects_of(&self, label: &str) -> Vec<(f32, f32, f32, f32)> {
        let geometry = self.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .filter(|n| n.label() == label)
            .map(|n| {
                let r = n.rect();
                (r.x, r.y, r.w, r.h)
            })
            .collect()
    }

    /// The window's size in points.
    pub fn window_size() -> (f32, f32) {
        (WIDTH, HEIGHT)
    }

    /// The centre of the node with this label, from the frame on screen.
    pub fn center_of(&self, label: &str) -> Option<Point> {
        let geometry = self.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|n| n.label() == label)
            .map(|n| {
                let r = n.rect();
                Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0)
            })
    }

    /// The point of a button on the feed's approval row that waits:
    /// found by probing the row for the hit region of the decision.
    pub fn decide_point(&mut self, approved: bool) -> Point {
        let started = Instant::now();
        // a feed that streams may have the row below the window
        let id = self.pending_approval_row();
        if let Some(id) = id {
            self.desk()
                .feed()
                .expect("feed")
                .view()
                .surface_mut()
                .reveal(id);
            self.pump();
        }
        loop {
            if let Some(at) = self.probe_decision(approved) {
                return at;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "no {approved} button on the approval row"
            );
            self.nudge();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The id of the last approval row that waits.
    fn pending_approval_row(&mut self) -> Option<u64> {
        use ev_live::RowBody;
        let feed = self.desk().feed().expect("feed");
        let rows = feed.snapshot().rows.clone();
        rows.iter()
            .filter(|r| matches!(&*r.body, RowBody::Approval(a) if a.decision == ev_live::row::model::Decision::Pending))
            .last()
            .map(|r| r.id.0)
    }

    fn probe_decision(&mut self, approved: bool) -> Option<Point> {
        let wanted = ev_desk::feed::hit::Hit::Decide(approved).id();
        let id = self.pending_approval_row()?;
        let feed = self.desk().feed().expect("feed");
        let surface = feed.view().surface();
        let rect = surface.row_rect(id)?;
        let mut y = rect.y + 2.0;
        while y < rect.y + rect.h {
            let mut x = rect.x + 2.0;
            while x < rect.x + rect.w {
                let at = Point::new(x, y);
                if surface
                    .hit(at)
                    .is_some_and(|h| h.id == id && h.hit == Some(wanted))
                {
                    return Some(at);
                }
                x += 3.0;
            }
            y += 3.0;
        }
        None
    }

    /// Clicks Approve (`true`) or Deny on the approval row that waits.
    pub fn decide(&mut self, approved: bool) {
        let at = self.decide_point(approved);
        self.click(at.x, at.y);
    }

    pub fn click_label(&mut self, label: &str) {
        let p = self
            .center_of(label)
            .unwrap_or_else(|| panic!("no node labelled {label:?}"));
        self.click(p.x, p.y);
    }

    /// Sample the scripted clipboard now, leaving the frame to the caller.
    pub fn queue_paste(&mut self, text: Option<&str>, image: Option<Vec<u8>>) {
        let host = self.script.host_mut();
        host.clipboard = text.map(str::to_owned);
        host.clipboard_image = image;
        self.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char('v'))
                .with_modifiers(Modifiers::META)
                .with_code(code::V),
        ));
    }

    pub fn key(&mut self, key: Key, modifiers: Modifiers, hardware: u16) {
        let event = KeyEvent::new(KeyState::Down, key)
            .with_modifiers(modifiers)
            .with_code(hardware);
        self.send(Event::Key(event));
        self.pump();
    }

    pub fn preview_shortcut(&mut self) {
        self.key(Key::char('v'), Modifiers::META | Modifiers::SHIFT, code::V);
    }

    /// Types text into whatever has the keyboard, as an input method would.
    pub fn type_text(&mut self, text: &str) {
        self.send(Event::Text(
            ev_host::TextEvent::Commit(text.to_owned()),
            ev_host::Time::default(),
        ));
        self.pump();
    }

    /// Presses and releases Enter, with or without Shift.
    pub fn enter(&mut self, shift: bool) {
        let modifiers = if shift {
            Modifiers::SHIFT
        } else {
            Modifiers::NONE
        };
        self.key(Key::Enter, modifiers, code::RETURN);
    }

    /// The links the window opened since `record_links`.
    pub fn opened(&mut self) -> Vec<String> {
        self.links.lock().expect("links").clone()
    }

    pub fn cmd(&mut self, c: char, hardware: u16) {
        self.key(Key::char(c), Modifiers::META, hardware);
    }
}

/// A finished session of one turn for each `(prompt, answer)`: what the
/// fixture source replays.
pub fn journal(turns: &[(&str, &str)]) -> String {
    journal_titled("", turns)
}

/// Like [`journal`], for a session called `title`.
pub fn journal_titled(title: &str, turns: &[(&str, &str)]) -> String {
    let head = serde_json::json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
        "id":"0123456789abcdef0123456789abcdef","cwd":"/w","incarnation":"fixture-life","title":title,"settings":{"model":"m","permissions":"ask"}}});
    format!("{head}\n{}", more_turns(0, turns))
}

/// The events of `turns` that follow the first `done` turns of a
/// [`journal`].
pub fn more_turns(done: usize, turns: &[(&str, &str)]) -> String {
    use serde_json::json;
    let mut lines = Vec::new();
    let mut seq = 1 + 5 * done;
    for (n, (prompt, answer)) in turns.iter().enumerate() {
        let n = done + n;
        let (input, turn) = (format!("i{n}"), format!("t{n}"));
        let mut push = |kind: &str, body: serde_json::Value| {
            seq += 1;
            let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
            line[kind.replace('.', "_")] = body;
            lines.push(line.to_string());
        };
        push(
            "input",
            json!({"id": input, "text": prompt, "mode": "queue"}),
        );
        push("turn.start", json!({"id": turn}));
        push(
            "message",
            json!({"role": "user", "text": prompt, "input": input}),
        );
        push("message", json!({"role": "assistant", "text": answer}));
        push(
            "turn.end",
            json!({"id": turn, "status": "done", "usage": {"input_tokens": 10, "output_tokens": 5}}),
        );
    }
    lines.join("\n")
}

/// The key of session `n` of the rig's firehose.
pub fn key_of(rig: &Rig, n: usize) -> SessionKey {
    rig.firehose.key(n).expect("session").clone()
}

pub fn digit(n: u8) -> (char, u16) {
    let hardware = [
        code::DIGIT_0,
        code::DIGIT_1,
        code::DIGIT_2,
        code::DIGIT_3,
        code::DIGIT_4,
        code::DIGIT_5,
        code::DIGIT_6,
        code::DIGIT_7,
        code::DIGIT_8,
        code::DIGIT_9,
    ];
    (char::from(b'0' + n), hardware[usize::from(n)])
}

/// A source that replays one journal into one session and then goes
/// live: the rows of a hand-made transcript, for tests that need a
/// link, a subagent or a question the firehose does not write. It records
/// the commands it is sent, and refuses the next ones when asked.
type ForkAnswer = Result<ev_live::Forked, ev_live::RequestError>;
pub type ForkCalls = Arc<
    std::sync::Mutex<
        Vec<(
            SessionKey,
            ev_live::ForkRequest,
            Option<tokio::sync::oneshot::Sender<ForkAnswer>>,
        )>,
    >,
>;

type RetireFollow = Arc<std::sync::Mutex<Option<Box<dyn Fn() + Send + Sync>>>>;

pub struct Fixture {
    retire_follow: RetireFollow,
    pub forks: ForkCalls,
    pub events: Vec<ev_protocol::Event>,
    pub commands: Arc<std::sync::Mutex<Vec<ev_live::Command>>>,
    /// How many commands reached the source, held ones included.
    pub entered: Arc<std::sync::atomic::AtomicUsize>,
    /// Errors for the next commands, front first; empty: accept.
    pub refusals: Arc<std::sync::Mutex<std::collections::VecDeque<ev_live::RequestError>>>,
    /// While set, reads of the journal fail with it.
    pub unreadable: Arc<std::sync::Mutex<Option<String>>>,
    title_receipt: Arc<std::sync::Mutex<Option<ev_protocol::command::TitleEdit>>>,
    plan_receipt: Arc<std::sync::Mutex<Option<ev_protocol::command::Accepted>>>,
    plan_queue_error: Arc<std::sync::Mutex<Option<ev_live::RequestError>>>,
    /// The client that controls the session, as the live frame says.
    pub controller: String,
    /// While set, commands wait before they are answered.
    pub hold: Arc<std::sync::atomic::AtomicBool>,
    /// While set, an interrupt waits before it is answered and other
    /// commands do not: an unrelated command that stays pending.
    pub stall: Arc<std::sync::atomic::AtomicBool>,
    /// Events the server records after the replay: `Bus::append` fills it.
    pub later: Arc<std::sync::Mutex<Vec<ev_live::Signal>>>,
    /// The lines of those events, which the journal also has.
    appended: Arc<std::sync::Mutex<Vec<u8>>>,
    /// The blobs the session keeps, by reference; a blob not in it yet is
    /// waited for.
    pub blobs: Blobs,
    /// The journals of other sessions the source serves, by session id:
    /// the children a parent shows inline.
    pub children: std::collections::HashMap<String, Vec<ev_protocol::Event>>,
    /// The text of every fact the memory store kept.
    pub facts: Arc<std::sync::Mutex<Vec<String>>>,
    /// The server reports its machine's host to a machine page's poll;
    /// unset, the poll is refused, as by a source that has no servers.
    pub host: Arc<std::sync::atomic::AtomicBool>,
    /// The folder listings asked for, each waiting for `Bus::answer_dir`.
    pub dirs: Dirs,
    pub dir_polled: Arc<std::sync::Mutex<Vec<(SessionKey, String)>>>,
    pub status_paths: Arc<std::sync::Mutex<Vec<String>>>,
    /// The file reads and saves asked for, each waiting for
    /// `Bus::answer_read` or `Bus::answer_save`.
    pub files: Files,
    pub retired_file_session: Arc<std::sync::Mutex<Option<SessionKey>>>,
    pub git: GitAsks,
    /// The images the source took: name, content type, length.
    pub uploaded: Arc<std::sync::Mutex<Vec<(SessionKey, ev_live::Image)>>>,
    /// How many uploads reached the source, held ones included.
    pub upload_entered: Arc<std::sync::atomic::AtomicUsize>,
    /// While set, an upload has sent half of its bytes and waits.
    pub upload_hold: Arc<std::sync::atomic::AtomicBool>,
    /// Reasons for the next uploads to fail, front first.
    pub upload_refusals: Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    /// Reasons for the uploads of an image of this name to fail.
    pub upload_refusals_named: Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
}

/// One file request the source received.
pub struct FileAsk {
    pub session: SessionKey,
    /// The path of the file in the workspace.
    pub path: String,
    /// For a save: the text and the version it named.
    pub save: Option<(String, String)>,
    read: Option<tokio::sync::oneshot::Sender<ev_live::OpenFile>>,
    saved: Option<tokio::sync::oneshot::Sender<Result<ev_live::FileContent, ev_live::SaveError>>>,
}

/// File requests asked for and not answered, in the order they arrived.
pub type Files = Arc<std::sync::Mutex<Vec<FileAsk>>>;

pub type GitAsks = Arc<std::sync::Mutex<Vec<GitAsk>>>;

pub struct GitAsk {
    pub query: ev_protocol::git_review::Query,
    pub reply: Option<
        tokio::sync::oneshot::Sender<
            Result<ev_protocol::git_review::Answer, ev_live::RequestError>,
        >,
    >,
}

/// Folder listings asked for and not answered: the path, and where to
/// answer.
pub type Dirs = Arc<std::sync::Mutex<Vec<(String, Option<DirAnswer>)>>>;
type DirAnswer =
    tokio::sync::oneshot::Sender<Result<ev_live::DirectoryListing, ev_live::RequestError>>;

impl Fixture {
    pub(super) fn bus(&self) -> Bus {
        Bus {
            retire_follow: Arc::clone(&self.retire_follow),
            forks: Arc::clone(&self.forks),
            hold: Arc::clone(&self.hold),
            stall: Arc::clone(&self.stall),
            commands: Arc::clone(&self.commands),
            entered: Arc::clone(&self.entered),
            refusals: Arc::clone(&self.refusals),
            unreadable: Arc::clone(&self.unreadable),
            title_receipt: Arc::clone(&self.title_receipt),
            plan_receipt: Arc::clone(&self.plan_receipt),
            plan_queue_error: Arc::clone(&self.plan_queue_error),
            later: Arc::clone(&self.later),
            appended: Arc::clone(&self.appended),
            blobs: Arc::clone(&self.blobs),
            facts: Arc::clone(&self.facts),
            host: Arc::clone(&self.host),
            dirs: Arc::clone(&self.dirs),
            dir_polled: Arc::clone(&self.dir_polled),
            status_paths: Arc::clone(&self.status_paths),
            files: Arc::clone(&self.files),
            retired_file_session: Arc::clone(&self.retired_file_session),
            git: Arc::clone(&self.git),
            uploaded: Arc::clone(&self.uploaded),
            upload_entered: Arc::clone(&self.upload_entered),
            upload_hold: Arc::clone(&self.upload_hold),
            upload_refusals: Arc::clone(&self.upload_refusals),
            upload_refusals_named: Arc::clone(&self.upload_refusals_named),
        }
    }

    /// The journal in `lines` (one event of JSON each).
    pub fn parse(lines: &str) -> Self {
        Self {
            retire_follow: Arc::default(),
            events: lines
                .lines()
                .map(|line| serde_json::from_str(line).expect("an event"))
                .collect(),
            forks: Arc::default(),
            commands: Arc::default(),
            entered: Arc::default(),
            refusals: Arc::default(),
            unreadable: Arc::default(),
            title_receipt: Arc::default(),
            plan_receipt: Arc::default(),
            plan_queue_error: Arc::default(),
            controller: String::new(),
            hold: Arc::default(),
            stall: Arc::default(),
            later: Arc::default(),
            appended: Arc::default(),
            blobs: Arc::default(),
            children: std::collections::HashMap::new(),
            facts: Arc::default(),
            host: Arc::default(),
            dirs: Arc::default(),
            dir_polled: Arc::default(),
            status_paths: Arc::default(),
            files: Arc::default(),
            retired_file_session: Arc::default(),
            git: Arc::default(),
            uploaded: Arc::default(),
            upload_entered: Arc::default(),
            upload_hold: Arc::default(),
            upload_refusals: Arc::default(),
            upload_refusals_named: Arc::default(),
        }
    }
}

// These in-memory sources record commands without a transport. Opt in
// explicitly so that real sources cannot drop a binding by default.
macro_rules! record_bound_commands {
    () => {
        fn request_submit(
            &self,
            session: ev_live::SessionKey,
            command: ev_live::Command,
            _: ev_live::SubmitBinding,
        ) -> ev_live::BoxFuture<
            'static,
            Result<Option<ev_protocol::command::Accepted>, ev_live::RequestError>,
        > {
            if let ev_live::Command::Planning { enabled } = command {
                return self.request_planning(session, enabled);
            }
            let answer = self.request(session, command);
            Box::pin(async move { answer.await.map(|()| None) })
        }
    };
}
pub(crate) use record_bound_commands;

// Wrappers keep the same planning receipts and bound requests as Fixture.
macro_rules! forward_fixture_commands {
    () => {
        fn request(
            &self,
            session: ev_live::SessionKey,
            command: ev_live::Command,
        ) -> ev_live::BoxFuture<'static, Result<(), ev_live::RequestError>> {
            self.fixture.request(session, command)
        }

        fn request_submit(
            &self,
            session: ev_live::SessionKey,
            command: ev_live::Command,
            binding: ev_live::SubmitBinding,
        ) -> ev_live::BoxFuture<
            'static,
            Result<Option<ev_protocol::command::Accepted>, ev_live::RequestError>,
        > {
            self.fixture.request_submit(session, command, binding)
        }
    };
}
pub(crate) use forward_fixture_commands;

impl ev_live::Source for Fixture {
    fn transcript_route(
        &self,
        _machine: &str,
        origin: &ev_live::DirectoryRoute,
    ) -> Option<ev_live::DirectoryRoute> {
        Some(origin.clone())
    }

    fn records(
        &self,
        session: SessionKey,
        _expected: String,
        _route: ev_live::DirectoryRoute,
        after: u64,
    ) -> ev_live::BoxFuture<'static, Result<bytes::Bytes, ev_live::RequestError>> {
        if let Some(why) = self.unreadable.lock().unwrap().clone() {
            return Box::pin(async move { Err(ev_live::RequestError::new(&why)) });
        }
        let mut lines = Vec::new();
        let child = self.children.get(&*session.id);
        for event in child.unwrap_or(&self.events) {
            serde_json::to_writer(&mut lines, event).expect("an event");
            lines.push(b'\n');
        }
        if child.is_none() {
            lines.extend_from_slice(&self.appended.lock().unwrap());
        }
        // one line a page, so that every test pages
        let next = lines.split_inclusive(|&byte| byte == b'\n').find(|line| {
            let event: serde_json::Value = serde_json::from_slice(line).expect("an event");
            event["seq"].as_u64().is_some_and(|seq| seq > after)
        });
        let page = bytes::Bytes::copy_from_slice(next.unwrap_or_default());
        Box::pin(async { Ok(page) })
    }

    fn fork(
        &self,
        source: SessionKey,
        request: ev_live::ForkRequest,
    ) -> ev_live::BoxFuture<'static, ForkAnswer> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.forks.lock().unwrap().push((source, request, Some(tx)));
        Box::pin(async {
            rx.await
                .unwrap_or_else(|_| Err(ev_live::RequestError::new("no fixture answer")))
        })
    }

    fn git_review(
        &self,
        _machine: Arc<str>,
        query: ev_protocol::git_review::Query,
    ) -> ev_live::BoxFuture<'static, Result<ev_protocol::git_review::Answer, ev_live::RequestError>>
    {
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.git.lock().unwrap().push(GitAsk {
            query,
            reply: Some(reply),
        });
        Box::pin(async move {
            answer
                .await
                .unwrap_or_else(|_| Err(ev_live::RequestError::new("no reply")))
        })
    }

    fn follow(
        &self,
        session: SessionKey,
        _after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let events = self
            .children
            .get(&*session.id)
            .unwrap_or(&self.events)
            .clone();
        let controller = self.controller.clone();
        let later = Arc::clone(&self.later);
        let retire_follow = Arc::clone(&self.retire_follow);
        Box::pin(async move {
            let (origin, retire) = ev_live::DirectoryRoute::staged();
            *retire_follow.lock().unwrap() = Some(Box::new(retire));
            let mut signals = vec![
                ev_live::Signal::Connected,
                ev_live::Signal::FollowOrigin(Arc::new(origin)),
                ev_live::Signal::Lineage("fixture".into()),
            ];
            signals.extend(
                events
                    .into_iter()
                    .map(|e| ev_live::Signal::Event(Box::new(e))),
            );
            let live: ev_protocol::Event = serde_json::from_value(serde_json::json!({
                "seq": 0, "time": "2026-10-18T12:00:00+02:00", "type": "live",
                "live": {"status": {"activity": ""}, "controller": controller, "text": ""}}))
            .expect("live");
            signals.push(ev_live::Signal::Event(Box::new(live)));
            let _ = out.send(ev_live::Batch::now(signals)).await;
            // what the server records from now on
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
                }
                let more: Vec<_> = std::mem::take(&mut *later.lock().expect("later"));
                if !more.is_empty() {
                    let _ = out.send(ev_live::Batch::now(more)).await;
                }
            }
        })
    }

    fn request(
        &self,
        _session: SessionKey,
        command: ev_live::Command,
    ) -> ev_live::BoxFuture<'static, Result<(), ev_live::RequestError>> {
        let (commands, refusals) = (Arc::clone(&self.commands), Arc::clone(&self.refusals));
        let (hold, stall) = (Arc::clone(&self.hold), Arc::clone(&self.stall));
        let entered = Arc::clone(&self.entered);
        let plan_queue_error = Arc::clone(&self.plan_queue_error);
        Box::pin(async move {
            entered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let stalls = |command: &ev_live::Command| {
                matches!(command, ev_live::Command::Interrupt { .. })
                    && stall.load(std::sync::atomic::Ordering::SeqCst)
            };
            while hold.load(std::sync::atomic::Ordering::SeqCst) || stalls(&command) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let plan_queue = matches!(command, ev_live::Command::PlanQueue { .. });
            commands.lock().expect("commands").push(command);
            if plan_queue
                && let Some(error) = plan_queue_error.lock().expect("plan queue error").take()
            {
                return Err(error);
            }
            match refusals.lock().expect("refusals").pop_front() {
                Some(error) => Err(error),
                None => Ok(()),
            }
        })
    }

    record_bound_commands!();

    fn request_planning(
        &self,
        session: SessionKey,
        enabled: bool,
    ) -> ev_live::BoxFuture<
        'static,
        Result<Option<ev_protocol::command::Accepted>, ev_live::RequestError>,
    > {
        let receipt = Arc::clone(&self.plan_receipt);
        let answer = self.request(session, ev_live::Command::Planning { enabled });
        Box::pin(async move {
            answer.await?;
            Ok(receipt.lock().expect("plan receipt").take())
        })
    }

    fn request_with_title_receipt(
        &self,
        session: SessionKey,
        command: ev_live::Command,
    ) -> ev_live::BoxFuture<
        'static,
        Result<Option<ev_protocol::command::TitleEdit>, ev_live::RequestError>,
    > {
        let receipt = Arc::clone(&self.title_receipt);
        let answer = self.request(session, command);
        Box::pin(async move {
            answer.await?;
            Ok(receipt.lock().expect("title receipt").take())
        })
    }

    /// An upload reports half of its bytes, waits while the test holds
    /// uploads, then fails with the next refusal or is kept as
    /// `blob-N`.
    fn upload(
        &self,
        session: SessionKey,
        image: ev_live::Image,
        progress: Arc<dyn Fn(usize) + Send + Sync>,
        _: ev_live::SubmitBinding,
    ) -> ev_live::BoxFuture<'static, Result<ev_protocol::Attachment, ev_live::UploadError>> {
        let (uploaded, entered) = (Arc::clone(&self.uploaded), Arc::clone(&self.upload_entered));
        let (hold, refusals) = (
            Arc::clone(&self.upload_hold),
            Arc::clone(&self.upload_refusals),
        );
        let named = Arc::clone(&self.upload_refusals_named);
        Box::pin(async move {
            entered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            progress(image.bytes.len() / 2);
            while hold.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let by_name = named.lock().expect("named").get(&image.name).cloned();
            if let Some(reason) = by_name.or_else(|| refusals.lock().expect("refusals").pop_front())
            {
                return Err(ev_live::UploadError::Failed {
                    name: image.name.into(),
                    reason: reason.into(),
                });
            }
            progress(image.bytes.len());
            let mut kept = uploaded.lock().expect("uploaded");
            let attachment = ev_protocol::Attachment {
                reference: format!("blob-{}", kept.len() + 1),
                name: String::new(),
                mime: image.mime.clone(),
                size: image.bytes.len() as u64,
                width: 0,
                height: 0,
            };
            kept.push((session, image));
            Ok(attachment)
        })
    }

    /// The machine's host while `host` is set; refused otherwise.
    fn info(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_client::Info, ev_live::RequestError>> {
        let host = self.host.load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if !host {
                return Err(ev_live::RequestError::new(
                    "this source has no server information",
                ));
            }
            let info = serde_json::json!({
                "api": ev_protocol::API, "name": "alpha", "build": "2026.11.1",
                "defaults": {}, "sessions_directory": "/tmp/ev",
                "host": {"os": "macos", "arch": "arm64", "cpus": 8, "load1": 2.5,
                    "mem_total": 16u64 << 30, "mem_available": 4u64 << 30,
                    "uptime": 90_000, "shells": 1,
                    "disk": {"path": "/", "total": 100u64 << 30, "available": 25u64 << 30}},
            });
            Ok(serde_json::from_value(info).expect("an info"))
        })
    }

    fn machine_report(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_client::MachineReport, ev_live::RequestError>> {
        Box::pin(async { Ok(ev_client::MachineReport::default()) })
    }

    /// A fact added is kept as written; it waits while commands are held
    /// and is refused with the next refusal, as a command is. A listing
    /// answers the kept facts as the session's, at once: it neither waits
    /// nor takes a refusal meant for a write.
    fn memory(
        &self,
        _machine: Arc<str>,
        request: ev_live::MemoryRequest,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::MemoryAnswer, ev_live::RequestError>> {
        let (hold, refusals) = (Arc::clone(&self.hold), Arc::clone(&self.refusals));
        let facts = Arc::clone(&self.facts);
        Box::pin(async move {
            let kept = |session: &str| {
                let facts = facts.lock().expect("facts");
                let facts = facts
                    .iter()
                    .enumerate()
                    .map(|(at, text)| ev_protocol::Fact {
                        id: format!("f{}", at + 1),
                        level: ev_protocol::LEVEL_SESSION.into(),
                        scope: session.into(),
                        text: text.clone(),
                        ..ev_protocol::Fact::default()
                    })
                    .collect();
                ev_live::MemoryList {
                    facts,
                    ..ev_live::MemoryList::default()
                }
            };
            match &request {
                ev_live::MemoryRequest::Session(session) => {
                    return Ok(ev_live::MemoryAnswer::List(Arc::new(kept(session))));
                }
                ev_live::MemoryRequest::Scope { .. } => {
                    return Ok(ev_live::MemoryAnswer::List(Arc::default()));
                }
                ev_live::MemoryRequest::Proposals => {
                    return Ok(ev_live::MemoryAnswer::Proposals(Arc::from(Vec::new())));
                }
                _ => {}
            }
            while hold.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            if let Some(error) = refusals.lock().expect("refusals").pop_front() {
                return Err(error);
            }
            match request {
                ev_live::MemoryRequest::Add(draft) => {
                    let id = {
                        let mut facts = facts.lock().expect("facts");
                        facts.push(draft.text.clone());
                        format!("f{}", facts.len())
                    };
                    Ok(ev_live::MemoryAnswer::Fact(Arc::new(ev_protocol::Fact {
                        id,
                        level: draft.level,
                        scope: draft.scope,
                        text: draft.text,
                        ..ev_protocol::Fact::default()
                    })))
                }
                _ => Err(ev_live::RequestError::new("this source keeps no memory")),
            }
        })
    }

    fn file_status(
        &self,
        _session: SessionKey,
        path: String,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::DirectoryStatus, ev_live::RequestError>> {
        self.status_paths
            .lock()
            .expect("status paths")
            .push(path.clone());
        Box::pin(async move {
            Ok(ev_live::DirectoryStatus {
                path,
                entries: [("README".into(), "M".into())].into(),
            })
        })
    }

    /// A listing waits until the test answers it.
    fn list_dir(
        &self,
        session: SessionKey,
        path: String,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::DirectoryListing, ev_live::RequestError>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.dirs
            .lock()
            .expect("dirs")
            .push((path.clone(), Some(tx)));
        let polled = Arc::clone(&self.dir_polled);
        Box::pin(async move {
            polled.lock().expect("polled dirs").push((session, path));
            rx.await
                .unwrap_or_else(|_| Err(ev_live::RequestError::new("nobody answered")))
        })
    }

    /// A read waits until the test answers it.
    fn read_file(
        &self,
        session: SessionKey,
        path: String,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::FileContent, ev_live::FileReadError>> {
        let open = self.open_file(session, path);
        Box::pin(async move { open.await.map(|(file, _)| file) })
    }

    fn open_file(
        &self,
        session: SessionKey,
        path: String,
    ) -> ev_live::BoxFuture<'static, ev_live::OpenFile> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.files.lock().expect("files").push(FileAsk {
            session,
            path,
            save: None,
            read: Some(tx),
            saved: None,
        });
        Box::pin(async move {
            rx.await
                .unwrap_or_else(|_| Err(ev_live::RequestError::new("nobody answered").into()))
        })
    }

    /// A save waits until the test answers it.
    fn save_file(
        &self,
        session: SessionKey,
        file: ev_live::FileContent,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::FileContent, ev_live::SaveError>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let retired = self.retired_file_session.lock().unwrap().as_ref() == Some(&session);
        self.files.lock().expect("files").push(FileAsk {
            session,
            path: file.path.clone(),
            save: Some((file.content, file.version)),
            read: None,
            saved: Some(tx),
        });
        Box::pin(async move {
            if retired {
                return Err(ev_live::SaveError::Refused {
                    code: "not_found".into(),
                    message: "session retired".into(),
                });
            }
            rx.await
                .unwrap_or_else(|_| Err(ev_live::RequestError::new("nobody answered").into()))
        })
    }

    fn blob(
        &self,
        session: SessionKey,
        reference: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<Arc<[u8]>, ev_live::RequestError>> {
        let blobs = Arc::clone(&self.blobs);
        Box::pin(async move {
            for _ in 0..4000 {
                let held = blobs.lock().expect("blobs").get(&*reference).cloned();
                match held {
                    Some(blob) => {
                        if blob.session.is_some_and(|owner| owner != session) {
                            return Err(ev_live::RequestError::new("no blob in that session"));
                        }
                        return blob
                            .answer
                            .map(Arc::from)
                            .map_err(|why| ev_live::RequestError::new(&why));
                    }
                    None => tokio::time::sleep(std::time::Duration::from_millis(5)).await,
                }
            }
            Err(ev_live::RequestError::new("no such blob"))
        })
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        _out: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn models(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::Models, ev_live::RequestError>> {
        Box::pin(async { Ok(models()) })
    }
}

/// What the fixture's server offers the pickers.
pub fn models() -> ev_live::Models {
    let list = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    ev_live::Models {
        models: list(&["gpt-a", "gpt-b"]),
        efforts: list(&["minimal", "low", "medium", "high"]),
        providers: vec![
            ev_live::Provider {
                name: "codex".into(),
                models: list(&["gpt-a", "gpt-b"]),
                efforts: None,
                ..Default::default()
            },
            ev_live::Provider {
                name: "claude".into(),
                models: list(&["opus"]),
                efforts: Some(list(&["low", "medium", "high"])),
                ..Default::default()
            },
        ],
    }
}

/// The handles of a fixture's recorded commands and refusals.
pub struct Bus {
    retire_follow: RetireFollow,
    pub forks: ForkCalls,
    pub hold: Arc<std::sync::atomic::AtomicBool>,
    pub stall: Arc<std::sync::atomic::AtomicBool>,
    pub commands: Arc<std::sync::Mutex<Vec<ev_live::Command>>>,
    pub entered: Arc<std::sync::atomic::AtomicUsize>,
    pub refusals: Arc<std::sync::Mutex<std::collections::VecDeque<ev_live::RequestError>>>,
    title_receipt: Arc<std::sync::Mutex<Option<ev_protocol::command::TitleEdit>>>,
    plan_receipt: Arc<std::sync::Mutex<Option<ev_protocol::command::Accepted>>>,
    plan_queue_error: Arc<std::sync::Mutex<Option<ev_live::RequestError>>>,
    pub later: Arc<std::sync::Mutex<Vec<ev_live::Signal>>>,
    appended: Arc<std::sync::Mutex<Vec<u8>>>,
    pub blobs: Blobs,
    pub facts: Arc<std::sync::Mutex<Vec<String>>>,
    pub dirs: Dirs,
    pub dir_polled: Arc<std::sync::Mutex<Vec<(SessionKey, String)>>>,
    pub status_paths: Arc<std::sync::Mutex<Vec<String>>>,
    pub files: Files,
    pub retired_file_session: Arc<std::sync::Mutex<Option<SessionKey>>>,
    pub git: GitAsks,
    pub uploaded: Arc<std::sync::Mutex<Vec<(SessionKey, ev_live::Image)>>>,
    pub upload_entered: Arc<std::sync::atomic::AtomicUsize>,
    pub upload_hold: Arc<std::sync::atomic::AtomicBool>,
    pub upload_refusals: Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    pub upload_refusals_named: Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    /// See `Fixture::host`.
    pub host: Arc<std::sync::atomic::AtomicBool>,
    pub unreadable: Arc<std::sync::Mutex<Option<String>>>,
}

impl Bus {
    pub fn retire_follow(&self) {
        self.retire_follow
            .lock()
            .unwrap()
            .as_ref()
            .expect("a live follow")();
    }

    /// The file requests received so far, in order: `(path, save)`.
    pub fn file_calls(&self) -> Vec<(String, Option<(String, String)>)> {
        let files = self.files.lock().expect("files");
        files
            .iter()
            .map(|ask| (ask.path.clone(), ask.save.clone()))
            .collect()
    }

    /// Answers the `n`th file request, a read, with the text and version
    /// of the file, or why there is none.
    pub fn answer_read(&self, n: usize, answer: Result<(&str, &str), ev_live::FileReadError>) {
        self.answer_open(n, answer, None);
    }

    pub fn answer_open(
        &self,
        n: usize,
        answer: Result<(&str, &str), ev_live::FileReadError>,
        head: Option<ev_live::DeferredHead>,
    ) {
        let mut files = self.files.lock().expect("files");
        let ask = &mut files[n];
        let tx = ask.read.take().expect("a read, answered once");
        let path = ask.path.clone();
        let _ = tx.send(answer.map(|(text, version)| {
            (
                ev_live::FileContent {
                    path,
                    content: text.to_owned(),
                    version: version.to_owned(),
                    git_head: None,
                },
                head,
            )
        }));
    }

    /// Answers the `n`th file request, a save: the new version, or why not.
    pub fn answer_save(&self, n: usize, answer: Result<&str, ev_live::SaveError>) {
        let mut files = self.files.lock().expect("files");
        let ask = &mut files[n];
        let tx = ask.saved.take().expect("a save, answered once");
        let text = ask.save.clone().map(|(text, _)| text).unwrap_or_default();
        let path = ask.path.clone();
        let _ = tx.send(answer.map(|version| ev_live::FileContent {
            path,
            content: text,
            version: version.to_owned(),
            git_head: None,
        }));
    }

    /// Fails every upload of an image called `name` with `why`.
    pub fn refuse_upload_of(&self, name: &str, why: &str) {
        self.upload_refusals_named
            .lock()
            .expect("named")
            .insert(name.to_owned(), why.to_owned());
    }

    /// The images the source took, in order: name, content type, length.
    pub fn uploads(&self) -> Vec<(String, String, usize)> {
        self.uploaded
            .lock()
            .expect("uploaded")
            .iter()
            .map(|(_, image)| (image.name.clone(), image.mime.clone(), image.bytes.len()))
            .collect()
    }

    pub fn last_upload(&self) -> Option<(SessionKey, ev_live::Image)> {
        self.uploaded.lock().expect("uploaded").last().cloned()
    }

    /// Makes uploads wait (`true`) after half their bytes, or finish.
    pub fn hold_uploads(&self, on: bool) {
        self.upload_hold
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Fails the next upload with `why`.
    pub fn refuse_upload(&self, why: &str) {
        self.upload_refusals
            .lock()
            .expect("refusals")
            .push_back(why.to_owned());
    }

    /// How many uploads have reached the source, held or not.
    pub fn uploads_entered(&self) -> usize {
        self.upload_entered
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The folders asked for so far, in order.
    pub fn dir_calls(&self) -> Vec<String> {
        let dirs = self.dirs.lock().expect("dirs");
        dirs.iter().map(|(path, _)| path.clone()).collect()
    }

    /// Answers the `n`th listing asked for: the names it holds (a
    /// trailing `/` marks a folder), or why there is none.
    pub fn answer_dir(&self, n: usize, answer: Result<&[&str], &str>) {
        self.answer_dir_cut(n, answer, false);
    }

    pub fn answer_dir_cut(&self, n: usize, answer: Result<&[&str], &str>, truncated: bool) {
        self.answer_listing(n, answer, truncated, false);
    }

    pub fn answer_listing(
        &self,
        n: usize,
        answer: Result<&[&str], &str>,
        truncated: bool,
        git_deferred: bool,
    ) {
        let mut dirs = self.dirs.lock().expect("dirs");
        let (path, tx) = &mut dirs[n];
        let tx = tx.take().expect("answered once");
        let answer = answer
            .map(|names| ev_live::DirectoryListing {
                path: path.clone(),
                entries: names
                    .iter()
                    .map(|name| ev_protocol::FileEntry {
                        name: name.trim_end_matches('/').to_owned(),
                        directory: name.ends_with('/'),
                        git_status: String::new(),
                    })
                    .collect(),
                truncated,
                git_deferred,
            })
            .map_err(ev_live::RequestError::new);
        let _ = tx.send(answer);
    }

    /// The facts the memory store kept, in order.
    pub fn facts(&self) -> Vec<String> {
        self.facts.lock().expect("facts").clone()
    }

    /// Makes the session keep `bytes` as blob `reference`.
    pub fn set_blob(&self, reference: &str, bytes: Vec<u8>) {
        self.put_blob(reference, None, Ok(bytes));
    }

    /// Serves the blob only through its owning session.
    pub fn set_blob_for(&self, session: SessionKey, reference: &str, bytes: Vec<u8>) {
        self.put_blob(reference, Some(session), Ok(bytes));
    }

    /// Makes a load of blob `reference` fail with `why`.
    pub fn fail_blob(&self, reference: &str, why: &str) {
        self.put_blob(reference, None, Err(why.to_owned()));
    }

    fn put_blob(
        &self,
        reference: &str,
        session: Option<SessionKey>,
        answer: Result<Vec<u8>, String>,
    ) {
        self.blobs
            .lock()
            .expect("blobs")
            .insert(reference.to_owned(), Blob { session, answer });
    }

    /// Has the server record `lines` (one event of JSON each) now.
    pub fn append(&self, lines: &str) {
        let events = lines.lines().map(|line| {
            ev_live::Signal::Event(Box::new(serde_json::from_str(line).expect("an event")))
        });
        self.later.lock().expect("later").extend(events);
        let mut appended = self.appended.lock().expect("appended");
        for line in lines.lines() {
            appended.extend_from_slice(line.as_bytes());
            appended.push(b'\n');
        }
    }

    /// Publish a new live route for the same listed session.
    pub fn replace_follow_owner(&self) {
        let (origin, retire) = ev_live::DirectoryRoute::staged();
        let previous = self.retire_follow.lock().unwrap().take();
        *self.retire_follow.lock().unwrap() = Some(Box::new(move || {
            if let Some(previous) = &previous {
                previous();
            }
            retire();
        }));
        self.later
            .lock()
            .expect("later")
            .push(ev_live::Signal::FollowOrigin(Arc::new(origin)));
    }

    /// Advance the running four-event `idle` fixture from t1 to t2.
    pub fn append_replacement_turn(&self) {
        self.append(concat!(
            r#"{"seq":5,"time":"2026-10-18T10:00:02Z","type":"turn.end","turn_end":{"id":"t1","status":"done"}}"#, "\n",
            r#"{"seq":6,"time":"2026-10-18T10:00:03Z","type":"turn.start","turn_start":{"id":"t2"}}"#
        ));
    }

    pub fn replace_running_turn(&self, rig: &mut Rig) {
        self.append_replacement_turn();
        rig.settle("replacement turn", |desk| {
            desk.feed()
                .is_some_and(|f| f.facts().open_turn.as_deref() == Some("t2"))
        });
    }

    /// Drops the session's connection, or brings it back.
    pub fn connection(&self, up: bool) {
        let mut later = self.later.lock().expect("later");
        if up {
            let (origin, _) = ev_live::DirectoryRoute::staged();
            later.push(ev_live::Signal::Connected);
            later.push(ev_live::Signal::FollowOrigin(Arc::new(origin)));
            later.push(ev_live::Signal::Lineage("fixture".into()));
            later.push(ev_live::Signal::Event(Box::new(
                serde_json::from_value(serde_json::json!({
                    "seq": 0, "time": "2026-10-18T12:00:00+02:00", "type": "live",
                    "live": {"status": {"activity": ""}, "controller": "", "text": ""}}))
                .expect("live"),
            )));
        } else {
            later.push(ev_live::Signal::Lost("connection refused".into()));
        }
    }

    /// The commands received so far.
    pub fn sent(&self) -> Vec<ev_live::Command> {
        self.commands.lock().expect("commands").clone()
    }

    /// Waits until `n` commands have reached the source, held or not:
    /// the per-session worker has taken them off its queue.
    pub fn await_entered(&self, n: usize) {
        let started = std::time::Instant::now();
        while self.entered.load(std::sync::atomic::Ordering::SeqCst) < n {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(20),
                "the source never received {n} commands"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// Makes commands wait (`true`) or answer (`false`).
    pub fn hold(&self, on: bool) {
        self.hold.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Makes interrupts wait (`true`) or answer (`false`) while other
    /// commands answer.
    pub fn stall_stops(&self, on: bool) {
        self.stall.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Refuses the next command with `why`.
    pub fn refuse(&self, why: &str) {
        self.fail(ev_live::RequestError::new(why));
    }

    pub fn fail_plan_queue(&self, error: ev_live::RequestError) {
        *self.plan_queue_error.lock().expect("plan queue error") = Some(error);
    }

    pub fn plan_receipt(&self, seq: u64, lineage: &str) {
        *self.plan_receipt.lock().expect("plan receipt") = Some(ev_protocol::command::Accepted {
            seq,
            lineage: Some(lineage.into()),
            ..Default::default()
        });
    }

    pub fn title_receipt(&self, title: ev_protocol::command::TitleEdit) {
        *self.title_receipt.lock().expect("title receipt") = Some(title);
    }

    /// Refuses the next command because `client` controls the session,
    /// as the client source reports it.
    pub fn refuse_control(&self, client: &str) {
        self.fail(ev_live::RequestError::NotController {
            controller: client.into(),
        });
    }

    /// Refuses the next command with `error`.
    pub fn fail(&self, error: ev_live::RequestError) {
        self.refusals.lock().expect("refusals").push_back(error);
    }
}

impl Rig {
    /// A rig whose one tab follows `journal`.
    pub fn with_journal(journal: &str) -> Rig {
        Self::with_bus(journal).0
    }

    /// Like `with_journal`, and the handles of the commands it is sent.
    pub fn with_bus(journal: &str) -> (Rig, Bus) {
        Self::with_control(journal, "")
    }

    /// Like `with_bus`, with a deterministic text backend supplied by the test.
    pub fn with_bus_and_shaper(journal: &str, shaper: Arc<dyn Shaper>) -> (Rig, Bus) {
        Self::build_in(
            journal,
            "",
            &[],
            ev_desk::keys::Keys::defaults(),
            None,
            None,
            shaper,
        )
    }

    /// Like `with_bus`, for a session that `controller` controls.
    pub fn with_control(journal: &str, controller: &str) -> (Rig, Bus) {
        Self::with_children(journal, controller, &[])
    }

    /// A controlled session whose live owner can accept guarded input.
    pub fn controlled_session(journal: &str, controller: &str) -> (Rig, Bus) {
        Self::with_control(&with_incarnation(journal), controller)
    }

    /// Like `with_control`, for a source that also serves the journals of
    /// `children` (session id and journal), which the parent can show.
    pub fn with_children(journal: &str, controller: &str, children: &[(&str, &str)]) -> (Rig, Bus) {
        Self::build(
            journal,
            controller,
            children,
            ev_desk::keys::Keys::defaults(),
            None,
        )
    }

    /// Like `with_bus`, with the reader's key bindings.
    pub fn with_keys(journal: &str, keys: ev_desk::keys::Keys) -> (Rig, Bus) {
        Self::build(journal, "", &[], keys, None)
    }

    /// Like `with_journal`, over a clock that stands at `now_ms`: what
    /// the window does as time passes (the state line's seconds, the
    /// mark of the session on screen as seen) does not happen.
    pub fn with_journal_at(journal: &str, now_ms: i64) -> Rig {
        let clock: ev_desk::app::Clock = Arc::new(move || now_ms);
        Self::build(
            journal,
            "",
            &[],
            ev_desk::keys::Keys::defaults(),
            Some(clock),
        )
        .0
    }

    /// Like `with_bus`, over a clock that stands at `now_ms`.
    pub fn with_bus_at(journal: &str, now_ms: i64) -> (Rig, Bus) {
        let clock: ev_desk::app::Clock = Arc::new(move || now_ms);
        Self::build(
            journal,
            "",
            &[],
            ev_desk::keys::Keys::defaults(),
            Some(clock),
        )
    }

    /// Like `with_bus`, over the records kept in `dir`: what the window
    /// remembers comes back from there, and what it remembers goes there.
    pub fn with_records(journal: &str, dir: &std::path::Path) -> (Rig, Bus) {
        Self::build_in(
            journal,
            "",
            &[],
            ev_desk::keys::Keys::defaults(),
            None,
            Some(dir),
            Arc::new(FixedShaper),
        )
    }

    pub fn with_fork_records(journal: &str, dir: &std::path::Path) -> (Rig, Bus) {
        Self::build_in(
            journal,
            "another-terminal",
            &[],
            ev_desk::keys::Keys::defaults(),
            None,
            Some(dir),
            Arc::new(FixedShaper),
        )
    }

    /// Like `with_records`, with shells from `source`.
    pub fn with_records_and_terminals(
        journal: &str,
        dir: &std::path::Path,
        source: Arc<dyn ev_live::TerminalSource>,
    ) -> (Rig, Bus) {
        TERMINALS.with(|cell| *cell.borrow_mut() = Some(source));
        Self::with_records(journal, dir)
    }

    /// Like `with_bus`, with shells from `source`.
    pub fn with_bus_and_terminals(
        journal: &str,
        source: Arc<dyn ev_live::TerminalSource>,
    ) -> (Rig, Bus) {
        TERMINALS.with(|cell| *cell.borrow_mut() = Some(source));
        Self::with_bus(journal)
    }

    fn build(
        journal: &str,
        controller: &str,
        children: &[(&str, &str)],
        keys: ev_desk::keys::Keys,
        clock: Option<ev_desk::app::Clock>,
    ) -> (Rig, Bus) {
        Self::build_in(
            journal,
            controller,
            children,
            keys,
            clock,
            None,
            Arc::new(FixedShaper),
        )
    }

    fn build_in(
        journal: &str,
        controller: &str,
        children: &[(&str, &str)],
        keys: ev_desk::keys::Keys,
        clock: Option<ev_desk::app::Clock>,
        records: Option<&std::path::Path>,
        shaper: Arc<dyn Shaper>,
    ) -> (Rig, Bus) {
        let firehose = Arc::new(Firehose::new(Params {
            sessions: 1,
            ..calm()
        }));
        let mut fixture = Fixture::parse(journal);
        for (id, text) in children {
            fixture
                .children
                .insert((*id).to_owned(), Fixture::parse(text).events);
        }
        controller.clone_into(&mut fixture.controller);
        let bus = fixture.bus();
        let mut setup = Setup::new(Arc::new(fixture));
        setup.restored.sidebar_open = true;
        if let Some(dir) = records {
            let (persist, restored) =
                ev_desk::persist::Persist::open(ev_desk::record::Records::new(dir)).expect("open");
            setup.persist = Some(persist);
            setup.restored = restored;
        }
        setup.terminals = TERMINALS.with(|cell| cell.borrow_mut().take());
        setup.keys = keys;
        if let Some(clock) = clock {
            setup.clock = clock;
        }
        setup.open = vec![SessionKey::new("alpha", "fixture")];
        let mut rig = Self::with_setup_backend(setup, firehose, None, Atlas::default(), shaper);
        if records.is_some() {
            // what is on screen is what the records say: maybe a file
            return (rig, bus);
        }
        rig.settle("the journal is in view", |desk| {
            desk.feed().is_some_and(|f| {
                matches!(f.snapshot().status, Status::Live)
                    && f.view().layout().is_some_and(|l| {
                        !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
                    })
            })
        });
        (rig, bus)
    }
}

/// A PNG of `width` by `height` pixels: a gradient, so a resize shows.
pub fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    let data: Vec<u8> = (0..height)
        .flat_map(|y| {
            (0..width).flat_map(move |x| {
                [
                    u8::try_from(x * 255 / width).unwrap_or(255),
                    u8::try_from(y * 255 / height).unwrap_or(255),
                    90,
                ]
            })
        })
        .collect();
    writer.write_image_data(&data).expect("png data");
    drop(writer);
    out
}
pub fn text_point(row: &ev_ui::surface::ShownRow<'_>, byte: u32) -> Point {
    let text = row
        .chunk
        .expect("prepared row")
        .texts()
        .iter()
        .find(|text| text.selection_start == Some(0))
        .expect("selectable text at the start of a row");
    let caret = text
        .lines
        .caret(&text.shaped, byte, ev_draw::text::Affinity::Downstream);
    Point::new(
        row.rect.x + text.origin.x + caret.x + 0.1,
        row.rect.y + text.origin.y + caret.y + caret.h / 2.0,
    )
}

/// A newly-created session reaching live replay on one stable route.
pub fn started_session(id: &str, incarnation: &str) -> ev_live::Batch {
    use ev_live::Signal;
    let event = |body| {
        Signal::Event(Box::new(
            serde_json::from_value(body).expect("session event"),
        ))
    };
    let (origin, _) = ev_live::DirectoryRoute::staged();
    ev_live::Batch::now(vec![
        Signal::Connected,
        Signal::FollowOrigin(Arc::new(origin)),
        Signal::Lineage("fixture".into()),
        event(serde_json::json!({
            "seq": 1, "time": "2026-10-18T12:00:00Z", "type": "session",
            "session": {"id": id, "cwd": "/w", "incarnation": incarnation}
        })),
        event(serde_json::json!({
            "seq": 0, "time": "2026-10-18T12:00:00Z", "type": "live",
            "live": {"status": {"activity": ""}, "controller": "", "text": ""}
        })),
    ])
}

/// Add an incarnation only to fixtures that exercise guarded owner writes.
pub fn with_incarnation(journal: &str) -> String {
    journal.replacen(
        r#""cwd":"/w""#,
        r#""cwd":"/w","incarnation":"fixture-life""#,
        1,
    )
}

/// A key in file form as this system's app shows it.
pub fn shown(key: &str) -> String {
    ev_desk::shortcuts::Chord::parse(key)
        .expect("a key")
        .to_string()
}
