//! input's clock grace is distinct from redundant presentation.

use std::time::Duration;

/// How long a window keeps its clock after it last drew a changed scene:
/// updates that stream in between refreshes keep one clock, as input
/// does, and a quiet window stops it soon after.
pub(super) const DRAW_GRACE: Duration = Duration::from_millis(250);

pub(super) struct InputFrames {
    pub keep_clock_running: bool,
    pub present: bool,
}

impl InputFrames {
    /// What recent input asks of a refresh. With `reduced_power`, as in
    /// Low Power Mode, unchanged scenes are not presented again to hold a
    /// variable-rate display's rate up: it may drop, as the system wants.
    pub fn new(active: bool, steady_refresh: bool, age: Duration, reduced_power: bool) -> Self {
        let recent = age < Duration::from_secs(1);
        Self {
            // restarting the display link between wheel events loses frame
            // cadence, and macOS scrolls windows without focus too.
            keep_clock_running: recent,
            present: active && recent && !steady_refresh && !reduced_power,
        }
    }
}

/// Which refreshes present a frame only to advance glyph fades: every
/// one, or with reduced power every other one, as the fades are polish.
#[derive(Default)]
pub(super) struct FadeCadence {
    skipped: bool,
}

impl FadeCadence {
    pub fn present(&mut self, fading: bool, reduced_power: bool) -> bool {
        if !fading {
            return false;
        }
        if !reduced_power {
            return true;
        }
        self.skipped = !self.skipped;
        !self.skipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_refresh_keeps_input_clock_without_representing() {
        let demand = InputFrames::new(true, true, Duration::from_millis(500), false);
        assert!(demand.keep_clock_running);
        assert!(!demand.present);
    }

    #[test]
    fn variable_refresh_repeats_presentations_during_input() {
        let demand = InputFrames::new(true, false, Duration::from_millis(500), false);
        assert!(demand.keep_clock_running);
        assert!(demand.present);
    }

    #[test]
    fn reduced_power_keeps_the_clock_but_presents_nothing_unchanged() {
        let demand = InputFrames::new(true, false, Duration::from_millis(500), true);
        assert!(demand.keep_clock_running, "scrolling keeps its cadence");
        assert!(!demand.present);
    }

    #[test]
    fn reduced_power_presents_fades_every_other_refresh() {
        let mut cadence = FadeCadence::default();
        let full: Vec<_> = (0..4).map(|_| cadence.present(true, false)).collect();
        assert_eq!(full, [true; 4]);
        let reduced: Vec<_> = (0..4).map(|_| cadence.present(true, true)).collect();
        assert_eq!(reduced.iter().filter(|p| **p).count(), 2);
        assert!(!cadence.present(false, true), "no fade, no present");
    }

    #[test]
    fn input_grace_expires_and_inactive_windows_keep_only_the_clock() {
        for steady in [false, true] {
            for active in [false, true] {
                for age in [Duration::from_secs(1), Duration::from_secs(2)] {
                    let demand = InputFrames::new(active, steady, age, false);
                    assert!(!demand.keep_clock_running);
                    assert!(!demand.present);
                }
            }
            let demand = InputFrames::new(false, steady, Duration::ZERO, false);
            assert!(demand.keep_clock_running);
            assert!(!demand.present);
        }
    }
}

#[cfg(test)]
mod clock_tests {
    use crate::{
        self as ev_gui, Context, IntoElement, Render, ScrollWheelEvent, Styled as _,
        TestAppContext, VisualTestContext, Window, div, point, px,
    };
    use std::time::{Duration, Instant};

    struct Feed;

    impl Render for Feed {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    /// Wheel events at 120 Hz over a 60 Hz display, as a trackpad sends.
    fn scroll(cx: &mut VisualTestContext) {
        for event in 0..120 {
            cx.simulate_event(ScrollWheelEvent {
                position: point(px(10.), px(10.)),
                ..Default::default()
            });
            if event % 2 == 1 {
                cx.simulate_vsync();
            }
        }
    }

    #[ev_gui::test]
    fn a_scroll_keeps_one_clock_in_an_active_window(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Feed);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(cx.update(|window, _| window.is_window_active()));
        scroll(cx);
        assert_eq!(cx.frame_clock_starts(), 0);
    }

    /// macOS scrolls the window under the pointer whether or not it has
    /// focus, so a reader scrolls ev beside the window they type in.
    #[ev_gui::test]
    fn a_scroll_keeps_one_clock_in_an_inactive_window(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Feed);
        assert!(!cx.update(|window, _| window.is_window_active()));
        scroll(cx);
        assert_eq!(cx.frame_clock_starts(), 0);
    }

    #[ev_gui::test]
    fn the_clock_stops_once_input_is_old(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Feed);
        scroll(cx);
        cx.update(|window, _| {
            let old = Instant::now() - Duration::from_secs(1);
            window.last_input_timestamp.set(old);
            window.last_draw_timestamp.set(old);
        });
        assert!(cx.simulate_vsync(), "the clock ran until now");
        assert!(!cx.simulate_vsync(), "an idle window stopped its clock");
        cx.simulate_event(ScrollWheelEvent::default());
        assert_eq!(cx.frame_clock_starts(), 1, "input started it again");
    }
}

#[cfg(test)]
mod draw_clock_tests {
    use crate::{
        self as ev_gui, Context, IntoElement, Render, Styled as _, TestAppContext, Window, div,
    };
    use std::time::{Duration, Instant};

    struct Feed;

    impl Render for Feed {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    /// A streamed answer changes the window every other refresh with no
    /// input: restarting the clock between its updates would show each
    /// one a refresh late.
    #[ev_gui::test]
    fn a_stream_of_updates_keeps_one_clock(cx: &mut TestAppContext) {
        let (feed, cx) = cx.add_window_view(|_, _| Feed);
        cx.update(|window, _| {
            let old = Instant::now() - Duration::from_secs(2);
            window.last_input_timestamp.set(old);
        });
        feed.update(cx, |_, cx| cx.notify());
        while cx.simulate_vsync() {}
        let before = cx.frame_clock_starts();
        for _ in 0..60 {
            feed.update(cx, |_, cx| cx.notify());
            cx.simulate_vsync();
            cx.simulate_vsync();
        }
        assert_eq!(
            cx.frame_clock_starts() - before,
            1,
            "one start for the stream"
        );
    }

    #[ev_gui::test]
    fn the_clock_stops_once_drawing_is_old(cx: &mut TestAppContext) {
        let (feed, cx) = cx.add_window_view(|_, _| Feed);
        let old = Instant::now() - Duration::from_secs(2);
        cx.update(|window, _| window.last_input_timestamp.set(old));
        feed.update(cx, |_, cx| cx.notify());
        assert!(cx.simulate_vsync(), "the update drew");
        cx.update(|window, _| window.last_draw_timestamp.set(old));
        assert!(cx.simulate_vsync(), "the clock ran until now");
        assert!(!cx.simulate_vsync(), "a quiet window stopped its clock");
    }
}
