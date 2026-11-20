//! A fixed-size SDL window exercising actual Desk actions from real input.
//! This is a probe, not EV's supported Linux Host. Swap is a CPU API call,
//! not a compositor presentation event or a measured FPS.
use std::io;
use std::time::{Duration, Instant};

use ev_desk::app::Desk;
use ev_draw::linux_egl::{SdlEvent, SdlSize};
use ev_host::{Button, Event, Host, Pointer, PointerKind, Script, Scroll, ScrollUnit, WindowId};
use ev_ui::Driver;

use super::presenter::{Backend, LiveStats};

const DEMAND_INTERVAL: Duration = Duration::from_micros(8_333);

pub fn run(
    script: &mut Script<Driver<Desk, Backend>>,
    window: WindowId,
    span: Duration,
    capture: std::path::PathBuf,
) -> io::Result<()> {
    match script.handler_mut().presenter_mut() {
        Backend::Gl(direct) => {
            direct.measuring = false;
            direct.pipelined = true;
            direct.live = Some(LiveStats::default());
        }
        Backend::Worker(worker) => worker.start_live(),
        Backend::Cpu(_) => return Err(io::Error::other("native diagnostic needs GL")),
    }
    script.set_refresh_interval(DEMAND_INTERVAL);
    let mut last = Instant::now();
    let end = last + span;
    let mut next_frame = last;
    let mut visible = true;
    let mut events = 0u64;
    let mut input = 0u64;
    let mut wakes = 0u64;
    let mut frames = 0u64;
    let mut slot_gated_checks = 0u64;
    let mut waits = 0u64;
    let mut held = None;

    while last < end {
        let wants = visible
            && can_build(script.handler().presenter())
            && script.window(window).is_some_and(|w| w.frame_requested());
        let mut wake_at = end;
        if let Some(delay) = script.next_timer_delay() {
            wake_at = wake_at.min(last + delay);
        }
        if wants {
            wake_at = wake_at.min(next_frame);
        }
        let remaining = wake_at.saturating_duration_since(Instant::now());
        // Service one message then reevaluate deadlines, so a sustained
        // pointer burst cannot monopolize rendering or timers.
        let timeout = ((remaining.as_nanos().div_ceil(1_000_000)).min(300_000)) as i32;
        if timeout != 0 {
            waits += 1;
        }
        let event = script.handler().presenter().window_event(timeout)?;
        let now = Instant::now();
        script.advance(now - last);
        last = now;
        let stamped = script.host().now();
        if let Some(event) = event {
            events += 1;
            let translated = match event {
                SdlEvent::Close => break,
                SdlEvent::Capture => {
                    match script.handler_mut().presenter_mut() {
                        Backend::Gl(direct) => {
                            if let Some(live) = &mut direct.live {
                                live.capture = Some(capture.clone());
                            }
                        }
                        Backend::Worker(worker) => {
                            if let Some(live) = &mut worker.live {
                                live.capture = Some(capture.clone());
                                worker.request_capture();
                            }
                        }
                        Backend::Cpu(_) => unreachable!(),
                    }
                    if let Some(w) = script.host_mut().window(window) {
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
                SdlEvent::Motion(x, y) => {
                    let mut pointer =
                        Pointer::new(PointerKind::Moved, point((x, y))).with_time(stamped);
                    pointer.button = held;
                    Some(Event::Pointer(pointer))
                }
                SdlEvent::Button {
                    down,
                    button,
                    clicks,
                    at,
                } => {
                    let button = match button {
                        1 => Button::Left,
                        3 => Button::Right,
                        n => Button::Other(n),
                    };
                    held = down.then_some(button);
                    let kind = if down {
                        PointerKind::Down
                    } else {
                        PointerKind::Up
                    };
                    Some(Event::Pointer(
                        Pointer::new(kind, point(at))
                            .with_button(button)
                            .with_clicks(clicks)
                            .with_time(stamped),
                    ))
                }
                SdlEvent::Wheel { delta, at } => Some(Event::Scroll(
                    Scroll::new(delta, ScrollUnit::Lines)
                        .with_position(point(at))
                        .with_time(stamped),
                )),
                SdlEvent::Wake | SdlEvent::Other => None,
            };
            if let Some(event) = translated {
                input += u64::from(event.time().is_some());
                script.send(window, event);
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
            && script.window(window).is_some_and(|w| w.frame_requested());
        let available = can_build(script.handler().presenter());
        if due && !available {
            slot_gated_checks += 1;
        }
        if due && available && script.frame_now(window) {
            frames += 1;
            next_frame = now + DEMAND_INTERVAL;
            if let Backend::Gl(direct) = script.handler_mut().presenter_mut()
                && let Some(error) = direct.live.as_mut().and_then(|live| live.error.take())
            {
                return Err(io::Error::other(error));
            }
        }
    }

    let stats = match script.handler_mut().presenter_mut() {
        Backend::Gl(direct) => {
            direct.renderer.finish_pending().map_err(io::Error::other)?;
            direct.live.take().unwrap_or_default()
        }
        Backend::Worker(worker) => {
            worker.reap()?;
            worker.live.take().unwrap_or_default()
        }
        Backend::Cpu(_) => unreachable!(),
    };
    println!(
        "SDL live: events={events} inputs={input} wakes={wakes} waits={waits} callbacks={frames} slot-gated-checks={slot_gated_checks} swaps={} saturated={} longest_swap_us={}; not presentation timing",
        stats.swaps,
        stats.frames_saturated,
        stats.swap_max.as_micros()
    );
    Ok(())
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
