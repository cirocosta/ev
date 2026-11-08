//! The waveform capsule: a latest-value mailbox every audio and lifecycle
//! signal goes through, and the `AppKit` panel that draws it.
//!
//! Everything in this file is portable. One slot holds the newest state, at
//! most one delivery is queued, and Core Animation interpolates between the
//! contours, so a busy main thread delays new peaks instead of freezing them.
use crate::{log, status::Status};
use ev_voice::dictate::{Update, Waveform};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
mod native;

#[cfg(target_os = "macos")]
pub use native::{install, preview};

const BINS: usize = 32;
/// A session may only advance; delayed typing-worker statuses cannot reopen it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Starting,
    Listening,
    Finishing,
    // Capture completed, but the coordinator may still reject the final text.
    Completed,
    Error,
    // Explicit cancellation (or fully handled completion) is terminal.
    Idle,
}

struct Pending {
    state: State,
    revision: u64,
    waveform: Option<Waveform>,
    generation: u64,
    scheduled: bool,
    /// When the queued delivery was asked for, for `EV_DICTATION_DEBUG`.
    queued: Option<Instant>,
}

impl Pending {
    const fn new() -> Self {
        Self {
            state: State::Idle,
            revision: 0,
            waveform: None,
            generation: 0,
            scheduled: false,
            queued: None,
        }
    }

    fn status(&mut self, generation: u64, state: State) {
        if generation < self.generation
            || (generation == self.generation && generation != 0 && state <= self.state)
        {
            return;
        }
        self.generation = generation;
        self.state = state;
        self.refresh();
    }

    fn refresh(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.waveform = None;
    }

    fn session_update(&mut self, generation: u64, update: &Update) {
        let state = match update {
            Update::Ready => State::Listening,
            Update::Finishing => State::Finishing,
            Update::Error(_) => State::Error,
            Update::Stopped if self.state != State::Error => State::Completed,
            _ => return,
        };
        self.status(generation, state);
    }

    fn waveform(&mut self, generation: u64, waveform: Waveform) {
        if self.state == State::Listening && generation == self.generation {
            self.waveform = Some(waveform);
        }
    }

    fn expire(&mut self, revision: u64) {
        if self.state == State::Error && self.revision == revision {
            self.status(self.generation, State::Idle);
        }
    }
}

/// What one queued delivery renders.
#[derive(Clone, Copy)]
struct Snapshot {
    state: State,
    revision: u64,
    waveform: Option<Waveform>,
}

static PENDING: Mutex<Pending> = Mutex::new(Pending::new());

pub fn show(generation: u64, status: &Status) {
    let state = match status {
        Status::Idle => State::Idle,
        Status::Starting => State::Starting,
        Status::Listening => State::Listening,
        Status::Transcribing => State::Finishing,
        Status::Error(_) => State::Error,
    };
    publish(|pending| pending.status(generation, state));
}

/// Lifecycle signals take the same direct path as audio, independent of typing.
pub fn session_update(generation: u64, update: &Update) {
    if matches!(
        update,
        Update::Ready | Update::Finishing | Update::Error(_) | Update::Stopped
    ) {
        publish(|pending| pending.session_update(generation, update));
    }
}

pub fn waveform(generation: u64, waveform: Waveform) {
    publish(|pending| pending.waveform(generation, waveform));
}

/// One latest-value slot and at most one queued delivery, even if `AppKit` is busy.
fn publish(change: impl FnOnce(&mut Pending)) {
    let mut pending = PENDING.lock().expect("overlay mailbox");
    change(&mut pending);
    if pending.scheduled {
        return;
    }
    pending.scheduled = true;
    pending.queued = Some(Instant::now());
    drop(pending);
    deliver();
}

/// Renders the queued slot on the main thread and clears it.
#[cfg(target_os = "macos")]
fn deliver() {
    dispatch2::DispatchQueue::main().exec_async(|| native::render(take()));
}

/// No panel to draw off macOS; settling the slot keeps one delivery queued.
#[cfg(not(target_os = "macos"))]
fn deliver() {
    take();
}

fn take() -> Snapshot {
    let mut pending = PENDING.lock().expect("overlay mailbox");
    pending.scheduled = false;
    if let Some(queued) = pending.queued.take()
        && log::debug_enabled()
    {
        log::write(&format!(
            "publish to render {}us",
            queued.elapsed().as_micros()
        ));
    }
    Snapshot {
        state: pending.state,
        revision: pending.revision,
        waveform: pending.waveform.take(),
    }
}

/// The capsule size and the gap above the Dock, shared with the native panel.
const WIDTH: f64 = 84.0;
const HEIGHT: f64 = 32.0;
const GAP: f64 = 16.0;
/// Where the contour starts and how wide it is inside the capsule.
const LEFT: f64 = 18.0;
const SPAN: f64 = 48.0;
/// How long one interpolated contour lasts before the wave settles.
const ANIMATION: Duration = Duration::from_millis(180);
/// How long an error stays visible before it hides itself.
const ERROR_NOTICE: Duration = Duration::from_secs(3);

fn amplitude(peak: f32) -> f64 {
    if !peak.is_finite() {
        return 0.0;
    }
    // A fixed visual gain preserves the actual relative peaks. No automatic
    // gain control or averaging window that could hide the start of a word.
    f64::from(((peak - 0.005).max(0.0) / 0.395).min(1.0).sqrt()) * 7.7
}

