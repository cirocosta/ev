//! The scripted run (`--auto`): phases that steer the editor by feeding it
//! input events, with a report per phase.
//!
//! The script is called at the start of every frame with the sample of the
//! frame before (UI-thread CPU time, allocations, time since the frame
//! before it), so a sample belongs to the phase that was active when the
//! frame was built. Samples go into vectors sized for the longest phase, so
//! recording one allocates nothing. A phase's first two frames are left out
//! of its allocation count: they follow a change of rhythm.

use std::time::Duration;

use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, Scroll, ScrollUnit, TextEvent, Time};
use ev_ui::Ui;

use super::demo::{Demo, FrameSample, Script};

/// What a phase does each frame.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Kind {
    Idle,
    Steady,
    Scroll,
    Type,
    Select,
    Find,
    Undo,
    Block,
    Markdown,
    Big,
    Long,
}

struct Def {
    name: &'static str,
    kind: Kind,
    seconds: f64,
    /// Frames come from the display clock, so a late one is a missed refresh.
    continuous: bool,
    /// The phase must not allocate on the UI thread.
    zero_alloc: bool,
}

const fn def(
    name: &'static str,
    kind: Kind,
    seconds: f64,
    continuous: bool,
    zero_alloc: bool,
) -> Def {
    Def {
        name,
        kind,
        seconds,
        continuous,
        zero_alloc,
    }
}

const PHASES: [Def; 11] = [
    def("idle", Kind::Idle, 2.0, false, false),
    def("steady", Kind::Steady, 1.5, true, true),
    def("scroll the file", Kind::Scroll, 3.0, true, false),
    def("type", Kind::Type, 3.0, true, false),
    def("select", Kind::Select, 2.0, true, false),
    def("find", Kind::Find, 2.5, true, false),
    def("undo", Kind::Undo, 2.0, true, false),
    def("visual block", Kind::Block, 2.0, true, false),
    def("markdown", Kind::Markdown, 2.0, true, false),
    def("100,000 lines", Kind::Big, 4.0, true, false),
    def("1 MiB line", Kind::Long, 4.0, true, false),
];

/// Capture tags, in the order they are taken.
pub const SHOTS: [&str; 10] = [
    "01-rust-dark",
    "02-rust-light",
    "03-typing",
    "04-selection",
    "05-find",
    "06-visual-block",
    "07-markdown-light",
    "08-100k-lines",
    "09-long-line",
    "10-wrapped-dark",
];

#[derive(Default)]
struct Samples {
    cpu: Vec<u64>,
    allocs: Vec<u64>,
    built: Vec<u64>,
    allocating: Vec<u32>,
    missed: u32,
    frames: u32,
    lag_max: Duration,
    lag_edit: Duration,
    parse: Duration,
    lines: usize,
    passes: u64,
}

impl Samples {
    fn new() -> Samples {
        let room = 4096;
        Samples {
            cpu: Vec::with_capacity(room),
            allocs: Vec::with_capacity(room),
            built: Vec::with_capacity(room),
            allocating: Vec::with_capacity(room),
            ..Samples::default()
        }
    }

    fn reset(&mut self) {
        self.cpu.clear();
        self.allocs.clear();
        self.built.clear();
        self.allocating.clear();
        self.missed = 0;
        self.frames = 0;
        self.lag_max = Duration::ZERO;
        self.lag_edit = Duration::ZERO;
        self.parse = Duration::ZERO;
        self.lines = 0;
        self.passes = 0;
    }
}

enum Stage {
    Boot { settled: u32 },
    Shots { next: usize },
    Phase,
    Done,
}

/// The scripted run.
pub struct Auto {
    screenshots: bool,
    stage: Stage,
    index: usize,
    started: Option<Time>,
    last: Option<Time>,
    samples: Samples,
    frames0: u64,
    shot_taken: [bool; 10],
    skip_sample: bool,
    report: Vec<String>,
    failures: Vec<String>,
    step: u32,
    big: Option<String>,
    long: Option<String>,
}

impl Auto {
    /// A run; with `screenshots`, it asks for captures.
    pub fn new(screenshots: bool) -> Auto {
        Auto {
            screenshots,
            stage: Stage::Boot { settled: 0 },
            index: 0,
            started: None,
            last: None,
            samples: Samples::new(),
            frames0: 0,
            shot_taken: [false; 10],
            skip_sample: false,
            report: Vec::new(),
            failures: Vec::new(),
            step: 0,
            big: None,
            long: None,
        }
    }

