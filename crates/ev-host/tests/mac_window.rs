//! Opens a real window and checks what only a real window shows: layer
//! sizes agree with the view, frames come only on request and of the right
//! kind, a late latch lands near its lead, the frame path allocates
//! nothing, resizes arrive as `Resized` then a `Resize` frame, and
//! synthesized key, text and pointer events reach the handler as the
//! contract says. It has its own `main` because a window needs the process
//! main thread, which the default test harness does not give. It skips,
//! exiting 0, when there is no window server.

#[cfg(target_os = "macos")]
#[path = "mac_window/probes.rs"]
mod probes;

#[cfg(target_os = "macos")]
mod window_test {
    use std::cell::{Cell, RefCell};
    use std::thread;
    use std::time::Duration;

    use dispatch2::DispatchQueue;
    use ev_gauge::alloc::{Counting, thread_counts};
    use ev_host::mac::{metal_layer, run};
    use ev_host::{
        Command, Event, FrameKind, FrameTime, Handler, Host, Rect, TextInput, Waker, WindowId,
        WindowOptions,
    };
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSScreen};
    use objc2_foundation::NSSize;
    use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDrawable};

    use super::probes::{self, Env};

    #[global_allocator]
    static ALLOC: Counting = Counting;

    const RUN_FRAMES: Duration = Duration::from_millis(250);
    const SETTLE: Duration = Duration::from_millis(50);
    const IDLE: Duration = Duration::from_millis(250);
    const ONE_FRAME: Duration = Duration::from_millis(100);
    const TIMEOUT: Duration = Duration::from_secs(20);
    /// The frame lead the late-latch check runs with.
    const LEAD: Duration = Duration::from_millis(3);

    /// Everything the handler saw while recording.
    pub struct Logged {
        pub event: Option<Event>,
        pub command: Option<Command>,
        /// The layer's `presentsWithTransaction` when a frame arrived.
        pub tx: bool,
    }

    thread_local! {
        pub static LOG: RefCell<Vec<Logged>> = RefCell::new(Vec::with_capacity(4096));
        static FAILS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static RECORD: Cell<bool> = const { Cell::new(false) };
        /// What the handler does to the text input when text arrives.
        pub static REACT: Cell<React> = const { Cell::new(React::Off) };
    }

    /// A handler's reaction to a text event, run inside the dispatch.
    #[derive(Clone, Copy, PartialEq)]
    pub enum React {
        Off,
        EndInput,
        ReplaceInput,
    }

    pub fn fail(what: String) {
        FAILS.with(|f| f.borrow_mut().push(what));
    }

    pub fn log_len() -> usize {
        LOG.with(|log| log.borrow().len())
    }

    /// The events logged after `mark`.
    pub fn since(mark: usize) -> Vec<Event> {
        LOG.with(|log| {
            log.borrow()[mark..]
                .iter()
                .filter_map(|l| l.event.clone())
                .collect()
        })
    }

    fn frames_since(mark: usize) -> Vec<FrameTime> {
        since(mark)
            .into_iter()
            .filter_map(|e| match e {
                Event::Frame(f) => Some(f),
                _ => None,
            })
            .collect()
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Phase {
        Running,
        Idle,
        OneFrame,
        Waking,
        Probing,
    }

    struct Test {
        window: Option<WindowId>,
        phase: Phase,
        frames: u64,
        mark: u64,
        sizes_checked: bool,
        /// Allocation count at the end of the last frame callback.
        alloc_end: Option<u64>,
        alloc_gaps: u32,
        alloc_measured: u32,
        /// Frames the handler still asks for after each frame.
        animate: u32,
        step: usize,
        /// Sizes the handler still sets, one per frame, in the sweep.
        sweep: u32,
        log_mark: usize,
        quit_requests: u32,
        /// Retries of the current polling step.
        polls: u32,
    }

    impl Test {
        fn request(&self, host: &mut dyn Host) {
            if let Some(window) = self.window.and_then(|id| host.window(id)) {
                window.request_frame();
            }
        }

        /// Size, scale and the layer's drawable size must agree.
        fn check_sizes(&mut self, host: &mut dyn Host, event_size: (f32, f32), event_scale: f32) {
            let Some(window) = self.window.and_then(|id| host.window(id)) else {
                return;
            };
            let (size, scale) = (window.size(), window.scale());
            let layer = metal_layer(window);
            check(
                size == event_size && (scale - event_scale).abs() < 1e-6,
                || {
                    format!(
                        "window reports {size:?} @{scale}, event said {event_size:?} @{event_scale}"
                    )
                },
            );
            check(size == (400.0, 300.0), || {
                format!("content size {size:?}, wanted 400x300")
            });
            let Some(layer) = layer else {
                check(false, || "no metal layer".into());
                return;
            };
            let drawable = layer.drawableSize();
            let want = (f64::from(size.0 * scale), f64::from(size.1 * scale));
            check(
                (drawable.width - want.0).abs() < 1.0 && (drawable.height - want.1).abs() < 1.0,
                || {
                    format!(
                        "drawable {}x{}, wanted {want:?}",
                        drawable.width, drawable.height
                    )
                },
            );
            check(
                (layer.contentsScale() - f64::from(scale)).abs() < 1e-6,
                || format!("contentsScale {}, scale {scale}", layer.contentsScale()),
            );
            self.sizes_checked = true;
        }

        fn finish(&mut self, host: &mut dyn Host) {
            if let Some(id) = self.window.take() {
                host.close_window(id);
            }
            host.quit();
        }

        fn react(&mut self, host: &mut dyn Host) {
            let react = REACT.with(Cell::get);
            if react == React::Off {
                return;
            }
            if react == React::ReplaceInput {
                self.text_input(host, "replaced", (1, 1));
            } else if let Some(w) = self.window_of(host) {
                w.set_text_input(None);
            }
        }

        fn window_of<'a>(&self, host: &'a mut dyn Host) -> Option<&'a mut dyn ev_host::Window> {
            self.window.and_then(|id| host.window(id))
        }

        /// Runs the current step again in 50 ms, up to 100 times (the OS
        /// answers when it answers); false once the tries are used up.
        fn poll(&mut self, host: &mut dyn Host) -> bool {
            if self.polls >= 100 {
                return false;
            }
            self.polls += 1;
            self.step -= 1;
            host.set_timer(host.now() + Duration::from_millis(50), 100);
            true
        }

        /// Runs `probe` from the main queue, outside any callback, then
        /// wakes the handler for the next step.
        fn probe(host: &dyn Host, probe: fn(&Env)) {
            let waker: Waker = host.waker();
            DispatchQueue::main().exec_async(move || {
                match Env::new() {
                    Some(env) => probe(&env),
                    None => fail("no window to probe".into()),
                }
                waker.wake();
            });
        }

        fn text_input(&mut self, host: &mut dyn Host, text: &str, selection: (usize, usize)) {
            let input = TextInput {
                rect: Rect {
                    x: 10.0,
                    y: 10.0,
                    width: 2.0,
                    height: 16.0,
                },
                text: text.into(),
                selection,
            };
            if let Some(w) = self.window_of(host) {
                w.set_text_input(Some(input));
            }
        }

        // a flat script of steps, one arm each, reads better than helpers.
        #[allow(clippy::too_many_lines)]
        /// The steps after the basic phases. Each one checks what the
        /// previous one set going and starts the next; a probe step
        /// returns after queueing its block, and `wake` calls `step` again.
        fn step(&mut self, host: &mut dyn Host) {
            let n = self.step;
            self.step += 1;
            let after = |host: &mut dyn Host, ms: u64| {
                host.set_timer(host.now() + Duration::from_millis(ms), 100);
            };
            match n {
                // idle -> a request gives one immediate frame, at once.
                0 => {
                    RECORD.with(|r| r.set(true));
                    self.log_mark = log_len();
                    self.request(host);
                    self.mark = host.now().as_nanos();
                    after(host, 150);
                }
                1 => {
                    let frames = frames_since(self.log_mark);
                    check(
                        frames.len() == 1 && frames[0].kind == FrameKind::Immediate,
                        || format!("first request after idle: {frames:?}"),
                    );
                    if let Some(f) = frames.first() {
                        let wait = f.now.as_nanos().saturating_sub(self.mark);
                        check(wait < 3_000_000, || {
                            format!("immediate frame came after {wait} ns")
                        });
                        check(f.target > f.now, || {
                            format!("immediate target not ahead: {f:?}")
                        });
                    }
                    // then the clock: immediate first, clock frames after.
                    self.animate = 4;
                    self.log_mark = log_len();
                    self.request(host);
                    after(host, 200);
                }
                2 => {
                    let frames = frames_since(self.log_mark);
                    let kinds: Vec<FrameKind> = frames.iter().map(|f| f.kind).collect();
                    let want = [
                        FrameKind::Immediate,
                        FrameKind::Clock,
                        FrameKind::Clock,
                        FrameKind::Clock,
                        FrameKind::Clock,
                    ];
                    check(kinds == want, || format!("animation kinds {kinds:?}"));
                    for f in frames.iter().filter(|f| f.kind == FrameKind::Clock) {
                        // a real refresh interval: between 240 Hz and 24 Hz.
                        check((4_000_000..=42_000_000).contains(&f.interval), || {
                            format!("interval {} ns", f.interval)
                        });
                        check(f.target > f.now, || {
                            format!("clock target not ahead: {f:?}")
                        });
                    }
                    // late latch.
                    if let Some(w) = self.window_of(host) {
                        w.set_frame_lead(Some(LEAD));
                    }
                    self.animate = 40;
                    self.log_mark = log_len();
                    self.request(host);
                    after(host, 700);
                }
                3 => {
                    let mut leads: Vec<u64> = frames_since(self.log_mark)
                        .iter()
                        .filter(|f| f.kind == FrameKind::Clock)
                        .map(|f| f.target.since(f.now).as_nanos().try_into().unwrap_or(0))
                        .collect();
                    leads.sort_unstable();
                    let median = leads.get(leads.len() / 2).copied().unwrap_or(0);
                    let lead = u64::try_from(LEAD.as_nanos()).unwrap_or(0);
                    check(
                        leads.len() >= 20 && median.abs_diff(lead) < 1_500_000,
                        || {
                            format!(
                                "lead median {median} ns of {} frames, wanted ~{lead}",
                                leads.len()
                            )
                        },
                    );
                    if let Some(w) = self.window_of(host) {
                        w.set_frame_lead(None);
                    }
                    // sync off and on.
                    let mut layers = Vec::new();
                    if let Some(w) = self.window_of(host) {
                        w.set_display_sync(false);
                        layers.push(metal_layer(w).is_some_and(|l| !l.displaySyncEnabled()));
                        w.set_display_sync(true);
                        layers.push(metal_layer(w).is_some_and(|l| l.displaySyncEnabled()));
                    }
                    check(layers == [true, true], || {
                        format!("display sync: {layers:?}")
                    });
                    // a resize while the handler runs waits for it to return.
                    self.log_mark = log_len();
                    if let Some(mtm) = MainThreadMarker::new() {
                        let app = NSApplication::sharedApplication(mtm);
                        if let Some(window) = app.windows().firstObject() {
                            window.setContentSize(NSSize::new(380.0, 280.0));
                        }
                    }
                    let inside = log_len() - self.log_mark;
                    check(inside == 0, || {
                        format!("{inside} events inside the callback")
                    });
                    after(host, 100);
                }
                4 => {
                    let events = since(self.log_mark);
                    let shape: Vec<&str> = events
                        .iter()
                        .filter_map(|e| match e {
                            Event::Resized { .. } => Some("resized"),
                            Event::Frame(f) if f.kind == FrameKind::Resize => Some("resize"),
                            _ => None,
                        })
                        .collect();
                    check(shape == ["resized", "resize"], || {
                        format!("queued resize: {shape:?}")
                    });
                    let tx = LOG.with(|l| {
                        l.borrow()[self.log_mark..]
                            .iter()
                            .any(|x| matches!(x.event, Some(Event::Frame(_))) && x.tx)
                    });
                    check(tx, || "resize frame without presentsWithTransaction".into());
                    let off = self
                        .window_of(host)
                        .and_then(metal_layer)
                        .is_some_and(|l| !l.presentsWithTransaction());
                    check(off, || "presentsWithTransaction stayed on".into());
                    Self::probe(host, probes::plain_resize);
                }
                5 => {
                    self.log_mark = log_len();
                    Self::probe(host, probes::live_resize_start);
                }
                6 => {
                    // a request during a live resize waits: ticks hold.
                    self.log_mark = log_len();
                    self.request(host);
                    after(host, 120);
                }
                7 => {
                    let frames = frames_since(self.log_mark);
                    check(frames.is_empty(), || {
                        format!("frames during a live resize: {frames:?}")
                    });
                    self.log_mark = log_len();
                    Self::probe(host, probes::live_resize_end);
                }
                8 => after(host, 80),
                9 => {
                    let frames = frames_since(self.log_mark);
                    check(frames.iter().any(|f| f.kind != FrameKind::Resize), || {
                        format!("no frame after the live resize: {frames:?}")
                    });
                    let off = self
                        .window_of(host)
                        .and_then(metal_layer)
                        .is_some_and(|l| !l.presentsWithTransaction());
                    check(off, || {
                        "presentsWithTransaction stayed on after the resize".into()
                    });
                    Self::probe(host, probes::pointer_time);
                }
                // keys with the input method off.
                10 => Self::probe(host, probes::plain_keys),
                11 => Self::probe(host, probes::command_key_up),
                // the input method on.
                12 => {
                    self.text_input(host, "hello", (4, 1));
                    Self::probe(host, |env| probes::selection_range(env, (1, 3)));
                }
                13 => {
                    self.text_input(host, "hello", (9, 2));
                    Self::probe(host, |env| probes::selection_range(env, (2, 3)));
                }
                14 => {
                    self.text_input(host, "hello world", (0, 0));
                    Self::probe(host, probes::marked_replacement);
                }
                15 => Self::probe(host, probes::arrow_is_a_key),
                16 => Self::probe(host, probes::consumed_letter),
                17 => {
                    // text input off while the key is still down.
                    if let Some(w) = self.window_of(host) {
                        w.set_text_input(None);
                    }
                    Self::probe(host, probes::press_after_lost_up);
                }
                // a program that resizes its own window every frame
                18 => {
                    self.log_mark = log_len();
                    self.sweep = 40;
                    self.request(host);
                    after(host, 1500);
                }
                19 => {
                    let frames = frames_since(self.log_mark);
                    self.sweep = 0;
                    // 40 sizes at one per refresh take well under a second;
                    // a starved drawable queue stalls each frame for one
                    let late = frames
                        .windows(2)
                        .filter(|w| w[1].now.since(w[0].now) > Duration::from_millis(100))
                        .count();
                    check(frames.len() >= 40 && late == 0, || {
                        format!(
                            "{} frames for 40 sizes, {late} gaps over 100 ms",
                            frames.len()
                        )
                    });
                    // handlers that change the text input from inside a text event.
                    self.text_input(host, "hello", (0, 0));
                    Self::probe(host, probes::commit_ends_input);
                }
                20 => {
                    self.text_input(host, "hello", (0, 0));
                    Self::probe(host, probes::compose_changes_input);
                }
                21 => {
                    self.text_input(host, "hello", (0, 0));
                    Self::probe(host, probes::cancel_and_insert_end_input);
                }
                // a second launch asks the running app to come forward
                22 => {
                    if let Some(w) = self.window_of(host) {
                        w.minimize();
                    }
                    self.polls = 0;
                    after(host, 50);
                }
                23 => {
                    let hidden = self.window_of(host).is_some_and(|w| !w.is_visible());
                    if !hidden && self.poll(host) {
                        return;
                    }
                    check(hidden, || "the window did not minimize".into());
                    host.activate();
                    self.polls = 0;
                    after(host, 50);
                }
                24 => {
                    let up = self
                        .window_of(host)
                        .is_some_and(|w| w.is_visible() && w.is_focused());
                    if !up && self.poll(host) {
                        return;
                    }
                    check(up, || "activate left the window hidden or not key".into());
                    Self::probe(host, probes::terminate_later);
                }
                _ => {
                    check(self.quit_requests == 1, || {
                        format!("{} QuitRequested commands, wanted 1", self.quit_requests)
                    });
                    self.finish(host);
                }
            }
        }
    }

    fn check(ok: bool, what: impl FnOnce() -> String) {
        if !ok {
            fail(what());
        }
    }

    impl Handler for Test {
        fn start(&mut self, host: &mut dyn Host) {
            let id = host.open_window(WindowOptions {
                title: "ev-host mac_window".into(),
                size: (400.0, 300.0),
                ..WindowOptions::default()
            });
            self.window = Some(id);
            if let Some(layer) = host.window(id).and_then(metal_layer) {
                layer.setDevice(MTLCreateSystemDefaultDevice().as_deref());
            }
            self.request(host);
            host.set_timer(host.now() + RUN_FRAMES, 1);
            host.set_timer(host.now() + TIMEOUT, 99);
        }

        fn event(&mut self, host: &mut dyn Host, _window: WindowId, event: Event) {
            if let Event::Frame(_) = event {
                self.frames += 1;
                if self.phase == Phase::Running {
                    // the allocation counter between frame callbacks sees
                    // the host's own path: the link tick, the post, the
                    // dispatch. Frames 8 to 24 are steady state.
                    let now = thread_counts().0;
                    if let (Some(end), true) = (self.alloc_end, (8..24).contains(&self.frames)) {
                        self.alloc_measured += 1;
                        self.alloc_gaps += u32::from(now != end);
                    }
                    self.request(host);
                    self.alloc_end = Some(thread_counts().0);
                    return;
                }
            }
            if let Event::Text(..) = event {
                self.react(host);
            }
            if RECORD.with(Cell::get) {
                let tx = matches!(event, Event::Frame(_))
                    && self
                        .window_of(host)
                        .and_then(metal_layer)
                        .is_some_and(|l| l.presentsWithTransaction());
                LOG.with(|log| {
                    log.borrow_mut().push(Logged {
                        event: Some(event.clone()),
                        command: None,
                        tx,
                    });
                });
            }
            match event {
                Event::Resized { size, scale } if !self.sizes_checked => {
                    self.check_sizes(host, size, scale);
                }
                Event::Frame(_) if self.sweep > 0 => {
                    self.sweep -= 1;
                    let k = f32::from(u8::try_from(self.sweep % 20).unwrap_or(0));
                    let width = 300.0 + 6.0 * k;
                    if let Some(w) = self.window_of(host) {
                        // what a renderer does: take the frame's drawable
                        // (this blocks when both are still in flight) and
                        // present it
                        if let Some(drawable) = metal_layer(w).and_then(|l| l.nextDrawable()) {
                            drawable.present();
                        }
                        w.set_size(width, 240.0 + 3.0 * k);
                    }
                    self.request(host);
                }
                Event::Frame(_) if self.animate > 0 => {
                    self.animate -= 1;
                    self.request(host);
                }
                _ => {}
            }
        }

        fn wake(&mut self, host: &mut dyn Host) {
            match self.phase {
                Phase::Waking => {
                    self.phase = Phase::Probing;
                    self.step(host);
                }
                Phase::Probing => self.step(host),
                _ => {}
            }
        }

        fn command(&mut self, host: &mut dyn Host, command: Command) {
            if RECORD.with(Cell::get) {
                LOG.with(|log| {
                    log.borrow_mut().push(Logged {
                        event: None,
                        command: Some(command.clone()),
                        tx: false,
                    });
                });
            }
            if command == Command::QuitRequested {
                // the test says no: the answer to the system is "cancel".
                self.quit_requests += 1;
                return;
            }
            let Command::Timer(token) = command else {
                return;
            };
            match token {
                // frames flowed for a while; stop asking.
                1 => {
                    let frames = self.frames;
                    check(frames >= 5, || {
                        format!("only {frames} frames in {RUN_FRAMES:?}")
                    });
                    let (gaps, measured) = (self.alloc_gaps, self.alloc_measured);
                    check(measured >= 8, || format!("only {measured} frames measured"));
                    // a per-frame allocation would show in every gap. AppKit's
                    // own callbacks (a cursor rect reset) allocate in objc2's
                    // debug checks now and then, so one stray gap is allowed.
                    check(gaps <= 1, || {
                        format!("{gaps} of {measured} frames allocated between callbacks")
                    });
                    self.phase = Phase::Idle;
                    host.set_timer(host.now() + SETTLE, 2);
                }
                // the frame already in flight has landed: nothing more may come.
                2 => {
                    self.mark = self.frames;
                    host.set_timer(host.now() + IDLE, 3);
                }
                3 => {
                    let extra = self.frames - self.mark;
                    check(extra == 0, || format!("{extra} frames while idle"));
                    self.phase = Phase::OneFrame;
                    self.request(host);
                    host.set_timer(host.now() + ONE_FRAME, 4);
                }
                4 => {
                    let extra = self.frames - self.mark;
                    check(extra == 1, || format!("{extra} frames after one request"));
                    self.phase = Phase::Waking;
                    let waker = host.waker();
                    thread::spawn(move || waker.wake());
                }
                100 => self.step(host),
                99 => {
                    check(false, || format!("timed out in phase {}", self.phase as u8));
                    self.finish(host);
                }
                _ => {}
            }
        }
    }

    pub fn main() {
        let Some(mtm) = MainThreadMarker::new() else {
            println!("skip: not on the main thread");
            return;
        };
        if NSScreen::screens(mtm).is_empty() {
            println!("skip: no window server (NSScreen.screens is empty)");
            return;
        }
        if MTLCreateSystemDefaultDevice().is_none() {
            println!("skip: no Metal device");
            return;
        }
        run(Test {
            window: None,
            phase: Phase::Running,
            frames: 0,
            mark: 0,
            sizes_checked: false,
            alloc_end: None,
            alloc_gaps: 0,
            alloc_measured: 0,
            animate: 0,
            step: 0,
            sweep: 0,
            log_mark: 0,
            quit_requests: 0,
            polls: 0,
        });
        let failures = FAILS.with(|f| f.borrow().clone());
        if failures.is_empty() {
            println!("ok");
        } else {
            for failure in &failures {
                eprintln!("FAIL: {failure}");
            }
            std::process::exit(1);
        }
    }
}

#[cfg(target_os = "macos")]
use window_test::{LOG, REACT, React, fail, log_len, since};

#[cfg(target_os = "macos")]
fn main() {
    window_test::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("skip: macOS only");
}
