//! An SDL diagnostic window exercising actual Desk actions from real input.
//! This is a probe, not EV's supported Linux Host. Swap is a CPU API call,
//! not a compositor presentation event or a measured FPS.
use std::io;
use std::time::{Duration, Instant};

use ev_desk::app::Desk;
use ev_draw::geom::Point;
use ev_draw::linux_egl::{SdlEvent, SdlSize};
use ev_host::{
    Button, Event, Host, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, Script, Scroll,
    ScrollUnit, TextEvent, WindowId, code,
};
use ev_ui::Driver;

use super::presenter::{Backend, LiveStats};

// Lab fallback only: this is a CPU demand clock, not a display mode.
const SELECTION_WORDS: [&str; 2] = ["server", "write"];

const DEMAND_INTERVAL: Duration = Duration::from_nanos(8_333_333);

/// Keep a fixed phase across late wakes. Do not replay missed deadlines:
/// the live loop builds at most one frame and services input first.
fn next_demand(previous: Instant, now: Instant) -> Instant {
    let late = now.saturating_duration_since(previous);
    let interval = DEMAND_INTERVAL.as_nanos();
    // the remainder is below the fixed 8,333,333 ns interval.
    #[allow(clippy::cast_possible_truncation)]
    let elapsed_in_slot = (late.as_nanos() % interval) as u64;
    #[allow(
        clippy::unchecked_time_subtraction,
        reason = "the remainder is below the interval"
    )]
    let until_next = DEMAND_INTERVAL - Duration::from_nanos(elapsed_in_slot);
    now + until_next
}

/// If a press cannot start against the swap-acknowledged frame, don't
/// reinterpret it on a later scene. Match its release even across a swap.
struct StartFence([bool; 256]);

impl StartFence {
    fn allow(&mut self, button: u8, down: bool, current: bool) -> bool {
        let blocked = &mut self.0[usize::from(button)];
        if down {
            *blocked = !current;
            current
        } else {
            !std::mem::take(blocked)
        }
    }
}

/// Opt-in diagnostic handshake with the external X11 observer. All
/// file I/O is before timed input or after the graphics worker drains.
struct Observer(std::path::PathBuf);

