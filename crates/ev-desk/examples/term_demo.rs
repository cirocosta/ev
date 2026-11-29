//! The terminal tab's foundations in a window: one terminal on the
//! synthetic source, drawn by the grid.
//!
//! ```sh
//! cargo run --release -p ev-desk --example term_demo
//! cargo run --release -p ev-desk --example term_demo -- --auto --screenshot /tmp/ev-term
//! # against a scratch server (see CONTRIBUTING.md): the session's id
//! cargo run --release -p ev-desk --example term_demo -- --real SESSION_ID --screenshot /tmp/ev-term
//! ```
//!
//! `--auto` runs the scripted programs (typing at a prompt, a full-screen
//! redraw at 60 Hz, a 100,000-line colored burst, a resize that changes
//! the cell grid, a selection by drag and its copy) and prints one line
//! per phase; with `--screenshot DIR` it writes PNG files of the window
//! into `DIR` and nowhere else. `--real` starts a terminal on the local
//! server (`EV_STATE`), runs `echo hello; ls`, takes a screenshot, closes
//! it and exits.
//!
//! The scripted phases send no OS events: they type through the same
//! handle the grid's keys go through, and select through the grid's own
//! selection methods, so the report has no input-to-present latency.

// demo arithmetic on small counts and pixel values
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::struct_excessive_bools
)]

// the adapter the tests use too
#[path = "../tests/desk/terminal_support/adapter.rs"]
#[cfg(target_os = "macos")]
mod adapter;

