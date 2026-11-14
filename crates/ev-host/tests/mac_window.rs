//! Opens a real window and checks what only a real window shows: layer
//! sizes agree with the view, frames come only on request, a wake from
//! another thread reaches the handler. It has its own `main` because a
//! window needs the process main thread, which the default test harness
//! does not give. It skips, exiting 0, when there is no window server.

#[cfg(target_os = "macos")]
mod window_test {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::thread;
    use std::time::Duration;

    use ev_host::mac::{metal_layer, run};
    use ev_host::{Command, Event, Handler, Host, WindowId, WindowOptions};
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;
    use objc2_metal::MTLCreateSystemDefaultDevice;

    const RUN_FRAMES: Duration = Duration::from_millis(250);
    const SETTLE: Duration = Duration::from_millis(50);
    const IDLE: Duration = Duration::from_millis(250);
    const ONE_FRAME: Duration = Duration::from_millis(100);
    const TIMEOUT: Duration = Duration::from_secs(3);

    #[derive(Clone, Copy, PartialEq)]
    enum Phase {
        Running,
        Idle,
        OneFrame,
        Waking,
    }

    struct Test {
        failures: Rc<RefCell<Vec<String>>>,
        window: Option<WindowId>,
        phase: Phase,
        frames: u64,
        mark: u64,
        sizes_checked: bool,
    }

    impl Test {
        fn check(&self, ok: bool, what: impl FnOnce() -> String) {
            if !ok {
                self.failures.borrow_mut().push(what());
            }
        }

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
            self.check(
                size == event_size && (scale - event_scale).abs() < 1e-6,
                || {
                    format!(
                        "window reports {size:?} @{scale}, event said {event_size:?} @{event_scale}"
                    )
                },
            );
            self.check(size == (400.0, 300.0), || {
                format!("content size {size:?}, wanted 400x300")
            });
            let Some(layer) = layer else {
                self.check(false, || "no metal layer".into());
                return;
            };
            let drawable = layer.drawableSize();
            let want = (f64::from(size.0 * scale), f64::from(size.1 * scale));
            self.check(
                (drawable.width - want.0).abs() < 1.0 && (drawable.height - want.1).abs() < 1.0,
                || {
                    format!(
                        "drawable {}x{}, wanted {want:?}",
                        drawable.width, drawable.height
                    )
                },
            );
            self.check(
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
            match event {
                Event::Resized { size, scale } if !self.sizes_checked => {
                    self.check_sizes(host, size, scale);
                }
                Event::Frame(_) => {
                    self.frames += 1;
                    if self.phase == Phase::Running {
                        self.request(host);
                    }
                }
                _ => {}
            }
        }

        fn wake(&mut self, host: &mut dyn Host) {
            if self.phase == Phase::Waking {
                self.finish(host);
            }
        }

        fn command(&mut self, host: &mut dyn Host, command: Command) {
            let Command::Timer(token) = command else {
                return;
            };
            match token {
                // frames flowed for a while; stop asking.
                1 => {
                    let frames = self.frames;
                    self.check(frames >= 5, || {
                        format!("only {frames} frames in {RUN_FRAMES:?}")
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
                    self.check(extra == 0, || format!("{extra} frames while idle"));
                    self.phase = Phase::OneFrame;
                    self.request(host);
                    host.set_timer(host.now() + ONE_FRAME, 4);
                }
                4 => {
                    let extra = self.frames - self.mark;
                    self.check(extra == 1, || format!("{extra} frames after one request"));
                    self.phase = Phase::Waking;
                    let waker = host.waker();
                    thread::spawn(move || waker.wake());
                }
                99 => {
                    self.check(false, || format!("timed out in phase {}", self.phase as u8));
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
        let failures = Rc::new(RefCell::new(Vec::new()));
        run(Test {
            failures: Rc::clone(&failures),
            window: None,
            phase: Phase::Running,
            frames: 0,
            mark: 0,
            sizes_checked: false,
        });
        let failures = failures.borrow();
        if failures.is_empty() {
            println!("ok");
        } else {
            for failure in failures.iter() {
                eprintln!("FAIL: {failure}");
            }
            std::process::exit(1);
        }
    }
}

#[cfg(target_os = "macos")]
fn main() {
    window_test::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("skip: macOS only");
}
