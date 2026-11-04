//! The voice's level meter: a few thin bars for the microphone and a few
//! for the speaker, drawn over the window at the slot the message box
//! leaves for them, so that its frames redraw neither the transcript nor
//! the sidebar. It moves only while there is sound.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ev_gui::{
    Animation, Bounds, Context, IntoElement, ParentElement, Pixels, Render, Styled, Window, canvas,
    div, point, px, size,
};

use crate::theme;

/// The last levels the voice reported, from 0 to 1, and when.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Levels {
    pub mic: f32,
    pub out: f32,
    pub at: Option<Instant>,
}

/// How long a level holds before the meter counts it as gone.
const HOLD: Duration = Duration::from_millis(400);
/// The level that moves the meter.
const SOUND: f32 = 0.15;

impl Levels {
    /// Whether there is sound to show at `now`.
    pub fn loud(&self, now: Instant) -> bool {
        self.at
            .is_some_and(|at| now.duration_since(at) < HOLD && self.mic.max(self.out) >= SOUND)
    }

    /// The levels at `now`, falling off once they are old.
    fn at(&self, now: Instant) -> (f32, f32) {
        let Some(at) = self.at else { return (0., 0.) };
        let age = now.duration_since(at).as_secs_f32();
        let fall = (1. - age / HOLD.as_secs_f32()).clamp(0., 1.);
        (self.mic * fall, self.out * fall)
    }
}

/// Where the message box left room for the meter in the last frame that
/// drew it, `None` while no box shows a voice bar.
pub type Slot = Rc<Cell<Option<Bounds<Pixels>>>>;

/// The size of the meter's slot.
pub const WIDTH: f32 = 38.;
pub const HEIGHT: f32 = 16.;
const BAR: f32 = 2.5;
const GAP: f32 = 2.;
const GROUPS: f32 = 6.;
/// The width of one group of bars.
const GROUP: f32 = 4. * BAR + 3. * GAP;
/// How much of the level each bar shows, so the group reads as a voice.
const SHAPE: [f32; 4] = [0.6, 1.0, 0.85, 0.5];

/// An empty box of the meter's size that records where it is drawn.
pub fn slot(slot: &Slot) -> impl IntoElement + use<> {
    slot_of(slot, WIDTH)
}

/// The slot of the microphone's group alone, for dictation.
pub fn mic_slot(slot: &Slot) -> impl IntoElement + use<> {
    slot_of(slot, GROUP)
}

fn slot_of(slot: &Slot, width: f32) -> impl IntoElement + use<> {
    let slot = slot.clone();
    div()
        .w(px(width))
        .h(px(HEIGHT))
        .flex_none()
        .child(canvas(move |bounds, _, _| slot.set(Some(bounds)), |_, (), _, _| {}).size_full())
}

pub struct Meter {
    levels: Rc<Cell<Levels>>,
    pub slot: Slot,
    /// Whether the window shows the session the voice is on, which the
    /// root sets as it draws.
    pub visible: Rc<Cell<bool>>,
    /// Whether it draws the microphone alone, as dictation does, which
    /// the root sets as it draws.
    pub single: Rc<Cell<bool>>,
    animating: bool,
    muted: Rc<Cell<bool>>,
    start: Instant,
    /// How many times it drew, for tests and perf cases.
    pub frames: usize,
}

impl Meter {
    pub fn new(levels: Rc<Cell<Levels>>) -> Self {
        Self {
            levels,
            slot: Rc::new(Cell::new(None)),
            visible: Rc::new(Cell::new(false)),
            single: Rc::new(Cell::new(false)),
            animating: false,
            muted: Rc::new(Cell::new(false)),
            start: Instant::now(),
            frames: 0,
        }
    }

    /// Whether the last frame asked for another.
    pub fn animating(&self) -> bool {
        self.animating
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted.set(muted);
    }
}

impl Render for Meter {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let _trace = crate::perf::span(c"meter");
        self.frames += 1;
        let shown = self.visible.get() && self.slot.get().is_some();
        self.animating = shown && self.levels.get().loud(Instant::now());
        let (levels, slot, muted, start) = (
            self.levels.clone(),
            self.slot.clone(),
            self.muted.clone(),
            self.start,
        );
        let single = self.single.get();
        let bars = canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                let Some(bounds) = slot.get().filter(|_| shown) else {
                    return;
                };
                let now = Instant::now();
                let (mic, out) = levels.get().at(now);
                let t = now.duration_since(start).as_secs_f32();
                let mic_color = if muted.get() {
                    theme::fade(theme::faint(), 0.5)
                } else {
                    theme::muted()
                };
                let left = bounds.origin.x;
                paint_group(window, bounds, left, mic, t, mic_color);
                if single {
                    return;
                }
                paint_group(
                    window,
                    bounds,
                    left + px(GROUP + GROUPS),
                    out,
                    t + 1.3,
                    theme::accent(),
                );
            },
        )
        .size_full();
        let layer = div().absolute().inset_0().child(bars);
        if self.animating {
            crate::perf::animate(
                layer,
                "voice-meter",
                Animation::new(Duration::from_secs(1)).repeat(),
                |layer, _| layer,
            )
            .into_any_element()
        } else {
            layer.into_any_element()
        }
    }
}

/// One group of bars at `left`, as tall as `level` and moving a little
/// with time, so steady sound still reads as live.
fn paint_group(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    left: Pixels,
    level: f32,
    time: f32,
    color: ev_gui::Rgba,
) {
    let full = bounds.size.height;
    let mut bar = 0.;
    for shape in SHAPE {
        let wobble = 0.8 + 0.2 * (time * (7. + bar * 2.3)).sin();
        let share = (level * shape * wobble).clamp(0., 1.);
        let height = px(BAR) + (full - px(BAR)) * share;
        let at = point(
            left + px(bar * (BAR + GAP)),
            bounds.origin.y + (full - height) / 2.,
        );
        bar += 1.;
        window.paint_quad(
            ev_gui::fill(Bounds::new(at, size(px(BAR), height)), color).corner_radii(px(BAR / 2.)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_count_while_fresh_and_loud() {
        let now = Instant::now();
        let quiet = Levels {
            mic: 0.1,
            out: 0.0,
            at: Some(now),
        };
        assert!(!quiet.loud(now));
        let loud = Levels { mic: 0.4, ..quiet };
        assert!(loud.loud(now));
        assert!(!loud.loud(now + HOLD));
        assert_eq!(loud.at(now + HOLD), (0., 0.));
        assert!(!Levels::default().loud(now));
    }
}