#[cfg(target_os = "macos")]
use ev_gauge::alloc::Counting;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: Counting = Counting;

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("the terminal demo needs macOS");
}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use ev_draw::color::{Paint, Rgba};
    use ev_draw::geom::Point;
    use ev_host::{Event, Time, WindowOptions};
    use ev_live::terminal::{KeyName, Mods, Size, Status, TerminalHandle, TerminalOptions};
    use ev_live::{
        Batch, BoxFuture, ClientConfig, ClientSource, ClientTerminals, Config, DirectoryUpdate,
        Hub, SessionKey, Source, SyntheticTerminals, TerminalSnap, Wakes,
    };
    use ev_ui::grid::{GridEvent, GridLines, GridStyle, GridView, LineBuf};
    use ev_ui::{App, Capture, Context, EventCx, Id, PaintCx, Sizing, Style, Theme, Ui};
    use tokio::sync::mpsc::Sender;
    use tokio_util::sync::CancellationToken;

    use super::adapter::{TermLines, grid_colors};

    const START_SIZE: (f32, f32) = (1000.0, 640.0);
    const RESIZED: (f32, f32) = (760.0, 520.0);

    /// A source of sessions that has none: the demo has one terminal.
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

    // -- measuring ----------------------------------------------------------

    #[derive(Default)]
    struct Samples {
        cpu: Vec<u64>,
        allocs: Vec<u64>,
        rebuilt: Vec<u64>,
        lag: Vec<u64>,
        frames: u32,
        missed: u32,
        published: u32,
    }

    impl Samples {
        fn new() -> Self {
            let room = 16_384;
            Self {
                cpu: Vec::with_capacity(room),
                allocs: Vec::with_capacity(room),
                rebuilt: Vec::with_capacity(room),
                lag: Vec::with_capacity(room),
                ..Self::default()
            }
        }

        fn reset(&mut self) {
            self.cpu.clear();
            self.allocs.clear();
            self.rebuilt.clear();
            self.lag.clear();
            self.frames = 0;
            self.missed = 0;
            self.published = 0;
        }
    }

    fn percentile(values: &mut [u64], p: usize) -> u64 {
        if values.is_empty() {
            return 0;
        }
        values.sort_unstable();
        values[(values.len() - 1) * p / 100]
    }

    fn us(nanos: u64) -> String {
        format!("{:.0}", nanos as f64 / 1e3)
    }

    // -- the script ---------------------------------------------------------

    #[derive(Copy, Clone, PartialEq, Eq)]
    enum Kind {
        Typing,
        Top,
        Burst,
        Resize,
        Select,
    }

    struct Def {
        name: &'static str,
        kind: Kind,
    }

    const PHASES: [Def; 5] = [
        Def {
            name: "typing at a prompt",
            kind: Kind::Typing,
        },
        Def {
            name: "top, 60 Hz, 3 s",
            kind: Kind::Top,
        },
        Def {
            name: "burst, 100,000 lines",
            kind: Kind::Burst,
        },
        Def {
            name: "window resize",
            kind: Kind::Resize,
        },
        Def {
            name: "drag select and copy",
            kind: Kind::Select,
        },
    ];

    const SHOTS: [&str; 7] = [
        "01-typing-colors",
        "02-top",
        "03-burst",
        "04-after-burst",
        "05-resized",
        "06-selection",
        "07-real",
    ];

    struct Auto {
        screenshots: bool,
        stage: usize,
        phase_start: Option<Time>,
        sent: usize,
        last_key: Option<Time>,
        shots_taken: [bool; 7],
        samples: Samples,
        report: Vec<String>,
        failures: Vec<String>,
        copied: Option<String>,
        extra: u32,
    }

    /// What a finished frame cost, as the next frame sees it.
    struct Sample {
        cpu: u64,
        allocs: u64,
        interval: u64,
    }

    /// The window shows one terminal and a status line.
    pub struct Demo {
        hub: Hub,
        handle: TerminalHandle,
        snap: Arc<TerminalSnap>,
        seen: u64,
        view: GridView,
        told: Option<(u16, u16, u16, u16)>,
        status: String,
        status_for: Option<(u16, u16, Status, Arc<str>)>,
        auto: Option<Auto>,
        real: bool,
        shots_dir: Option<PathBuf>,
        pending_shot: Option<usize>,
        previous_start: Option<Time>,
        allocs_before: u64,
        wants_resize: Option<(f32, f32)>,
        lag_now: Option<u64>,
        focused: bool,
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let auto = args.iter().any(|a| a == "--auto");
        let real = args
            .iter()
            .position(|a| a == "--real")
            .and_then(|i| args.get(i + 1))
            .cloned();
        let shots = args
            .iter()
            .position(|a| a == "--screenshot")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from);
        if let Some(dir) = &shots
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            eprintln!("term_demo: cannot create {}: {e}", dir.display());
            std::process::exit(2);
        }
        let options = WindowOptions {
            title: "ev terminal demo".into(),
            size: START_SIZE,
            ..WindowOptions::default()
        };
        ev_ui::run(
            move |cx| Demo::new(cx, auto, real, shots),
            options,
            |cx| Theme::dark(&*cx.shaper),
        )
    }

    impl Demo {
        #[allow(clippy::needless_pass_by_value)] // the closure of `run` owns them
        fn new(cx: &Context, auto: bool, real: Option<String>, shots: Option<PathBuf>) -> Demo {
            let waker = cx.waker.clone();
            let on_wake = Wakes::new(move || waker.wake());
            let config = Config {
                client: "ev-term-demo".into(),
                ..Config::default()
            };
            let (hub, session) = if let Some(session) = &real {
                let client = ClientConfig::default();
                let source = ClientSource::new(client.clone());
                let hub = Hub::new(Arc::new(source), on_wake, config);
                hub.set_terminal_source(Arc::new(ClientTerminals::new(&client)));
                (hub, SessionKey::new("local", session))
            } else {
                let hub = Hub::new(Arc::new(NoSessions), on_wake, config);
                hub.set_terminal_source(SyntheticTerminals::new());
                (hub, SessionKey::new("synthetic", "demo"))
            };
            let handle = hub.open_terminal(
                &session,
                TerminalOptions {
                    dark: true,
                    ..TerminalOptions::default()
                },
            );
            handle.slot().watch(true);
            let snap = handle.slot().load();
            let view = GridView::from_context(Id::new("terminal"), cx, GridStyle::default());
            Demo {
                hub,
                handle,
                snap,
                seen: 0,
                view,
                told: None,
                status: String::new(),
                status_for: None,
                auto: (auto || real.is_some()).then(|| Auto {
                    screenshots: shots.is_some(),
                    stage: 0,
                    phase_start: None,
                    sent: 0,
                    last_key: None,
                    shots_taken: [false; 7],
                    samples: Samples::new(),
                    report: Vec::new(),
                    failures: Vec::new(),
                    copied: None,
                    extra: 0,
                }),
                real: real.is_some(),
                shots_dir: shots,
                pending_shot: None,
                previous_start: None,
                allocs_before: 0,
                wants_resize: None,
                lag_now: None,
                focused: false,
            }
        }

        fn type_str(&self, text: &str) {
            for c in text.chars() {
                let key = match c {
                    ' ' => KeyName::named("space"),
                    '\n' => KeyName::named("enter"),
                    c => KeyName::typed(&c.to_string(), &c.to_string()),
                };
                let _ = self.handle.key(key, Mods::NONE);
            }
        }

        /// The row of the screen whose text contains `needle`, from the
        /// bottom.
        fn find_row(&self, needle: &str) -> Option<usize> {
            let lines = TermLines(&self.snap, None);
            let mut buf = LineBuf::default();
            (0..lines.len()).rev().find(|&i| {
                buf.clear();
                lines.fill(i, &mut buf);
                buf.text.contains(needle)
            })
        }

        fn last_line_has(&self, needle: &str) -> bool {
            self.snap
                .live()
                .iter()
                .rev()
                .take(4)
                .any(|l| l.text.contains(needle))
        }

        fn forward(&mut self, size: (u16, u16), scale: f32) {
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
            let Some(m) = self.view.metrics() else {
                return;
            };
            let cell = (
                (m.cell_w * scale).round() as u16,
                (m.line_h * scale).round() as u16,
            );
            let wanted = (size.0, size.1, cell.0, cell.1);
            if size.0 > 0 && self.told != Some(wanted) {
                self.told = Some(wanted);
                let _ = self.handle.resize(Size {
                    cols: wanted.0,
                    rows: wanted.1,
                    cell_width: wanted.2,
                    cell_height: wanted.3,
                });
            }
        }

        fn refresh_status(&mut self, size: (u16, u16)) {
            let status = &self.snap.status;
            // compared without allocating: a steady frame builds no text
            if self.status_for.as_ref().is_some_and(|k| {
                (k.0, k.1) == size && k.2 == *status && Arc::ptr_eq(&k.3, &self.snap.detail)
            }) {
                return;
            }
            let key = (
                size.0,
                size.1,
                status.clone(),
                Arc::clone(&self.snap.detail),
            );
            let state = match status {
                Status::Connecting => "connecting".to_owned(),
                Status::Live => format!("live  {}x{}", size.0, size.1),
                Status::Lost(why) => format!("lost: {why}"),
                Status::Exited => "exited on a signal".into(),
                Status::Closed => "closed".into(),
                Status::CloseUncertain(why) => format!("Terminal close uncertain: {why}"),
            };
            self.status = format!("{}   {state}", self.snap.detail);
            self.status_for = Some(key);
        }

        // -- the script -----------------------------------------------------

        fn sample(&mut self, ui: &Ui) -> Option<Sample> {
            let allocs_now = ev_gauge::alloc::thread_counts().0;
            let delta = allocs_now - self.allocs_before;
            self.allocs_before = allocs_now;
            let start = ui.frame_time().now;
            let interval = self
                .previous_start
                .map_or(0, |p| start.since(p).as_nanos() as u64);
            self.previous_start = Some(start);
            let stats = ui.stats();
            if stats.frames == 0 {
                return None;
            }
            let p = &stats.phases;
            Some(Sample {
                cpu: p.input + p.build + p.layout + p.hash + p.paint,
                allocs: delta,
                interval,
            })
        }

        fn shot(&mut self, ui: &mut Ui, auto: &mut Auto, index: usize) {
            if self.shots_dir.is_some() && auto.screenshots && !auto.shots_taken[index] {
                auto.shots_taken[index] = true;
                self.pending_shot = Some(index);
                ui.capture(index as u64);
            }
        }

        fn end_phase(auto: &mut Auto, def: &Def) {
            let s = &mut auto.samples;
            let line = format!(
                "{:<22} frames {:>4}  missed {:>3}  cpu us p50/p95/max {}/{}/{}  allocs p50/max {}/{}  lines rebuilt/frame p50/max {}/{}  publishes {:>4}  publish lag us p50/max {}/{}",
                def.name,
                s.frames,
                s.missed,
                us(percentile(&mut s.cpu, 50)),
                us(percentile(&mut s.cpu, 95)),
                us(percentile(&mut s.cpu, 100)),
                percentile(&mut s.allocs, 50),
                percentile(&mut s.allocs, 100),
                percentile(&mut s.rebuilt, 50),
                percentile(&mut s.rebuilt, 100),
                s.published,
                us(percentile(&mut s.lag, 50)),
                us(percentile(&mut s.lag, 100)),
            );
            auto.report.push(line);
        }

        fn finish(auto: &Auto) -> ! {
            println!("ev terminal demo --auto report");
            println!("input-to-present: n/a (scripted phases send no input events)");
            for line in &auto.report {
                println!("{line}");
            }
            if let Some(text) = &auto.copied {
                println!("copied {} bytes: {:?}", text.len(), text);
            }
            for failure in &auto.failures {
                println!("FAIL: {failure}");
            }
            std::process::exit(i32::from(!auto.failures.is_empty()));
        }

        /// One step of the script, at the start of a frame.
        fn run_script(&mut self, ui: &mut Ui, auto: &mut Auto, sample: Option<&Sample>) {
            let now = ui.frame_time().now;
            // the frame before belongs to the phase that was active
            if let Some(s) = sample
                && auto.phase_start.is_some()
            {
                let m = &mut auto.samples;
                m.frames += 1;
                m.cpu.push(s.cpu);
                if m.frames > 2 {
                    m.allocs.push(s.allocs);
                    if s.interval > ui.frame_time().interval * 3 / 2 {
                        m.missed += 1;
                    }
                }
                m.rebuilt
                    .push(u64::from(self.view.stats().built_last_frame));
                if let Some(lag) = self.lag_now.take() {
                    m.lag.push(lag);
                    m.published += 1;
                }
            }
            if self.real {
                self.run_real(ui, auto);
                return;
            }
            // wait for the terminal to be live and measured
            if auto.stage == 0 && auto.phase_start.is_none() {
                auto.extra += 1;
                if auto.extra % 120 == 1 {
                    eprintln!(
                        "term_demo: waiting for the terminal: {:?}, grid {:?}",
                        self.snap.status,
                        self.view.size_cells()
                    );
                }
                if self.snap.status.is_live() && self.view.size_cells().0 > 0 {
                    auto.extra = 0;
                    auto.phase_start = Some(now);
                    auto.samples.reset();
                    self.type_str("echo the quick brown fox\n");
                }
                return;
            }
            let Some(def) = PHASES.get(auto.stage) else {
                Self::finish(auto);
            };
            let started = auto.phase_start.unwrap_or(now);
            let t = now.since(started);
            let next = match def.kind {
                Kind::Typing => {
                    // one key every 50 ms: boxes, then the colors table
                    let script = "boxes\ncolors\n";
                    let due = auto
                        .last_key
                        .is_none_or(|k| now.since(k) >= Duration::from_millis(50));
                    if due && auto.sent < script.len() {
                        let c = script.as_bytes()[auto.sent] as char;
                        self.type_str(&c.to_string());
                        auto.sent += 1;
                        auto.last_key = Some(now);
                    }
                    if t > Duration::from_millis(2600) {
                        self.shot(ui, auto, 0);
                    }
                    t > Duration::from_millis(3000)
                }
                Kind::Top => {
                    if auto.sent == 0 {
                        self.type_str("top\n");
                        auto.sent = 1;
                    }
                    if t > Duration::from_millis(1800) {
                        self.shot(ui, auto, 1);
                    }
                    if t > Duration::from_millis(3400) {
                        self.type_str("q");
                        true
                    } else {
                        false
                    }
                }
                Kind::Burst => {
                    if auto.sent == 0 {
                        self.type_str("clear\nburst\n");
                        auto.sent = 1;
                    }
                    // mid-burst: the first frames that show output
                    if auto.sent == 1
                        && self.last_line_has("line ")
                        && !self.last_line_has("line  99999")
                    {
                        auto.extra = auto.extra.saturating_sub(0);
                        self.shot(ui, auto, 2);
                    }
                    if self.last_line_has("line  99999") && self.last_line_has("$") {
                        auto.extra += 1;
                        if auto.extra > 10 {
                            self.shot(ui, auto, 3);
                        }
                        auto.extra > 20
                    } else {
                        if t > Duration::from_secs(40) {
                            auto.failures
                                .push("the burst did not finish in 40 s".into());
                            Self::end_phase(auto, def);
                            Self::finish(auto);
                        }
                        false
                    }
                }
                Kind::Resize => {
                    if auto.sent == 0 {
                        auto.sent = 1;
                        self.wants_resize = Some(RESIZED);
                        ui.request_window_size(RESIZED.0, RESIZED.1);
                        self.type_str("clear\nboxes\ncolors\n");
                    }
                    if t > Duration::from_millis(1400) {
                        self.shot(ui, auto, 4);
                    }
                    t > Duration::from_millis(1800)
                }
                Kind::Select => {
                    if auto.sent == 0 {
                        auto.sent = 1;
                        self.type_str("clear\nboxes\n");
                    }
                    if auto.sent == 1
                        && t > Duration::from_millis(600)
                        && self.find_row("cell     │ grid").is_some()
                    {
                        auto.sent = 2;
                        auto.last_key = Some(now);
                        self.scripted_selection(auto);
                    }
                    if auto.sent == 2
                        && auto
                            .last_key
                            .is_some_and(|k| now.since(k) > Duration::from_millis(300))
                    {
                        auto.sent = 3;
                        if let Some(text) = &auto.copied {
                            ui.clipboard_set(text);
                        }
                        self.shot(ui, auto, 5);
                    }
                    auto.sent == 3
                        && auto
                            .last_key
                            .is_some_and(|k| now.since(k) > Duration::from_millis(900))
                }
            };
            if next {
                Self::end_phase(auto, def);
                auto.stage += 1;
                auto.sent = 0;
                auto.extra = 0;
                auto.last_key = None;
                auto.phase_start = Some(now);
                auto.samples.reset();
            }
        }

        /// Drags from the first cell of the box table to its middle, with
        /// the grid's own selection methods, and reads the copy.
        fn scripted_selection(&mut self, auto: &mut Auto) {
            let lines = TermLines(&self.snap, None);
            if std::env::var_os("TERM_DEMO_DEBUG").is_some() {
                for (n, l) in self.snap.live().iter().enumerate() {
                    eprintln!("live {n:>2}: {}", l.text.trim_end());
                }
            }
            let (Some(rect), Some(m)) = (self.view.rect(), self.view.metrics()) else {
                auto.failures.push("the grid has no rectangle".into());
                return;
            };
            let Some(top) = self.find_row("cell     │ grid") else {
                auto.failures
                    .push("the box table is not on the screen".into());
                return;
            };
            // the viewport follows the newest line: the row on screen is
            // the line's index less the first line in view
            let first_row = lines
                .len()
                .saturating_sub(usize::from(self.view.size_cells().1));
            let at = |line: usize, col: u16| {
                Point::new(
                    rect.x + (f32::from(col) + 0.5) * m.cell_w,
                    rect.y + (line.saturating_sub(first_row) as f32 + 0.5) * m.line_h,
                )
            };
            self.view.begin_selection(&lines, at(top, 2));
            self.view.extend_selection(&lines, at(top + 3, 18));
            self.view.end_selection();
            auto.copied = self.view.selection_text(&lines);
            if auto.copied.is_none() {
                auto.failures.push("nothing was selected".into());
            }
        }

        fn run_real(&mut self, ui: &mut Ui, auto: &mut Auto) {
            let now = ui.frame_time().now;
            let started = *auto.phase_start.get_or_insert(now);
            let t = now.since(started);
            match auto.stage {
                0 => {
                    if self.snap.status.is_live()
                        && self.view.size_cells().0 > 0
                        && t > Duration::from_millis(500)
                    {
                        self.type_str("echo hello; ls\n");
                        auto.stage = 1;
                        auto.phase_start = Some(now);
                    } else if t > Duration::from_secs(20) {
                        auto.failures
                            .push(format!("never live: {:?}", self.snap.status));
                        auto.stage = 9;
                    }
                }
                1 => {
                    let text: String = self
                        .snap
                        .lines()
                        .map(|l| l.text.trim_end())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if t > Duration::from_millis(1500) && text.contains("hello") {
                        auto.report.push(format!(
                            "real terminal: detail {:?}, title {:?}, status {:?}",
                            self.snap.detail, self.snap.title, self.snap.status
                        ));
                        auto.report.push(format!(
                            "screen after `echo hello; ls`:\n{}",
                            text.trim_end()
                        ));
                        self.shot(ui, auto, 6);
                        auto.stage = 2;
                        auto.phase_start = Some(now);
                    } else if t > Duration::from_secs(10) {
                        auto.failures.push("`hello` never showed".into());
                        auto.stage = 9;
                    }
                }
                2 => {
                    if t > Duration::from_millis(500) {
                        let _ = self.handle.close();
                        auto.stage = 3;
                        auto.phase_start = Some(now);
                    }
                }
                3 => {
                    if self.snap.status == Status::Closed && t > Duration::from_millis(500) {
                        auto.report
                            .push(format!("after close: status {:?}", self.snap.status));
                        auto.stage = 4;
                        auto.phase_start = Some(now);
                    } else if t > Duration::from_secs(15) {
                        auto.failures.push(format!("close: {:?}", self.snap.status));
                        auto.stage = 9;
                    }
                }
                4 => {
                    if t > Duration::from_millis(800) {
                        Self::finish(auto);
                    }
                }
                _ => Self::finish(auto),
            }
        }
    }

    impl App for Demo {
        fn build(&mut self, ui: &mut Ui) {
            let sample = self.sample(ui);
            // the newest snapshot, once per frame
            let generation = self.handle.slot().generation();
            if generation != self.seen {
                self.seen = generation;
                self.snap = self.handle.slot().load();
                self.lag_now = Some(
                    u64::try_from(self.snap.published.elapsed().as_nanos()).unwrap_or(u64::MAX),
                );
                self.view.set_colors(grid_colors(&self.snap, None));
            }
            if let Some(mut auto) = self.auto.take() {
                // the script runs on frames, so it keeps them coming
                ui.request_frame();
                self.run_script(ui, &mut auto, sample.as_ref());
                self.auto = Some(auto);
            }
            let colors = grid_colors(&self.snap, None);
            let pane = Paint::Literal(rgba(colors.background));
            let (title, caption) = (ui.theme().body, ui.theme().caption);
            let surface = ui.theme().surface;
            let scale = ui.input().scale.0;
            let mut size = (0, 0);
            let column = Style::column().grow();
            ui.container(Id::new("root"), &column, |ui| {
                let bar = Style::row()
                    .size(Sizing::GROW, Sizing::Fixed(28.0))
                    .fill(surface)
                    .padding(ev_ui::Edges::xy(12.0, 0.0))
                    .align(ev_ui::Align::Start, ev_ui::Align::Center);
                ui.container(Id::new("title"), &bar, |ui| {
                    ui.label(Id::new("t"), &self.snap.title, &title, false);
                });
                let body = Style::column().grow().fill(pane);
                ui.container(Id::new("pane"), &body, |ui| {
                    if !self.focused {
                        // the terminal takes the keyboard when it opens
                        ui.focus(Id::new("terminal"));
                        self.focused = true;
                    }
                    let lines = TermLines(&self.snap, None);
                    let r = self.view.declare(ui, &lines);
                    size = (r.cols, r.rows);
                });
                self.refresh_status(size);
                let foot = Style::row()
                    .size(Sizing::GROW, Sizing::Fixed(24.0))
                    .fill(surface)
                    .padding(ev_ui::Edges::xy(12.0, 0.0))
                    .align(ev_ui::Align::Start, ev_ui::Align::Center);
                ui.container(Id::new("status"), &foot, |ui| {
                    ui.label(Id::new("s"), &self.status, &caption, false);
                });
            });
            self.forward(size, scale);
        }

        fn paint(&mut self, cx: &mut PaintCx) {
            let lines = TermLines(&self.snap, None);
            self.view.paint(cx, &lines);
        }

        fn wake(&mut self) -> bool {
            // re-arm the coalesced wake, then see whether a slot moved
            self.hub.wakes().take();
            self.handle.slot().generation() != self.seen
        }

        fn event(&mut self, _cx: &mut EventCx, _target: Option<Id>, _event: &Event) {}

        fn captured(&mut self, tag: u64, capture: &Capture) {
            let Some(dir) = &self.shots_dir else {
                return;
            };
            let name = SHOTS
                .get(usize::try_from(tag).unwrap_or(0))
                .unwrap_or(&"shot");
            if let Err(e) = write_png(dir, name, capture) {
                eprintln!("term_demo: cannot write {name}: {e}");
            }
        }
    }

    fn rgba(rgb: u32) -> Rgba {
        Rgba::new(
            (rgb >> 16 & 0xff) as u8,
            (rgb >> 8 & 0xff) as u8,
            (rgb & 0xff) as u8,
            255,
        )
    }

    fn write_png(dir: &std::path::Path, name: &str, capture: &Capture) -> std::io::Result<()> {
        use std::io::BufWriter;
        let file = std::fs::File::create(dir.join(format!("{name}.png")))?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), capture.width, capture.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        // the pixels are BGRA with an opaque alpha
        let (pixels, _) = capture.bgra.as_chunks::<4>();
        let rgba: Vec<u8> = pixels
            .iter()
            .flat_map(|p| [p[2], p[1], p[0], 255])
            .collect();
        let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
        writer
            .write_image_data(&rgba)
            .map_err(std::io::Error::other)
    }

    // the unused start time keeps the elapsed-time import honest
    const _: fn() -> Instant = Instant::now;
}
