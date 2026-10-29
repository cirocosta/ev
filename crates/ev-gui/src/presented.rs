//! What the display reports about each frame presented: when it reached
//! the screen, or that the system dropped it.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The display's report on one presented frame.
#[derive(Clone, Copy, Debug)]
pub struct Presented {
    /// Seconds from committing the frame to the GPU until it reached the
    /// screen; none when the system dropped it instead.
    pub latency: Option<f64>,
}

static OBSERVER: OnceLock<fn(Presented)> = OnceLock::new();

/// Has the renderer report every frame it presents to `observer`, which
/// may run on any thread. Only the first observer counts. Until one is
/// set, frames ask the display for nothing.
pub fn observe_presents(observer: fn(Presented)) {
    let _ = OBSERVER.set(observer);
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn present_observer() -> Option<fn(Presented)> {
    OBSERVER.get().copied()
}

/// One bracketed mapping from Core Animation seconds to the process clock.
#[derive(Clone, Copy, Debug)]
pub struct PresentationClock {
    /// Core Animation clock sampled between the two process clock reads.
    pub media_time: f64,
    /// Midpoint of the process clock reads.
    pub at: Instant,
    /// Full bracket width: a conservative mapping uncertainty, not clock drift.
    pub uncertainty: Duration,
}

impl PresentationClock {
    /// Maps a positive, finite presentation time without assuming equal epochs.
    /// Zero means unavailable; invalid or unrepresentable times return none.
    pub fn instant(self, media_time: f64) -> Option<Instant> {
        if !media_time.is_finite()
            || media_time <= 0.
            || !self.media_time.is_finite()
            || self.media_time <= 0.
        {
            return None;
        }
        let delta = media_time - self.media_time;
        let duration = Duration::try_from_secs_f64(delta.abs()).ok()?;
        if delta >= 0. {
            self.at.checked_add(duration)
        } else {
            self.at.checked_sub(duration)
        }
    }
}

/// A fixed-size detailed report; observers may run on any thread.
#[derive(Clone, Copy, Debug)]
pub struct Presentation {
    /// Monotonic renderer lifetime id, not a reusable native pointer.
    pub renderer: u64,
    /// Submission order within this renderer, starting at one.
    pub sequence: u64,
    /// Original pre-commit or callback time, never a drain timestamp.
    pub at: Instant,
    /// Submission and callback are separate so missing tails stay observable.
    pub event: PresentationEvent,
}

/// The two observations for a drawable; neither measures GPU execution time.
#[derive(Clone, Copy, Debug)]
pub enum PresentationEvent {
    /// Just before handler registration and command buffer commit.
    Submitted,
    /// The native callback, including its unmodified presentation time.
    Callback {
        /// Raw Core Animation seconds; zero is unavailable, not a visible hitch.
        presented_time: f64,
        /// The single process-wide clock calibration.
        clock: PresentationClock,
    },
}

static DETAIL_OBSERVER: OnceLock<fn(Presentation)> = OnceLock::new();

/// Enables optional submission/callback detail. Only the first observer counts.
/// The observer must bound its storage and must not perform formatting or I/O.
pub fn observe_presentations(observer: fn(Presentation)) {
    let _ = DETAIL_OBSERVER.set(observer);
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn presentation_observer() -> Option<fn(Presentation)> {
    DETAIL_OBSERVER.get().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presentation_clock_maps_both_sides_and_rejects_unavailable_or_invalid() {
        let at = Instant::now();
        let clock = PresentationClock {
            media_time: 100.,
            at,
            uncertainty: Duration::from_micros(2),
        };
        assert_eq!(
            clock.instant(100.25),
            at.checked_add(Duration::from_millis(250))
        );
        assert_eq!(
            clock.instant(99.75),
            at.checked_sub(Duration::from_millis(250))
        );
        for invalid in [
            0.,
            -0.,
            -1.,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
        ] {
            assert_eq!(clock.instant(invalid), None, "{invalid}");
        }
        assert_eq!(
            PresentationClock {
                media_time: f64::NAN,
                ..clock
            }
            .instant(1.),
            None
        );
    }
}