impl Observer {
    fn wait(&self, name: &str, timeout: Duration) -> io::Result<()> {
        let file = self.0.join(name);
        let deadline = Instant::now() + timeout;
        while !file.try_exists()? {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("X Present observer did not signal {name}"),
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn mark(&self, name: &str) -> io::Result<()> {
        std::fs::write(
            self.0.join(name),
            b"
",
        )
    }
}

pub enum Mode {
    Diagnostic {
        span: Duration,
        capture: std::path::PathBuf,
        terminal_busy: bool,
        selection_replay: bool,
    },
    Preview,
}

// keep input dispatch, frame scheduling, and timing in loop order.
#[allow(clippy::too_many_lines)]
pub fn run(
    script: &mut Script<Driver<Desk, Backend>>,
    window: WindowId,
    mode: Mode,
) -> io::Result<()> {
    let (span, capture, terminal_busy, selection_replay) = match mode {
        Mode::Diagnostic {
            span,
            capture,
            terminal_busy,
            selection_replay,
        } => (Some(span), Some(capture), terminal_busy, selection_replay),
        Mode::Preview => (None, None, false, false),
    };
    let diagnostic = span.is_some();
    let replay_settings = span
        .map(super::replay::Settings::read)
        .transpose()?
        .flatten();
    if (terminal_busy || selection_replay) && replay_settings.is_some() {
        return Err(io::Error::other(
            "terminal and selection workloads cannot use feed wheel replay together",
        ));
    }
    let term_start = terminal_busy
        .then(|| super::term_probe::sample(script.handler().app()))
        .flatten();
    let mut taken_at = term_start.map(|sample| sample.taken);
    let mut adopt = super::metrics::Histogram::default();
    let mut adopted = 0u64;

    let trace = diagnostic
        .then(|| std::env::var_os("EV_LINUX_SDL_TRACE"))
        .flatten()
        .map(std::path::PathBuf::from);
    let trace_on = trace.is_some();
    let trace_cpu = trace_on && std::env::var_os("EV_LINUX_SDL_TRACE_THREAD_CPU").is_some();
    let mut trace_demand = super::timeline::InputDemand::default();
    let measure = trace_on
        || selection_replay
        || replay_settings.is_some()
        || (diagnostic && std::env::var_os("EV_LINUX_SDL_MEASURE").is_some());
    let observer = diagnostic
        .then(|| std::env::var_os("EV_LINUX_X11_OBSERVER_DIR"))
        .flatten()
        .map(|path| Observer(path.into()));
    if observer.is_some() && (!trace_on || replay_settings.is_none()) {
        return Err(io::Error::other(
            "X Present observation requires traced fixture replay",
        ));
    }
    let mut replay = None;
    let mut replay_observed = 0u32;
    let mut replay_requested = 0u32;
    let mut replay_initial = None;
    let mut timing = measure.then(super::metrics::Frontend::default);
    match script.handler_mut().presenter_mut() {
        Backend::Gl(direct) => {
            if trace_on {
                return Err(io::Error::other("SDL trace requires the graphics worker"));
            }
            direct.measuring = false;
            direct.pipelined = true;
            direct.live = Some(LiveStats::new(measure));
        }
        Backend::Worker(worker) => worker.start_live(measure, trace),
        Backend::Cpu(_) => return Err(io::Error::other("native diagnostic needs GL")),
    }
    script.set_refresh_interval(DEMAND_INTERVAL);
    if let Some(observer) = &observer {
        observer.wait("ready", Duration::from_secs(15))?;
        observer.mark("replay-start")?;
    }
    let mut last = Instant::now();
    let end = span.map(|span| last + span);
    let mut next_frame = last;
    let mut visible = true;
    let mut events = 0u64;
    let mut input = 0u64;
    let mut wakes = 0u64;
    let mut frames = 0u64;
    let mut slot_gated_checks = 0u64;
    let mut waits = 0u64;
    let mut held = None;
    let mut hit_probe = false;
    let fence_hits = diagnostic
        && std::env::var_os("EV_LINUX_X11_FENCE_HITS").is_some()
        && matches!(script.handler().presenter(), Backend::Worker(_));
    let mut start_fence = StartFence([false; 256]);
    let mut copied = script.host().clipboard_writes();
    let mut copy_checks = 0u32;
    let mut copy_mismatches = 0u32;
    let selection = if selection_replay {
        let targets = selection_targets(script)?;
        let wake = script
            .handler_mut()
            .presenter_mut()
            .enable_window_events()?;
        Some(super::replay::Replay::start_selection(wake, targets)?)
    } else {
        None
    };
    if let Some(settings) = replay_settings {
        replay_initial = feed_anchor(script);
        if replay_initial.is_none() {
            return Err(io::Error::other("SDL replay requires the feed fixture"));
        }
        let shape = script
            .window(window)
            .ok_or_else(|| io::Error::other("no replay window"))?;
        let size = ev_host::Window::size(shape);
        // SDL takes integral coordinates; keep the fractional position truncated.
        #[allow(clippy::cast_possible_truncation)]
        let at = ((size.0 * 0.7) as i32, (size.1 * 0.5) as i32);
        replay_requested = settings.count;
        let wake = script
            .handler_mut()
            .presenter_mut()
            .enable_window_events()?;
        replay = Some(super::replay::Replay::start(&settings, wake, at)?);
    }

    while end.is_none_or(|end| last < end) {
        let frame_pending = visible
            && can_build(script.handler().presenter())
            && script
                .window(window)
                .is_some_and(ev_host::ScriptWindow::frame_requested);
        let mut wake_at = end.unwrap_or(last + Duration::from_secs(300));
        if let Some(delay) = script.next_timer_delay() {
            wake_at = wake_at.min(last + delay);
        }
        if frame_pending {
            wake_at = wake_at.min(next_frame);
        }
        let remaining = wake_at.saturating_duration_since(Instant::now());
        // Service one message then reevaluate deadlines, so a sustained
        // pointer burst cannot monopolize rendering or timers.
        let timeout = ((remaining.as_nanos().div_ceil(1_000_000)).min(300_000)) as i32;
        if timeout != 0 {
            waits += 1;
        }
        let event = script
            .handler()
            .presenter()
            .window_event(timeout, measure || fence_hits)?;
        let now = Instant::now();
        script.advance(now - last);
        last = now;
        let stamped = script.host().now();
        if let Some(native) = event {
            events += 1;
            replay_observed += u32::from(native.replayed);
            if let Some(m) = &mut timing
                && let Some(age) = native.age_ms
            {
                m.input_queue.record(Duration::from_millis(u64::from(age)));
            }
            let modifiers = sdl_modifiers(native.modifiers);
            let translated = match window_input(native.event, diagnostic) {
                SdlEvent::Close => break,
                SdlEvent::HitProbe => {
                    if diagnostic
                        && matches!(script.handler().presenter(), Backend::Worker(_))
                        && script.handler_mut().app_mut().toggle_linux_hit_probe()
                        && let Backend::Worker(worker) = script.handler_mut().presenter_mut()
                    {
                        hit_probe = true;
                        worker.hold_probe();
                        if let Some(w) = script.host_mut().window(window) {
                            w.request_frame();
                        }
                    }
                    None
                }
                SdlEvent::Capture if capture.is_some() => {
                    let capture = capture.as_ref().unwrap();
                    if let Some(m) = &mut timing {
                        m.captures += 1;
                    }
                    let requested = match script.handler_mut().presenter_mut() {
                        Backend::Gl(direct) => {
                            if let Some(live) = &mut direct.live {
                                live.capture = Some(capture.clone());
                            }
                            true
                        }
                        Backend::Worker(worker) => worker.request_live_capture(capture.clone())?,
                        Backend::Cpu(_) => unreachable!(),
                    };
                    if requested && let Some(w) = script.host_mut().window(window) {
                        w.request_frame();
                    }
                    None
                }
                SdlEvent::Reveal => {
                    visible = true;
                    script.send(window, Event::Visibility(true));
                    let native = match script.handler().presenter() {
                        Backend::Worker(gfx) => gfx.native_dimensions(),
                        _ => None,
                    };
                    if let Some(size) = native {
                        configure(script, window, size, true)?;
                    } else if let Some(w) = script.window(window) {
                        let size = ev_host::Window::size(w);
                        script.send(window, Event::Resized { size, scale: 1.0 });
                    }
                    None
                }
                SdlEvent::Hide => {
                    visible = false;
                    if let Backend::Worker(gfx) = script.handler_mut().presenter_mut() {
                        gfx.native_configure(None)?;
                    }
                    Some(Event::Visibility(false))
                }
                SdlEvent::Resize(size) => {
                    if visible {
                        configure(script, window, size, false)?;
                    }
                    None
                }
                SdlEvent::Focus(focus) => {
                    if !focus {
                        held = None;
                    }
                    Some(Event::Focus(focus))
                }
                SdlEvent::Text(text) => Some(Event::Text(
                    TextEvent::Commit(text.as_str().to_owned()),
                    stamped,
                )),
                SdlEvent::Key {
                    down,
                    scancode,
                    symbol,
                    repeat,
                    modifiers: raw_modifiers,
                } => {
                    let special = edit_key(symbol)
                        .or_else(|| terminal_shortcut(symbol, scancode, raw_modifiers))
                        .map(|(key, code)| (key, code, modifiers));
                    let decoded = special.or_else(|| {
                        if !copy_symbol(symbol, modifiers) {
                            return None;
                        }
                        let driver = script.handler();
                        let normal_copy = driver.focused_node_id().is_some_and(|focus| {
                            !driver
                                .app()
                                .terms()
                                .iter()
                                .any(|tab| tab.view().presented_id() == focus)
                        });
                        copy_key(symbol, modifiers, normal_copy)
                    });
                    decoded.map(|(key, code, modifiers)| {
                        let mut key =
                            KeyEvent::new(if down { KeyState::Down } else { KeyState::Up }, key)
                                .with_code(code)
                                .with_modifiers(modifiers)
                                .with_time(stamped);
                        key.repeat = repeat;
                        Event::Key(key)
                    })
                }
                SdlEvent::Motion(x, y) => {
                    let mut pointer = Pointer::new(PointerKind::Moved, point((x, y)))
                        .with_modifiers(modifiers)
                        .with_time(stamped);
                    pointer.button = held;
                    Some(Event::Pointer(pointer))
                }
                SdlEvent::Button {
                    down,
                    button,
                    clicks,
                    at,
                } => {
                    let raw_button = button;
                    let button = match button {
                        1 => Button::Left,
                        3 => Button::Right,
                        n => Button::Other(n),
                    };
                    let mut allow = true;
                    if (hit_probe || fence_hits)
                        && let Backend::Worker(worker) = script.handler_mut().presenter_mut()
                    {
                        worker.reap()?;
                        if fence_hits {
                            allow = start_fence.allow(
                                raw_button,
                                down,
                                worker.new_gesture_is_current(native.button_stamp_floor),
                            );
                        }
                        if hit_probe {
                            let (swapped, queued) = worker.hit_serials();
                            println!(
                                "hit-probe button {down} at {at:?}, last swap API serial={swapped}, latest admitted={queued}, dispatched={allow}"
                            );
                        }
                    }
                    if allow {
                        held = down.then_some(button);
                    }
                    let kind = if down {
                        PointerKind::Down
                    } else {
                        PointerKind::Up
                    };
                    allow.then(|| {
                        Event::Pointer(
                            Pointer::new(kind, point(at))
                                .with_button(button)
                                .with_clicks(clicks)
                                .with_modifiers(modifiers)
                                .with_time(stamped),
                        )
                    })
                }
                SdlEvent::Wheel { delta, at } => Some(Event::Scroll(
                    Scroll::new(delta, ScrollUnit::Lines)
                        .with_position(point(at))
                        .with_modifiers(modifiers)
                        .with_time(stamped),
                )),
                SdlEvent::Capture | SdlEvent::Wake | SdlEvent::Other => None,
            };
            if let Some(event) = translated {
                let is_input = event.time().is_some();
                input += u64::from(is_input);
                if let Some(m) = &mut timing
                    && is_input
                {
                    let counts = ev_gauge::alloc::thread_counts();
                    let start = Instant::now();
                    let demand_before = trace_on.then(|| script.handler().input_demand());
                    script.send(window, event);
                    let spent = start.elapsed();
                    m.input_dispatch.record(spent);
                    if let Some(before) = demand_before {
                        let demanded = script.handler().input_demand() != before;
                        if demanded {
                            trace_demand.record(input, start);
                        }
                        if let Backend::Worker(worker) = script.handler_mut().presenter_mut() {
                            worker.trace_input(input, demanded, start, spent);
                        }
                    }
                    super::metrics::Frontend::record_alloc(&mut m.input_alloc, counts);
                } else {
                    script.send(window, event);
                }
            }
        }
        wakes += u64::from(script.wake_pending());
        if let Backend::Worker(worker) = script.handler_mut().presenter_mut()
            && worker.live_tick()?
            && visible
            && let Some(w) = script.host_mut().window(window)
        {
            w.request_frame();
        }
        let due = visible
            && now >= next_frame
            && script
                .window(window)
                .is_some_and(ev_host::ScriptWindow::frame_requested);
        let available = can_build(script.handler().presenter());
        if due && !available {
            slot_gated_checks += 1;
        }
        let built = if due && available {
            // Direct presentation can block inline in the swap. Publish
            // any cursor already resolved by input before entering it.
            if matches!(script.handler().presenter(), Backend::Gl(_))
                && let Some(w) = script.window(window)
            {
                script.handler().presenter().set_cursor(w.cursor());
            }
            if let Some(m) = &mut timing {
                let counts = ev_gauge::alloc::thread_counts();
                let start = Instant::now();
                let cpu_begin = trace_cpu.then(ev_gauge::cpu::thread_cpu_time).flatten();
                let prior = if trace_on {
                    match script.handler().presenter() {
                        Backend::Worker(worker) => worker.hit_serials().1,
                        _ => 0,
                    }
                } else {
                    0
                };
                let built = script.frame_now(window);
                if built {
                    let cpu = cpu_begin
                        .and_then(|begin| ev_gauge::cpu::thread_cpu_time()?.checked_sub(begin));
                    // Both CPU reads are inside this matching wall span.
                    let spent = start.elapsed();
                    m.frame_callback.record(spent);
                    if trace_on
                        && let Backend::Worker(worker) = script.handler_mut().presenter_mut()
                    {
                        let serial = worker.hit_serials().1;
                        let admitted = if serial == prior { 0 } else { serial };
                        worker.trace_admission(
                            admitted,
                            start,
                            spent,
                            trace_demand.admitted(admitted),
                            cpu,
                        );
                    }
                    super::metrics::Frontend::record_alloc(&mut m.frame_alloc, counts);
                }
                built
            } else {
                script.frame_now(window)
            }
        } else {
            false
        };
        // Sync even when no frame slot is available, and pick up any
        // changes from layout after a frame callback returns.
        if let Some(w) = script.window(window) {
            script.handler().presenter().set_cursor(w.cursor());
        }
        if built {
            let host = script.host();
            let writes = host.clipboard_writes();
            if writes != copied {
                if selection_replay {
                    let expected = SELECTION_WORDS[copy_checks as usize % 2];
                    copy_mismatches += u32::from(
                        writes.wrapping_sub(copied) != 1
                            || host.clipboard.as_deref() != Some(expected),
                    );
                    copy_checks += 1;
                }
                copied = writes;
                // The fixture is an internal exact-text assertion, not a
                // desktop pasteboard test. Never overwrite the user's copy.
                if !selection_replay
                    && let Some(text) = &host.clipboard
                    && let Err(error) = script.handler().presenter().publish_copy(text)
                {
                    // Don't print source text (a real session can be private).
                    eprintln!("Linux clipboard copy failed: {error}");
                }
            }
            if terminal_busy
                && let Some(sample) = super::term_probe::sample(script.handler().app())
                && taken_at != Some(sample.taken)
            {
                taken_at = Some(sample.taken);
                adopted += 1;
                adopt.record(sample.taken.elapsed());
            }
            frames += 1;
            next_frame = next_demand(next_frame, now);
            if let Backend::Gl(direct) = script.handler_mut().presenter_mut()
                && let Some(error) = direct.live.as_mut().and_then(|live| live.error.take())
            {
                return Err(io::Error::other(error));
            }
        }
    }

    if terminal_busy {
        let before =
            term_start.ok_or_else(|| io::Error::other("terminal was not visible at start"))?;
        let after = super::term_probe::sample(script.handler().app())
            .ok_or_else(|| io::Error::other("terminal is no longer visible"))?;
        let publications = after.publications.saturating_sub(before.publications);
        if publications < 20 || adopted < 2 || after.built <= before.built {
            return Err(io::Error::other(
                "terminal replay did not publish and repaint a busy grid",
            ));
        }
        let built_lines = after.built - before.built;
        let shaped = after.shaped.saturating_sub(before.shaped);
        println!(
            "native terminal: publications={publications} adopted_distinct={adopted} grid={}x{} visible={} line_chunks_built={built_lines} glyph_clusters_shaped={shaped}",
            after.cols, after.rows, after.visible
        );
        adopt.report("terminal publication to end of foreground callback");
    }

    if let Some(replay) = replay {
        let offered = replay.finish()?;
        let final_row = feed_anchor(script);
        println!(
            "SDL replay synthetic: requested={replay_requested} enqueued={offered} received={replay_observed}; real layout first row {replay_initial:?} -> {final_row:?}"
        );
        if offered != replay_requested
            || replay_observed != replay_requested
            || final_row.is_none()
            || final_row >= replay_initial
        {
            return Err(io::Error::other(
                "SDL replay did not deliver all inputs or move the feed",
            ));
        }
    }

    let stats = match script.handler_mut().presenter_mut() {
        Backend::Gl(direct) => {
            direct.renderer.finish_pending().map_err(io::Error::other)?;
            direct.live.take().unwrap_or_default()
        }
        Backend::Worker(worker) => {
            worker.trace_pending(trace_demand);
            worker.finish_live()?
        }
        Backend::Cpu(_) => unreachable!(),
    };
    if let Some(observer) = &observer {
        observer.mark("replay-drained")?;
        observer.wait("observed", Duration::from_secs(3))?;
    }
    println!(
        "SDL live: events={events} inputs={input} wakes={wakes} waits={waits} callbacks={frames} slot-gated-checks={slot_gated_checks} swaps={} saturated={} longest_swap_us={}; not presentation timing",
        stats.swaps,
        stats.frames_saturated,
        stats.swap_max.as_micros()
    );
    if let (Some(ui), Some(gfx)) = (timing.as_ref(), stats.timing.as_ref()) {
        ui.report(gfx);
    }
    if let Some(selection) = selection {
        let queued = selection.finish()?;
        let rounds = super::replay::SELECTION_ROUNDS;
        println!(
            "SDL selection replay: queued={queued}/{} copy_checks={copy_checks}/{rounds} mismatches={copy_mismatches}; local fixture clipboard, not system clipboard",
            rounds * 6
        );
        if queued != rounds * 6 || copy_checks != rounds || copy_mismatches != 0 {
            return Err(io::Error::other(
                "selection replay did not copy all exact fixture words",
            ));
        }
    }
    Ok(())
}

fn selection_targets(script: &mut Script<Driver<Desk, Backend>>) -> io::Result<[(i32, i32); 2]> {
    let feed =
        script.handler_mut().app_mut().feed().ok_or_else(|| {
            io::Error::other("selection replay requires a visible synthetic feed")
        })?;
    let clip = feed.view().presented_clip();
    let surface = feed.view().surface();
    let target = |word: &str| {
        for row in surface.shown_rows() {
            let Some(chunk) = row.chunk else { continue };
            for text in chunk.texts() {
                let Some(src) = text.shaped.source() else {
                    continue;
                };
                if text.selection_start.is_none() {
                    continue;
                }
                for (start, _) in src.match_indices(word) {
                    let end = start + word.len();
                    let bytes = src.as_bytes();
                    let word_byte = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
                    if start
                        .checked_sub(1)
                        .and_then(|i| bytes.get(i))
                        .is_some_and(word_byte)
                        || bytes.get(end).is_some_and(word_byte)
                    {
                        continue;
                    }
                    // offsets here are within the short synthetic feed fixture.
                    #[allow(clippy::cast_possible_truncation)]
                    let offset = (start + 1) as u32;
                    let caret =
                        text.lines
                            .caret(&text.shaped, offset, ev_draw::text::Affinity::Downstream);
                    let point = Point::new(
                        row.rect.x + text.origin.x + caret.x + 1.0,
                        row.rect.y + text.origin.y + caret.y + caret.h * 0.5,
                    );
                    if clip.contains(point) && row.rect.contains(point) {
                        // the clipped point is rounded to SDL pixel coordinates.
                        #[allow(clippy::cast_possible_truncation)]
                        let pixel = (point.x.round() as i32, point.y.round() as i32);
                        return Some(pixel);
                    }
                }
            }
        }
        None
    };
    let [Some(first), Some(second)] = SELECTION_WORDS.map(target) else {
        return Err(io::Error::other(
            "expected both selectable fixture words in the visible feed",
        ));
    };
    Ok([first, second])
}

fn feed_anchor(script: &mut Script<Driver<Desk, Backend>>) -> Option<usize> {
    Some(
        script
            .handler_mut()
            .app_mut()
            .feed()?
            .view()
            .layout()?
            .rows_in_view
            .start,
    )
}

fn can_build(backend: &Backend) -> bool {
    match backend {
        Backend::Worker(worker) => worker.can_admit_live_frame(),
        _ => true,
    }
}

fn configure(
    script: &mut Script<Driver<Desk, Backend>>,
    window: WindowId,
    size: SdlSize,
    repair: bool,
) -> io::Result<()> {
    let Backend::Worker(gfx) = script.handler_mut().presenter_mut() else {
        return Ok(()); // synchronous reference window remains fixed size
    };
    if size.logical != size.pixels {
        return Err(io::Error::other("this X11 trial only supports 1x scale"));
    }
    let (w, h) = size.pixels;
    if w <= 0 || h <= 0 {
        gfx.native_configure(None)?;
        return Ok(());
    }
    let resized = gfx.native_configure(Some(size.pixels))?;
    if resized {
        script.send(
            window,
            Event::Resized {
                size: point(size.logical),
                scale: 1.0,
            },
        );
    } else if repair && let Some(w) = script.host_mut().window(window) {
        w.request_frame();
    }
    Ok(())
}

#[allow(clippy::cast_precision_loss)] // SDL pixel positions only span the window.
fn point(at: (i32, i32)) -> (f32, f32) {
    (at.0 as f32, at.1 as f32)
}

fn window_input(event: SdlEvent, diagnostic: bool) -> SdlEvent {
    match event {
        SdlEvent::Key {
            symbol: 27,
            down: true,
            ..
        } if diagnostic => SdlEvent::Close,
        SdlEvent::Key { symbol: 27, .. } if diagnostic => SdlEvent::Other,
        event => event,
    }
}

// Physical/layout-independent editing subset. Printable keys are left
// entirely to SDL_TEXTINPUT, never inferred or inserted twice here.
// SDL2 keycodes > ASCII set the scancode mask on USB usage values.
fn edit_key(symbol: i32) -> Option<(Key, u16)> {
    const SC: i32 = 1 << 30;
    let special = match symbol {
        8 => (Key::Backspace, code::BACKSPACE),
        9 => (Key::Tab, code::TAB),
        13 => (Key::Enter, code::RETURN),
        27 => (Key::Escape, code::ESCAPE),
        127 => (Key::Delete, code::FORWARD_DELETE),
        _ if symbol & SC != 0 => match symbol & !SC {
            74 => (Key::Home, code::HOME),
            75 => (Key::PageUp, code::PAGE_UP),
            77 => (Key::End, code::END),
            78 => (Key::PageDown, code::PAGE_DOWN),
            79 => (Key::Right, code::ARROW_RIGHT),
            80 => (Key::Left, code::ARROW_LEFT),
            81 => (Key::Down, code::ARROW_DOWN),
            82 => (Key::Up, code::ARROW_UP),
            88 => (Key::Enter, code::KEYPAD_ENTER),
            _ => return None,
        },
        _ => return None,
    };
    // Keycode never receives printable input in this subset.
    Some(special)
}

fn terminal_shortcut(symbol: i32, scancode: i32, modifiers: u16) -> Option<(Key, u16)> {
    const SDL_SCANCODE_GRAVE: i32 = 53;
    const KMOD_MODE: u16 = 0x4000;
    let physical_grave = scancode == SDL_SCANCODE_GRAVE;
    if (!physical_grave && symbol != i32::from(b'`'))
        || modifiers & KMOD_MODE != 0
        || sdl_modifiers(modifiers) != Modifiers::CTRL
    {
        return None;
    }
    // Desk tries the layout character first, then the physical key.
    let code = if physical_grave {
        code::BACKQUOTE
    } else {
        code::UNKNOWN
    };
    let key = char::from_u32(symbol.cast_unsigned())
        .filter(|c| !c.is_control())
        .map_or(Key::Other(code), Key::char);
    Some((key, code))
}

fn copy_symbol(symbol: i32, modifiers: Modifiers) -> bool {
    matches!(symbol, 67 | 99)
        && (modifiers == Modifiers::META
            || modifiers == Modifiers::CTRL
            || modifiers == Modifiers::CTRL | Modifiers::SHIFT)
}

fn copy_key(symbol: i32, modifiers: Modifiers, normal_copy: bool) -> Option<(Key, u16, Modifiers)> {
    if !copy_symbol(symbol, modifiers) {
        return None;
    }
    let modifiers = if modifiers == Modifiers::CTRL && !normal_copy {
        // Keep the terminal interrupt, even when its grid has a selection.
        Modifiers::CTRL
    } else {
        Modifiers::META
    };
    Some((Key::char('c'), code::C, modifiers))
}

fn sdl_modifiers(bits: u16) -> Modifiers {
    let mut modifiers = Modifiers::NONE;
    for (mask, flag) in [
        (0x0003, Modifiers::SHIFT),
        (0x00c0, Modifiers::CTRL),
        (0x0300, Modifiers::ALT),
        (0x0c00, Modifiers::META),
    ] {
        if bits & mask != 0 {
            modifiers |= flag;
        }
    }
    modifiers
}

#[cfg(test)]
mod tests {
    use super::{
        DEMAND_INTERVAL, Key, Modifiers, SdlEvent, StartFence, code, copy_key, edit_key,
        next_demand, window_input,
    };

    #[test]
    fn preview_delivers_both_escape_edges_and_diagnostics_quit_on_press() {
        for down in [true, false] {
            let escape = SdlEvent::Key {
                symbol: 27,
                scancode: 41,
                down,
                modifiers: 0,
                repeat: false,
            };
            let SdlEvent::Key {
                down: forwarded,
                symbol,
                ..
            } = window_input(escape, false)
            else {
                panic!("preview must deliver Escape to Desk");
            };
            assert_eq!(forwarded, down);
            assert_eq!(edit_key(symbol), Some((Key::Escape, code::ESCAPE)));
            let routed = window_input(escape, true);
            assert!(matches!(
                (down, routed),
                (true, SdlEvent::Close) | (false, SdlEvent::Other)
            ));
        }
        for diagnostic in [false, true] {
            assert!(matches!(
                window_input(SdlEvent::Close, diagnostic),
                SdlEvent::Close
            ));
        }
    }

    #[test]
    fn desktop_copy_preserves_terminal_interrupt_and_plain_text_events() {
        let c = i32::from(b'c');
        assert_eq!(
            copy_key(c, Modifiers::CTRL, true).unwrap().2,
            Modifiers::META
        );
        assert_eq!(
            copy_key(c, Modifiers::CTRL, false).unwrap().2,
            Modifiers::CTRL
        );
        assert_eq!(
            copy_key(c, Modifiers::CTRL | Modifiers::SHIFT, false)
                .unwrap()
                .2,
            Modifiers::META
        );
        assert!(copy_key(c, Modifiers::NONE, true).is_none());
        assert!(copy_key(c, Modifiers::ALT, true).is_none());
    }

    #[test]
    fn terminal_shortcut_matches_layout_or_physical_grave_without_consuming_text() {
        use ev_desk::keys::{Action, Keys};
        use ev_desk::shortcuts::Focus;
        use ev_host::{KeyEvent, KeyState};

        let keys = Keys::defaults();
        let ctrl = 0x0040;
        for (symbol, scan, hardware) in [
            ('`', 53, code::BACKQUOTE),
            ('§', 53, code::BACKQUOTE),
            ('`', 46, code::UNKNOWN),
        ] {
            let (key, code) = super::terminal_shortcut(symbol as i32, scan, ctrl).unwrap();
            assert_eq!((key, code), (Key::char(symbol), hardware));
            let press = KeyEvent::new(KeyState::Down, key)
                .with_code(code)
                .with_modifiers(Modifiers::CTRL);
            assert_eq!(
                keys.action(&press, Focus::default()),
                Some(Action::OpenTerminal)
            );
        }
        let grave = i32::from(b'`');
        // plain, Shift, Ctrl+Alt, and SDL's AltGr mode.
        for modifiers in [0, 0x0001, ctrl | 0x0100, ctrl | 0x4000] {
            assert!(super::terminal_shortcut(grave, 53, modifiers).is_none());
        }
        assert!(super::terminal_shortcut(i32::from(b'c'), 6, ctrl).is_none());
    }
    use std::time::{Duration, Instant};

    #[test]
    fn late_demand_does_not_shift_phase_or_replay_missed_slots() {
        let start = Instant::now();
        let one = next_demand(start, start);
        assert_eq!(one, start + DEMAND_INTERVAL);
        let late = one + Duration::from_millis(1);
        let two = next_demand(one, late);
        assert_eq!(two, start + 2 * DEMAND_INTERVAL);
        let after_idle = start + 10_000 * DEMAND_INTERVAL + Duration::from_millis(3);
        assert_eq!(
            next_demand(two, after_idle),
            start + 10_001 * DEMAND_INTERVAL
        );
        assert_eq!(next_demand(two, two), start + 3 * DEMAND_INTERVAL);
    }

    #[test]
    fn refused_press_cannot_replay_after_swap() {
        let mut fence = StartFence([false; 256]);
        assert!(!fence.allow(1, true, false));
        assert!(fence.allow(3, true, true));
        assert!(!fence.allow(1, false, true));
        assert!(fence.allow(3, false, false));
        assert!(fence.allow(1, true, true));
        assert!(fence.allow(1, false, true));
    }
}