    fn record(&mut self, d: &Demo, sample: &FrameSample, display: u64) {
        if std::mem::take(&mut self.skip_sample) {
            return;
        }
        let s = &mut self.samples;
        s.frames += 1;
        s.cpu.push(sample.cpu);
        let st = d.editor.stats();
        s.built.push(u64::from(st.cells_built + st.gutters_built));
        if let Some(h) = d.editor.highlight_stats() {
            s.lag_max = s.lag_max.max(h.lag);
            s.parse = s.parse.max(h.parse);
            s.lines = s.lines.max(h.lines_respanned);
            s.passes = h.passes;
        }
        if s.frames > 2 {
            s.allocs.push(sample.allocs);
            if sample.allocs > 0 {
                s.allocating.push(s.frames);
            }
            if PHASES[self.index].continuous && sample.interval > display * 3 / 2 {
                s.missed += 1;
            }
        }
    }

    fn begin_phase(&mut self, d: &mut Demo, ui: &mut Ui) {
        let def = &PHASES[self.index];
        self.samples.reset();
        self.started = Some(ui.frame_time().now);
        self.last = self.started;
        self.frames0 = ui.stats().frames;
        self.step = 0;
        let now = ui.frame_time().now;
        match def.kind {
            Kind::Type => {
                d.editor.document_mut().goto_line(60);
                d.editor.feed(press(Key::Escape, now));
                d.editor.feed(press(Key::char('o'), now));
            }
            Kind::Select => {
                d.editor.feed(press(Key::Escape, now));
                d.editor.document_mut().goto_line(80);
            }
            Kind::Find => {
                d.editor.feed(press(Key::Escape, now));
                d.editor.document_mut().goto_line(1);
                d.editor.document_mut().open_find_bar();
                d.editor.document_mut().set_find_query("Entry");
            }
            Kind::Undo => {
                d.editor.document_mut().close_find_bar();
                d.editor.feed(press(Key::Escape, now));
            }
            Kind::Block => {
                d.editor.document_mut().goto_line(100);
                d.editor.feed(press(Key::Escape, now));
                d.editor.feed(press_ctrl('v', now));
            }
            Kind::Markdown => {
                d.set_dark(ui, false);
                d.open("README.md", MARKDOWN);
            }
            Kind::Big => {
                d.set_dark(ui, true);
                let text = self.big.get_or_insert_with(big_file);
                d.open("generated.rs", text);
            }
            Kind::Long => {
                let text = self.long.get_or_insert_with(long_line_file);
                d.open("minified.json", text);
            }
            Kind::Idle | Kind::Steady | Kind::Scroll => {}
        }
    }

    fn end_phase(&mut self, d: &Demo, ui: &Ui) {
        let def = &PHASES[self.index];
        let s = &mut self.samples;
        if def.kind == Kind::Idle {
            let drawn = ui.stats().frames.saturating_sub(self.frames0 + 1);
            self.report
                .push(format!("{:<16} frames drawn {drawn}", def.name));
            if drawn != 0 {
                self.failures.push(format!("idle drew {drawn} frames"));
            }
            return;
        }
        let missed = if def.continuous {
            s.missed.to_string()
        } else {
            "-".into()
        };
        let built_mean = s.built.iter().sum::<u64>() as f64 / s.built.len().max(1) as f64;
        let built_max = s.built.iter().copied().max().unwrap_or(0);
        let lag = if d.editor.highlight_stats().is_some() {
            format!(
                "  highlighter: passes {} lag max {:.1} ms parse max {:.1} ms respanned max {}",
                s.passes,
                s.lag_max.as_secs_f64() * 1e3,
                s.parse.as_secs_f64() * 1e3,
                s.lines
            )
        } else {
            "  highlighter: none".into()
        };
        self.report.push(format!(
            "{:<16} frames {:>4}  missed {:>3}  ui cpu us p50/p95/max {}  allocs p50/max {}/{}  lines rebuilt/frame mean/max {built_mean:.2}/{built_max}{lag}",
            def.name,
            s.frames,
            missed,
            percentiles(&mut s.cpu),
            percentile(&mut s.allocs, 50),
            percentile(&mut s.allocs, 100),
        ));
        if def.zero_alloc && !s.allocating.is_empty() {
            self.failures.push(format!(
                "{} allocated on the UI thread in {} frames: {:?}",
                def.name,
                s.allocating.len(),
                &s.allocating[..s.allocating.len().min(40)]
            ));
        }
    }

