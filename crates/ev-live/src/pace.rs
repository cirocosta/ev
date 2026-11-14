//! Rate limiting for publishes: at most one per interval while changes
//! keep arriving, at once when the source was quiet, and by a timer so
//! the newest state is never held back longer than the interval.

use std::pin::Pin;
use std::time::Duration;

use tokio::time::{Instant, Sleep};

/// The clock of one publisher. A task owns one and selects on
/// [`Pace::fired`] beside its input.
pub(crate) struct Pace {
    last: Instant,
    armed: bool,
    // parked far out until a publish is due.
    timer: Pin<Box<Sleep>>,
}

impl Pace {
    /// A pace whose last publish is now, as a replay's start is.
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            last: now,
            armed: false,
            timer: Box::pin(tokio::time::sleep_until(now + Duration::from_hours(8760))),
        }
    }

    /// Resolves when an armed timer is due, and disarms it. It never
    /// resolves while nothing is armed. Dropping it loses nothing.
    pub(crate) async fn fired(&mut self) {
        if self.armed {
            self.timer.as_mut().await;
            self.armed = false;
        } else {
            std::future::pending::<()>().await;
        }
    }

    /// Called when state changed at `now`. True when the caller should
    /// publish now (`urgent`, or `wait` since the last publish has
    /// passed); otherwise a timer is armed for the due time.
    pub(crate) fn changed(&mut self, now: Instant, wait: Duration, urgent: bool) -> bool {
        let due = self.last + wait;
        if urgent || now >= due {
            self.armed = false;
            true
        } else {
            if !self.armed {
                self.timer.as_mut().reset(due);
                self.armed = true;
            }
            false
        }
    }

    /// Records a publish at `now`.
    pub(crate) fn published(&mut self, now: Instant) {
        self.last = now;
        self.armed = false;
    }
}
