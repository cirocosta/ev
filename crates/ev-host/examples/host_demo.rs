//! A window that clears to a changing color, plus the measurements that
//! back ev-host's claims. Run: `cargo run --release -p ev-host --example
//! host_demo -- <mode>` with one of
//!
//! - `frames`: request a frame on every frame for 3 s; print the frame
//!   interval and the lead time to the presentation target;
//! - `idle`: request no frames after the first; print the frames and the
//!   CPU time over 2 s;
//! - `wake`: 2,000 wakes at 1 ms spacing; print the wake latency;
//! - `burst`: 1,000,000 wakes from 4 threads in a tight loop;
//! - `events`: print every event until the window closes (for a human).

#[cfg(target_os = "macos")]
mod demo {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use ev_host::mac::{frame_drawable, metal_layer, process_usage};
    use ev_host::{
        Command, Cursor, Event, Handler, Host, Menu, MenuItem, Modifiers, Rect, Shortcut,
        TextInput, Time, WindowId, WindowOptions,
    };
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_metal::{
        MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue,
        MTLCreateSystemDefaultDevice, MTLDevice, MTLLoadAction, MTLRenderPassDescriptor,
        MTLStoreAction,
    };
    use objc2_quartz_core::CAMetalDrawable;

    const FRAMES_RUN: Duration = Duration::from_secs(3);
    const IDLE_RUN: Duration = Duration::from_secs(2);
    const PACED_WAKES: u64 = 2_000;
    const BURST_THREADS: u64 = 4;
    const BURST_PER_THREAD: u64 = 250_000;
    const TIMER_IDLE: u64 = 1;
    const TIMER_SETTLED: u64 = 2;
    /// The first frame's own cost (window, drawable, one more tick) is not idle cost.
    const SETTLE: Duration = Duration::from_millis(500);
    const SETTLED_RUN: Duration = Duration::from_millis(1500);

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Frames,
        Idle,
        Wake,
        Burst,
        Events,
    }

    /// State shared with the thread that sends wakes.
    struct WakeProbe {
        base: Instant,
        /// Send time (ns since `base`, plus 1) of the oldest wake that the
        /// handler has not seen; 0 when none.
        oldest: AtomicU64,
        done: AtomicBool,
    }

    struct Demo {
        mode: Mode,
        queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
        window: Option<WindowId>,
        first_frame: Option<Time>,
        frame_count: u64,
        nows: Vec<u64>,
        targets: Vec<u64>,
        leads: Vec<u64>,
        deadline_leads: Vec<u64>,
        cpu_at_first: Duration,
        cpu_settled: Duration,
        probe: Arc<WakeProbe>,
        latencies: Vec<u64>,
        handler_wakes: u64,
        rss_before: u64,
        started: Instant,
    }

    pub fn main() {
        let mode = match std::env::args().nth(1).as_deref() {
            Some("frames") => Mode::Frames,
            Some("idle") => Mode::Idle,
            Some("wake") => Mode::Wake,
            Some("burst") => Mode::Burst,
            Some("events") => Mode::Events,
            _ => {
                eprintln!("usage: host_demo frames|idle|wake|burst|events");
                std::process::exit(2);
            }
        };
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            eprintln!("host_demo: no Metal device on this machine");
            std::process::exit(1);
        };
        let Some(queue) = device.newCommandQueue() else {
            eprintln!("host_demo: could not create a Metal command queue");
            std::process::exit(1);
        };
        DEVICE.with(|slot| *slot.borrow_mut() = Some(device));
        let probe = Arc::new(WakeProbe {
            base: Instant::now(),
            oldest: AtomicU64::new(0),
            done: AtomicBool::new(false),
        });
        ev_host::mac::run(Demo {
            mode,
            queue,
            window: None,
            first_frame: None,
            frame_count: 0,
            nows: Vec::new(),
            targets: Vec::new(),
            leads: Vec::new(),
            deadline_leads: Vec::new(),
            cpu_at_first: Duration::ZERO,
            cpu_settled: Duration::ZERO,
            probe,
            latencies: Vec::new(),
            handler_wakes: 0,
            rss_before: 0,
            started: Instant::now(),
        });
    }

    thread_local! {
        // the device is not `Send`; the handler runs on this thread.
        static DEVICE: std::cell::RefCell<Option<Retained<ProtocolObject<dyn MTLDevice>>>> =
            const { std::cell::RefCell::new(None) };
    }

    fn percentile(sorted: &[u64], p: f64) -> u64 {
        if sorted.is_empty() {
            return 0;
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let index = ((sorted.len() - 1) as f64 * p).round() as usize;
        sorted[index]
    }

    #[allow(clippy::cast_precision_loss)]
    fn ms(nanos: u64) -> f64 {
        nanos as f64 / 1e6
    }

    #[allow(clippy::cast_precision_loss)]
    fn us(nanos: u64) -> f64 {
        nanos as f64 / 1e3
    }

    impl Demo {
        fn clear_color(now: Time) -> MTLClearColor {
            #[allow(clippy::cast_precision_loss)]
            let t = now.as_nanos() as f64 / 1e9;
            MTLClearColor {
                red: 0.5 + 0.5 * t.sin(),
                green: 0.5 + 0.5 * (t * 0.7 + 2.0).sin(),
                blue: 0.5 + 0.5 * (t * 1.3 + 4.0).sin(),
                alpha: 1.0,
            }
        }

        /// A render pass whose only work is the clear, then present.
        fn draw(&self, frame: &ev_host::FrameTime) {
            let Some(drawable) = frame_drawable(frame) else {
                return;
            };
            let Some(commands) = self.queue.commandBuffer() else {
                return;
            };
            let pass = MTLRenderPassDescriptor::renderPassDescriptor();
            // the one unsafe call in the example: the binding does not
            // bounds-check the index.
            #[allow(unsafe_code)]
            // SAFETY: attachment 0 always exists on a render pass descriptor.
            let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
            color.setTexture(Some(&drawable.texture()));
            color.setLoadAction(MTLLoadAction::Clear);
            color.setStoreAction(MTLStoreAction::Store);
            color.setClearColor(Self::clear_color(frame.now));
            if let Some(encoder) = commands.renderCommandEncoderWithDescriptor(&pass) {
                encoder.endEncoding();
            }
            commands.presentDrawable(ProtocolObject::from_ref(&*drawable));
            commands.commit();
        }

        fn open(&mut self, host: &mut dyn Host) {
            let id = host.open_window(WindowOptions {
                title: "ev-host demo".into(),
                size: (900.0, 600.0),
                ..WindowOptions::default()
            });
            self.window = Some(id);
            let device = DEVICE.with(|slot| slot.borrow().clone());
            if let Some(window) = host.window(id) {
                if let Some(layer) = metal_layer(window) {
                    layer.setDevice(device.as_deref());
                }
                window.request_frame();
            }
        }

        fn on_frame(&mut self, host: &mut dyn Host, window: WindowId, frame: &ev_host::FrameTime) {
            self.draw(frame);
            self.frame_count += 1;
            let first = *self.first_frame.get_or_insert_with(|| {
                self.cpu_at_first = process_usage().map_or(Duration::ZERO, |u| u.cpu);
                if self.mode == Mode::Idle {
                    host.set_timer(frame.now + SETTLE, TIMER_SETTLED);
                    host.set_timer(frame.now + IDLE_RUN, TIMER_IDLE);
                }
                frame.now
            });
            if self.mode == Mode::Frames {
                self.nows.push(frame.now.as_nanos());
                self.targets.push(frame.target.as_nanos());
                self.deadline_leads.push(
                    frame
                        .deadline
                        .since(frame.now)
                        .as_nanos()
                        .try_into()
                        .unwrap_or(0),
                );
                self.leads.push(
                    frame
                        .target
                        .since(frame.now)
                        .as_nanos()
                        .try_into()
                        .unwrap_or(0),
                );
                if frame.now.since(first) >= FRAMES_RUN {
                    self.report_frames();
                    host.quit();
                } else if let Some(w) = host.window(window) {
                    w.request_frame();
                }
            }
        }

        fn report_frames(&self) {
            let gaps = |series: &[u64]| -> Vec<u64> {
                series
                    .windows(2)
                    .map(|w| w[1].saturating_sub(w[0]))
                    .collect()
            };
            let mut callback = gaps(&self.nows);
            let mut target = gaps(&self.targets);
            let mut leads = self.leads.clone();
            let mut deadlines = self.deadline_leads.clone();
            for series in [&mut callback, &mut target, &mut leads, &mut deadlines] {
                series.sort_unstable();
            }
            #[allow(clippy::cast_precision_loss)]
            let mean = |s: &[u64]| ms(s.iter().sum::<u64>()) / s.len().max(1) as f64;
            println!("frames: {}", self.frame_count);
            println!(
                "callback interval: mean {:.3} ms ({:.1} Hz), p99 {:.3} ms, max {:.3} ms",
                mean(&callback),
                1e3 / mean(&callback),
                ms(percentile(&callback, 0.99)),
                ms(percentile(&callback, 1.0)),
            );
            println!(
                "target interval:   mean {:.3} ms ({:.1} Hz), p99 {:.3} ms",
                mean(&target),
                1e3 / mean(&target),
                ms(percentile(&target, 0.99)),
            );
            println!(
                "lead (target - callback): mean {:.3} ms, min {:.3} ms, p50 {:.3} ms, max {:.3} ms",
                mean(&leads),
                ms(percentile(&leads, 0.0)),
                ms(percentile(&leads, 0.5)),
                ms(percentile(&leads, 1.0)),
            );
            println!(
                "commit deadline lead (deadline - callback): mean {:.3} ms, min {:.3} ms, max {:.3} ms",
                mean(&deadlines),
                ms(percentile(&deadlines, 0.0)),
                ms(percentile(&deadlines, 1.0)),
            );
        }

        fn report_idle(&self) {
            let cpu = process_usage().map_or(Duration::ZERO, |u| u.cpu);
            println!("frames in {:?}: {} (must be 1)", IDLE_RUN, self.frame_count);
            println!(
                "cpu time, first frame to the end: {:.2} ms",
                cpu.saturating_sub(self.cpu_at_first).as_secs_f64() * 1e3
            );
            println!(
                "cpu time, last {:?} of the wait: {:.2} ms",
                SETTLED_RUN,
                cpu.saturating_sub(self.cpu_settled).as_secs_f64() * 1e3
            );
        }

        /// Sends the paced wakes, then (for `Wake`) nothing more.
        fn spawn_paced(&self, host: &dyn Host) {
            let (waker, probe) = (host.waker(), Arc::clone(&self.probe));
            thread::spawn(move || {
                for _ in 0..PACED_WAKES {
                    let stamp = u64::try_from(probe.base.elapsed().as_nanos()).unwrap_or(0) + 1;
                    // keep the oldest unseen send time, as coalescing does.
                    let _ = probe.oldest.compare_exchange(
                        0,
                        stamp,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    waker.wake();
                    thread::sleep(Duration::from_millis(1));
                }
                probe.done.store(true, Ordering::Release);
                waker.wake();
            });
        }

        fn spawn_burst(&mut self, host: &dyn Host) {
            self.rss_before = process_usage().map_or(0, |u| u.peak_rss);
            self.started = Instant::now();
            let (waker, probe) = (host.waker(), Arc::clone(&self.probe));
            thread::spawn(move || {
                let senders: Vec<_> = (0..BURST_THREADS)
                    .map(|_| {
                        let waker = waker.clone();
                        thread::spawn(move || {
                            for _ in 0..BURST_PER_THREAD {
                                waker.wake();
                            }
                        })
                    })
                    .collect();
                for sender in senders {
                    let _ = sender.join();
                }
                probe.done.store(true, Ordering::Release);
                waker.wake();
            });
        }

        fn on_wake(&mut self, host: &mut dyn Host) {
            self.handler_wakes += 1;
            let oldest = self.probe.oldest.swap(0, Ordering::AcqRel);
            if oldest != 0 && self.mode == Mode::Wake {
                let now = u64::try_from(self.probe.base.elapsed().as_nanos()).unwrap_or(0) + 1;
                self.latencies.push(now.saturating_sub(oldest));
            }
            if !self.probe.done.load(Ordering::Acquire) {
                return;
            }
            match self.mode {
                Mode::Wake => {
                    let mut l = std::mem::take(&mut self.latencies);
                    l.sort_unstable();
                    println!(
                        "wakes sent: {PACED_WAKES}, handler wakes: {}",
                        self.handler_wakes
                    );
                    println!(
                        "wake latency: p50 {:.1} us, p99 {:.1} us, max {:.1} us",
                        us(percentile(&l, 0.5)),
                        us(percentile(&l, 0.99)),
                        us(percentile(&l, 1.0)),
                    );
                    host.quit();
                }
                Mode::Burst => {
                    let sent = BURST_THREADS * BURST_PER_THREAD;
                    let rss = process_usage().map_or(0, |u| u.peak_rss);
                    println!(
                        "burst: {sent} wakes from {BURST_THREADS} threads in {:.1} ms, \
                         handler wakes: {}",
                        self.started.elapsed().as_secs_f64() * 1e3,
                        self.handler_wakes
                    );
                    println!(
                        "peak rss before {} KiB, after {} KiB",
                        self.rss_before / 1024,
                        rss / 1024
                    );
                    host.quit();
                }
                _ => {}
            }
        }

        fn menus() -> Vec<Menu> {
            vec![Menu {
                title: "Demo".into(),
                items: vec![
                    MenuItem::Item {
                        title: "Ping".into(),
                        command: 7,
                        shortcut: Some(Shortcut {
                            key: 'k',
                            modifiers: Modifiers::META,
                        }),
                    },
                    MenuItem::Separator,
                    MenuItem::Item {
                        title: "Open example.com".into(),
                        command: 8,
                        shortcut: None,
                    },
                ],
            }]
        }
    }

    impl Handler for Demo {
        fn start(&mut self, host: &mut dyn Host) {
            match self.mode {
                Mode::Frames | Mode::Idle | Mode::Events => self.open(host),
                Mode::Wake => self.spawn_paced(host),
                Mode::Burst => self.spawn_burst(host),
            }
            if self.mode == Mode::Events {
                host.set_menus(&Self::menus());
                if let Some(window) = self.window.and_then(|id| host.window(id)) {
                    window.set_cursor(Cursor::IBeam);
                    window.set_text_input(Some(TextInput {
                        rect: Rect {
                            x: 20.0,
                            y: 20.0,
                            width: 2.0,
                            height: 20.0,
                        },
                        ..TextInput::default()
                    }));
                }
                println!(
                    "events: type, click, scroll, drop files, use the Demo menu; close to exit"
                );
            }
        }

        fn event(&mut self, host: &mut dyn Host, window: WindowId, event: Event) {
            match (&event, self.mode) {
                (Event::Frame(frame), _) => self.on_frame(host, window, frame),
                (Event::CloseRequested, _) => {
                    host.close_window(window);
                    host.quit();
                }
                _ => {}
            }
            if self.mode == Mode::Events && !matches!(event, Event::Frame(_)) {
                println!("window {} {event:?}", window.0);
            }
        }

        fn wake(&mut self, host: &mut dyn Host) {
            self.on_wake(host);
        }

        fn command(&mut self, host: &mut dyn Host, command: Command) {
            match command {
                Command::Timer(TIMER_IDLE) => {
                    self.report_idle();
                    host.quit();
                }
                Command::Timer(TIMER_SETTLED) => {
                    self.cpu_settled = process_usage().map_or(Duration::ZERO, |u| u.cpu);
                }
                Command::QuitRequested => host.quit(),
                Command::Menu(8) => host.open_url("https://example.com"),
                other if self.mode == Mode::Events => println!("command {other:?}"),
                _ => {}
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn main() {
    demo::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("host_demo needs macOS");
}