    fn finish(&self) -> ! {
        println!("ev-edit edit_demo --auto report");
        for line in &self.report {
            println!("{line}");
        }
        for failure in &self.failures {
            println!("FAIL: {failure}");
        }
        std::process::exit(i32::from(!self.failures.is_empty()));
    }

    fn shoot(&mut self, ui: &mut Ui, shot: usize) {
        if self.screenshots && !self.shot_taken[shot] {
            self.shot_taken[shot] = true;
            ui.capture(shot as u64);
            self.skip_sample = true;
        }
    }

    fn drive(&mut self, d: &mut Demo, ui: &mut Ui, elapsed: Duration, dt: f64) {
        let def = &PHASES[self.index];
        let now = ui.frame_time().now;
        let n = self.step;
        self.step += 1;
        match def.kind {
            Kind::Idle => ui.request_frame_at(self.started.unwrap_or_default() + secs(def.seconds)),
            Kind::Steady => ui.request_frame(),
            Kind::Scroll => {
                d.editor.feed(wheel(-(2000.0 * dt) as f32, now));
                ui.request_frame();
            }
            Kind::Type => {
                const PHRASE: &str = "let answer: u32 = entries.len() as u32; // typed live";
                if let Some(c) = PHRASE.chars().nth(n as usize) {
                    d.editor.feed(commit(&c.to_string(), now));
                }
                if elapsed > Duration::from_millis(2400) {
                    self.shoot(ui, 2);
                }
                ui.request_frame();
            }
            Kind::Select => {
                // Shift-Right a word and Shift-Down two rows: a native selection
                match n {
                    10..=29 => d.editor.feed(press_mod(Key::Right, Modifiers::SHIFT, now)),
                    30..=32 => d.editor.feed(press_mod(Key::Down, Modifiers::SHIFT, now)),
                    _ => {}
                }
                if elapsed > Duration::from_millis(1200) {
                    self.shoot(ui, 3);
                }
                ui.request_frame();
            }
            Kind::Find => {
                if elapsed > Duration::from_millis(1500) {
                    self.shoot(ui, 4);
                }
                if (20..24).contains(&n) {
                    d.editor.document_mut().find_step(false);
                }
                ui.request_frame();
            }
            Kind::Undo => {
                if (5..11).contains(&n) && n % 2 == 1 {
                    d.editor.feed(press(Key::char('u'), now));
                }
                ui.request_frame();
            }
            Kind::Block => {
                match n {
                    5..=7 => d.editor.feed(press(Key::char('j'), now)),
                    8..=13 => d.editor.feed(press(Key::char('l'), now)),
                    _ => {}
                }
                if elapsed > Duration::from_millis(1200) {
                    self.shoot(ui, 5);
                }
                ui.request_frame();
            }
            Kind::Markdown => {
                if elapsed > Duration::from_millis(1200) {
                    self.shoot(ui, 6);
                }
                ui.request_frame();
            }
            Kind::Big => {
                d.editor.feed(wheel(-(40_000.0 * dt) as f32, now));
                if elapsed > Duration::from_millis(2500) {
                    self.shoot(ui, 7);
                }
                ui.request_frame();
            }
            Kind::Long => {
                if n == 5 {
                    d.editor.feed(press(Key::char('A'), now));
                }
                if (8..20).contains(&n) {
                    d.editor.feed(commit("x", now));
                }
                if n > 25 {
                    d.editor.feed(wheel(-(200.0 * dt) as f32, now));
                }
                if elapsed > Duration::from_millis(1500) {
                    self.shoot(ui, 8);
                }
                if elapsed > Duration::from_millis(3200) {
                    d.set_dark(ui, true);
                    self.shoot(ui, 9);
                }
                ui.request_frame();
            }
        }
    }
}

fn secs(s: f64) -> Duration {
    Duration::from_secs_f64(s)
}

fn percentile(v: &mut [u64], p: usize) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[(v.len() - 1) * p / 100]
}

fn percentiles(v: &mut [u64]) -> String {
    let mut f = |p| percentile(v, p) as f64 / 1000.0;
    format!("{:.0}/{:.0}/{:.0}", f(50), f(95), f(100))
}

fn press(key: Key, time: Time) -> Event {
    Event::Key(KeyEvent::new(KeyState::Down, key).with_time(time))
}

fn press_mod(key: Key, modifiers: Modifiers, time: Time) -> Event {
    Event::Key(
        KeyEvent::new(KeyState::Down, key)
            .with_modifiers(modifiers)
            .with_time(time),
    )
}