fn trace(peaks: &Waveform) -> [f64; BINS] {
    let heights = peaks.map(amplitude);
    // A three-bin spatial filter softens corners without temporal averaging.
    let smooth: [f64; BINS] = std::array::from_fn(|i| {
        (heights[i.saturating_sub(1)] + 2.0 * heights[i] + heights[(i + 1).min(BINS - 1)]) / 4.0
    });
    // 32 bins divide exactly in f64, so this average carries no rounding.
    #[allow(clippy::cast_precision_loss)]
    let center = smooth.iter().sum::<f64>() / BINS as f64;
    smooth.map(|height| height - center)
}

/// The capsule centreline; the contour is drawn around it.
fn centerline() -> f64 {
    HEIGHT / 2.0
}

/// The x of one contour bin.
fn x_of(bin: u32) -> f64 {
    LEFT + f64::from(bin) * SPAN / 31.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_mapping_rejects_noise_and_invalid_input_and_is_bounded() {
        for input in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 0.0, 0.003] {
            assert_eq!(amplitude(input), 0.0);
        }
        assert!(amplitude(0.03) > 0.0);
        assert!(amplitude(0.03) < amplitude(0.1));
        assert_eq!(amplitude(1.0), 7.7);
        assert_eq!(amplitude(f32::MAX), 7.7);
    }

    #[test]
    fn levels_coalesce_and_transitions_discard_stale_audio() {
        let mut pending = Pending::new();
        pending.status(1, State::Listening);
        for value in 0_u16..100 {
            pending.waveform(1, [f32::from(value); BINS]);
        }
        assert_eq!(pending.waveform, Some([99.0; BINS]));
        pending.status(1, State::Finishing);
        pending.waveform(1, [1.0; BINS]);
        assert_eq!(pending.waveform, None);
        pending.status(1, State::Idle);
        pending.waveform(1, [1.0; BINS]);
        assert_eq!(pending.waveform, None);
        pending.status(1, State::Listening);
        assert_eq!(pending.waveform, None);
    }

    #[test]
    fn delayed_coordinator_status_cannot_regress_session_lifecycle() {
        let mut pending = Pending::new();
        pending.status(1, State::Starting);
        pending.status(1, State::Listening);
        pending.status(1, State::Finishing);
        pending.status(1, State::Listening);
        assert_eq!(pending.state, State::Finishing);
    }

    #[test]
    fn direct_session_lifecycle_does_not_wait_for_typing_and_remains_terminal() {
        let mut pending = Pending::new();
        pending.status(1, State::Starting);
        pending.session_update(1, &Update::Ready);
        assert_eq!(pending.state, State::Listening);
        // The coordinator has not drained its queue; the session signals stop.
        pending.session_update(1, &Update::Finishing);
        assert_eq!(pending.state, State::Finishing);
        pending.status(1, State::Listening);
        pending.waveform(1, [1.0; BINS]);
        assert_eq!(pending.state, State::Finishing);
        assert_eq!(pending.waveform, None);
        pending.session_update(1, &Update::Error("test".into()));
        pending.session_update(1, &Update::Stopped);
        assert_eq!(pending.state, State::Error);
        pending.status(2, State::Starting);
        pending.status(2, State::Idle); // cancel before ready
        pending.session_update(2, &Update::Ready);
        pending.session_update(1, &Update::Error("late".into()));
        assert_eq!(pending.state, State::Idle);
    }

    #[test]
    fn coordinator_error_after_completion_is_not_lost() {
        let mut pending = Pending::new();
        pending.status(1, State::Starting);
        pending.session_update(1, &Update::Ready);
        pending.session_update(1, &Update::Finishing);
        pending.session_update(1, &Update::Stopped);
        // The coordinator can discover focus loss while handling a queued Final
        // after the session has already stopped and hidden the listening state.
        pending.status(1, State::Error);
        assert_eq!(pending.state, State::Error);
    }

    #[test]
    fn stale_audio_cannot_animate_a_new_generation_or_error() {
        let mut pending = Pending::new();
        pending.status(2, State::Listening);
        pending.waveform(1, [1.0; BINS]);
        assert_eq!(pending.waveform, None);
        pending.status(1, State::Idle);
        assert_eq!(pending.state, State::Listening);
        pending.waveform(2, [0.5; BINS]);
        assert_eq!(pending.waveform, Some([0.5; BINS]));
        pending.status(2, State::Error);
        pending.waveform(2, [1.0; BINS]);
        assert_eq!(pending.waveform, None);
    }

    #[test]
    fn stale_error_timeout_cannot_hide_a_new_session_or_error() {
        let mut pending = Pending::new();
        pending.status(1, State::Error);
        let old = pending.revision;
        pending.status(2, State::Starting);
        pending.expire(old);
        assert_eq!(pending.state, State::Starting);
        pending.status(2, State::Error);
        pending.expire(old);
        assert_eq!(pending.state, State::Error);
        pending.expire(pending.revision);
        assert_eq!(pending.state, State::Idle);
    }

    #[test]
    fn trace_is_centered_and_preserves_a_new_peak_without_temporal_smoothing() {
        let mut peaks = [0.0; BINS];
        peaks[31] = 0.3;
        let points = trace(&peaks);
        assert!(
            points[31] > 0.0,
            "newest peak is visible in the same update"
        );
        assert!(points.iter().sum::<f64>().abs() < 1e-10);
        assert_eq!(trace(&[0.0; BINS]), [0.0; BINS]);
    }

    #[test]
    fn the_contour_is_centered_and_spans_the_same_width_as_dicta() {
        assert_eq!(centerline(), 16.0);
        assert_eq!(x_of(0), 18.0);
        assert_eq!(x_of(31), 66.0);
    }
}
