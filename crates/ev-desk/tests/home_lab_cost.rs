//! What a frame of the Home prototype costs with few and with many pills:
//! allocations and time on a frame with no edit, and on a paste. A
//! measurement, not a gate: run it in Release and read what it prints.
//!
//! ```sh
//! cargo test --release -p ev-desk --test home_lab_cost -- --ignored --nocapture
//! ```
//!
//! Its own target, as it installs a counting global allocator.

#[path = "desk/common/mod.rs"]
mod common;

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Instant;

use common::listed::{Listed, summary};
use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_desk::chrome::gallery::Section;
use ev_gauge::alloc::{Counting, thread_counts};
use ev_live::{Firehose, SessionKey};

#[global_allocator]
static ALLOC: Counting = Counting;

fn home() -> Rig {
    let source = Listed::new(
        vec![summary("fixture", None, 0)],
        &common::journal(&[("hi", "hello")]),
    );
    let mut setup = Setup::new(Arc::new(source));
    setup.gallery = Some(Section::Home);
    setup.open = vec![SessionKey::new("alpha", "fixture")];
    let firehose = Arc::new(Firehose::new(calm()));
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.resize(1200.0, 820.0);
    rig.pump();
    // into the message, right of its text: the caret at its end
    let plus = rig.rect_of("Add context").expect("the + of the chips");
    rig.click(plus.0 + 500.0, plus.1 + 44.0);
    rig
}

/// Allocations and microseconds per frame over `n` frames with no edit.
fn idle(rig: &mut Rig, n: u32) -> (f64, f64) {
    let before = thread_counts().0;
    let started = Instant::now();
    let mut frames = 0;
    for _ in 0..n {
        frames += rig.nudge().max(1);
    }
    let micros = started.elapsed().as_secs_f64() * 1e6;
    #[expect(
        clippy::cast_precision_loss,
        reason = "per-frame averages are reported as f64"
    )]
    let allocs = (thread_counts().0 - before) as f64;
    (allocs / f64::from(frames), micros / f64::from(frames))
}

/// One paste into a fresh draft of `pills` pills, settled: its
/// allocations, microseconds and frames. Each sample starts from the
/// same draft, so N stays what it says.
fn paste(pills: usize) -> (u64, f64, u32) {
    let mut rig = home();
    rig.type_text(&draft(pills));
    rig.pump();
    rig.send(ev_host::Event::Text(
        ev_host::TextEvent::Commit("@gh:paste/x ".into()),
        ev_host::Time::default(),
    ));
    let before = thread_counts().0;
    let started = Instant::now();
    let frames = rig.pump();
    let micros = started.elapsed().as_secs_f64() * 1e6;
    (thread_counts().0 - before, micros, frames)
}

fn draft(pills: usize) -> String {
    let mut draft = String::new();
    for i in 0..pills {
        let _ = write!(draft, "look at @gh:owner{i}/repo{i} and then ");
    }
    draft
}

#[test]
#[ignore = "a measurement; run it in Release with --nocapture"]
fn frames_with_few_and_many_pills() {
    for pills in [1, 100] {
        let mut rig = home();
        rig.type_text(&draft(pills));
        rig.pump();
        let (idle_allocs, idle_us) = idle(&mut rig, 200);
        let mut samples: Vec<(u64, f64, u32)> = (0..20).map(|_| paste(pills)).collect();
        samples.sort_by(|a, b| a.1.total_cmp(&b.1));
        let median = samples[samples.len() / 2];
        let mut frames: Vec<u32> = samples.iter().map(|s| s.2).collect();
        frames.sort_unstable();
        frames.dedup();
        println!(
            "{pills:>4} pills: no edit {idle_allocs:>6.1} allocs {idle_us:>7.1} us/frame; \
             paste (median of 20, settled) {:>6} allocs {:>8.1} us in {} frames; \
             frame counts seen {frames:?}",
            median.0, median.1, median.2
        );
    }
}