fn press_ctrl(c: char, time: Time) -> Event {
    press_mod(Key::char(c), Modifiers::CTRL, time)
}

fn commit(text: &str, time: Time) -> Event {
    Event::Text(TextEvent::Commit(text.to_owned()), time)
}

fn wheel(dy: f32, time: Time) -> Event {
    Event::Scroll(Scroll::new((0.0, -dy / 1.0), ScrollUnit::Pixels).with_time(time))
}

impl Script for Auto {
    fn frame(&mut self, d: &mut Demo, ui: &mut Ui, sample: Option<&FrameSample>) {
        let ft = *ui.frame_time();
        if let (Some(sample), Stage::Phase) = (sample, &self.stage) {
            self.record(d, sample, ft.interval);
        }
        match self.stage {
            Stage::Boot { settled } => {
                ui.request_frame();
                let ready = ui.stats().frames > 10 && d.editor.highlighted();
                self.stage = Stage::Boot {
                    settled: if ready { settled + 1 } else { 0 },
                };
                if settled >= 20 {
                    self.stage = Stage::Shots { next: 0 };
                }
            }
            Stage::Shots { next } => {
                // frames to settle after each change: the highlighter answers
                // on its own thread. The last one asks for none: the idle
                // phase that follows counts every frame, and one the demo
                // asked for at the boundary is not the editor's.
                if next != 19 {
                    ui.request_frame();
                }
                match next {
                    0 => {
                        d.set_dark(ui, true);
                        d.editor.document_mut().goto_line(300);
                    }
                    9 => {
                        if self.screenshots {
                            ui.capture(0);
                        }
                    }
                    10 => d.set_dark(ui, false),
                    18 => {
                        if self.screenshots {
                            ui.capture(1);
                        }
                    }
                    19 => {
                        d.set_dark(ui, true);
                        self.stage = Stage::Phase;
                        self.begin_phase(d, ui);
                        self.drive(d, ui, Duration::ZERO, 0.0);
                        return;
                    }
                    _ => {}
                }
                self.stage = Stage::Shots { next: next + 1 };
            }
            Stage::Phase => {
                let now = ft.now;
                let elapsed = now.since(self.started.unwrap_or(now));
                let dt = now.since(self.last.unwrap_or(now)).as_secs_f64().min(0.05);
                self.last = Some(now);
                if elapsed.as_secs_f64() >= PHASES[self.index].seconds {
                    self.end_phase(d, ui);
                    self.index += 1;
                    if self.index == PHASES.len() {
                        self.stage = Stage::Done;
                        self.finish();
                    }
                    self.begin_phase(d, ui);
                }
                let elapsed = ft.now.since(self.started.unwrap_or(ft.now));
                self.drive(d, ui, elapsed, dt);
            }
            Stage::Done => {}
        }
    }
}

/// The name of capture `tag`.
pub fn shot_name(tag: u64) -> &'static str {
    SHOTS
        .get(usize::try_from(tag).unwrap_or(usize::MAX))
        .copied()
        .unwrap_or("shot")
}

/// A Rust file of 100,000 lines.
fn big_file() -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(5 << 20);
    for i in 0..10_000 {
        let _ = write!(
            text,
            "/// Item {i}: a generated function.\npub fn item_{i}(input: &str, limit: usize) -> Option<usize> {{\n    let count = input.len().min(limit);\n    if count > {i} {{ Some(count) }} else {{ None }}\n}}\n\n// a comment about item {i}\nconst LIMIT_{i}: u32 = {i};\nstruct S{i};\n\n"
        );
    }
    text
}

/// A 1 MiB JSON file on one line.
fn long_line_file() -> String {
    use std::fmt::Write as _;
    let mut text = String::from("[");
    let mut i = 0;
    while text.len() < (1 << 20) {
        if i > 0 {
            text.push(',');
        }
        let _ = write!(
            text,
            "{{\"id\":{i},\"name\":\"item-{i}\",\"tags\":[\"alpha\",\"beta\"],\"ok\":true,\"value\":{}.5}}",
            i % 97
        );
        i += 1;
    }
    text.push_str("]\n");
    text
}

const MARKDOWN: &str = "# ev-edit\n\nA **rope** buffer, `tree-sitter` colors and a *modal* editor.\n\n## Keys\n\n- `i` to type, Esc to return\n- `dd`, `yy`, `p`\n- [documents](docs/ev-view/documents.md)\n\n> Nothing is saved until `:w`.\n\n```rust\nfn main() {\n    println!(\"hello\");\n}\n```\n\n1. one\n2. two\n";
