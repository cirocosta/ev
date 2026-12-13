use std::collections::BTreeMap;
use std::time::Duration;

use ev_ui::{FrameStats, Presentation};

use super::{FrameStart, Sums};

#[test]
fn changing_palette_opens_on_the_full_typed_listing() {
    let spec = super::palette_spec(50_000, true);
    let mut bench = super::make(spec);
    super::palette_world(spec, super::Over::Typed, &mut *bench);
    let palette = bench.desk().palette().expect("open palette");
    assert_eq!(palette.ranked_sessions(), spec.sessions);
    assert!(super::palette_result(
        Some(palette),
        super::QUERY,
        spec.sessions
    ));
    assert!(palette.selected().is_some());

    // a wake during the pause must reach the desk before another frame.
    // warmup deliveries cannot stand in for it.
    bench.take_palette_wakes();
    let frames = bench.frames();
    bench.desk().cx.waker.wake();
    bench.palette_tick();
    assert!(bench.take_palette_wakes().delivered > 0);
    assert_eq!(bench.take_palette_wakes().delivered, 0);
    assert_eq!(bench.frames(), frames);
}

#[test]
fn changing_rounds_require_sustained_rank_progress() {
    use super::{Over, PALETTE_SAMPLES, PaletteProgress, RANK_STALL};

    let mut stale = PaletteProgress::default();
    let mut coalesced = PaletteProgress::default();
    for frame in 0..PALETTE_SAMPLES {
        stale.observe(true, frame == 0);
        coalesced.observe(true, frame % 4 == 3);
    }
    assert_eq!(stale.longest, PALETTE_SAMPLES - 1);
    assert_eq!(coalesced.longest, 3);
    for over in [Over::Empty, Over::Typed] {
        assert!(!stale.advanced(over));
        assert!(coalesced.advanced(over));
    }
    assert!(stale.advanced(Over::Files));

    let mut progress = PaletteProgress::default();
    progress.observe(false, true);
    assert!(!progress.advanced(Over::Files));
    assert!(!progress.advanced(Over::Typed));
    for _ in 1..RANK_STALL {
        progress.observe(true, false);
        progress.observe(false, false);
    }
    assert!(progress.advanced(Over::Typed));
    progress.observe(true, false);
    progress.observe(false, true);
    assert_eq!(progress.longest, RANK_STALL);
    assert!(!progress.advanced(Over::Typed));
}

#[test]
fn a_consumed_palette_signal_adds_no_wake_work() {
    let mut wakes = super::PaletteWakes::default();
    wakes.deliver(|| false);
    assert_eq!(wakes.delivered, 0);
    assert_eq!(wakes.nanos, 0);
    assert_eq!(wakes.allocs, 0);
    assert_eq!(wakes.instructions, 0);
}

#[test]
fn palette_waits_for_ranked_rows_on_input_and_reset() {
    use std::sync::{Arc, Mutex, mpsc};

    use crate::palette::{Item, Palette, Scope};

    let items = (0..1_000)
        .map(|i| {
            Item::session(
                format!("session {i}"),
                String::new(),
                String::new(),
                ev_live::SessionKey::new("test", &i.to_string()),
            )
        })
        .collect();
    let mut palette = Palette::new(items, Scope::All);
    palette.settle();
    let (parked, reached) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    palette.hook(Arc::new(move |kind, _| {
        if kind == "rank" {
            parked.send(()).expect("reader");
            let _ = released.lock().expect("channel").recv();
        }
    }));
    for query in ["session 999", ""] {
        palette.filter(query);
        reached
            .recv_timeout(Duration::from_secs(5))
            .expect("rank parked");
        assert_eq!(palette.text(), query);
        assert!(!super::palette_result(Some(&palette), query, 1_000));
        release.send(()).expect("worker");
        palette.settle();
        assert!(super::palette_result(Some(&palette), query, 1_000));
        assert!(!super::palette_result(Some(&palette), "other", 1_000));
        assert!(
            !super::palette_result(Some(&palette), query, 50_000),
            "a current query over a partial listing is not ready"
        );
    }
}

#[test]
#[should_panic(expected = "palette closed")]
fn a_closed_palette_cannot_finish_a_keystroke() {
    super::palette_result(None, "session", 50_000);
}

#[test]
fn machine_samples_require_a_completed_report_even_without_a_wake() {
    use std::sync::Arc;

    use ev_live::{MachineHealth, Slot, Wakes};

    let wakes = Wakes::new(|| {});
    let mut report = MachineHealth {
        polls: 41,
        polled: true,
        ..MachineHealth::default()
    };
    // keep notifications off so the reader sees the same snapshots as
    // when it races a publish between the generation change and the wake.
    let slot = Slot::new(Arc::new(report.clone()), &wakes);
    let before = slot.generation();
    report.polling = true;
    slot.publish(Arc::new(report.clone()));
    assert!(slot.generation() > before);
    assert_eq!(super::completed_poll(&slot, 41), None);
    report.polls += 1;
    report.polling = false;
    slot.publish(Arc::new(report));
    assert!(!wakes.take());
    assert_eq!(super::completed_poll(&slot, 41), Some(42));
    assert_eq!(super::completed_poll(&slot, 42), None);
}

fn notes(sums: &Sums) -> BTreeMap<&'static str, f64> {
    let mut notes = BTreeMap::new();
    sums.notes(|name, value| {
        notes.insert(name, value);
    });
    notes
}

#[test]
fn no_frame_does_not_reuse_setup_stats() {
    let start = FrameStart {
        frames: 4,
        serial: Some(3),
    };
    let mut stats = FrameStats {
        frames: 4,
        gpu_time: Some(Duration::from_micros(55)),
        ..FrameStats::default()
    };
    stats.render.draw_calls = 5;
    stats.phases.build = 1_000;
    let submitted = Some(Presentation::Submitted);
    assert!(
        start
            .observed(&stats, submitted, 3, stats.gpu_time)
            .is_none()
    );
    assert!(notes(&Sums::default()).is_empty());
}

#[test]
fn only_the_timed_submission_gets_gpu_time() {
    let start = FrameStart {
        frames: 4,
        serial: Some(3),
    };
    let stats = FrameStats {
        frames: 5,
        gpu_time: Some(Duration::from_micros(55)),
        ..FrameStats::default()
    };
    let completed = Some(Duration::from_micros(80));
    let time = |outcome, serial| {
        start
            .observed(&stats, outcome, serial, completed)
            .unwrap()
            .gpu_time
    };
    let submitted = Some(Presentation::Submitted);
    assert_eq!(time(submitted, 4), completed);
    for serial in [3, 5] {
        let rejected = std::panic::catch_unwind(|| time(submitted, serial));
        assert!(rejected.is_err(), "accepted mismatched serial {serial}");
    }
    assert_eq!(time(None, 3), None);
}

#[test]
fn the_first_metal_submission_is_distinct_from_an_untracked_draw() {
    let stats = FrameStats {
        frames: 1,
        ..FrameStats::default()
    };
    let submitted = Some(Presentation::Submitted);
    let observe = |serial| {
        FrameStart { frames: 0, serial }
            .observed(&stats, submitted, 0, None)
            .unwrap()
    };
    assert!(std::panic::catch_unwind(|| observe(Some(0))).is_err());
    let mut sums = Sums::default();
    sums.add(&observe(None), 0);
    assert_eq!(notes(&sums)["submitted_frames"], 1.);
    assert_eq!(notes(&sums)["gpu_frames"], 0.);
    assert!(!notes(&sums).contains_key("gpu_us"));
}

#[test]
fn an_unsuccessful_draw_cannot_count_as_a_reused_frame() {
    let start = FrameStart {
        frames: 1,
        serial: Some(1),
    };
    let stats = FrameStats {
        frames: 2,
        gpu_time: Some(Duration::from_micros(80)),
        ..FrameStats::default()
    };
    for failure in [
        Presentation::Failed,
        Presentation::Unavailable,
        Presentation::Covered,
    ] {
        let rejected =
            std::panic::catch_unwind(|| start.observed(&stats, Some(failure), 1, stats.gpu_time));
        assert!(rejected.is_err(), "accepted {failure:?} as reuse");
    }
}

#[test]
fn a_failed_second_completion_cannot_bias_the_gpu_mean() {
    let ok = Duration::from_micros(80);
    let submitted = Some(Presentation::Submitted);
    let first = FrameStart {
        frames: 0,
        serial: Some(0),
    };
    let mut stats = FrameStats {
        frames: 1,
        ..FrameStats::default()
    };
    let measured = first.observed(&stats, submitted, 1, Some(ok)).unwrap();
    let mut sums = Sums::default();
    sums.add(&measured, 0);
    assert_eq!(notes(&sums)["gpu_frames"], 1.);
    let second = FrameStart {
        frames: 1,
        serial: Some(1),
    };
    stats.frames = 2;
    stats.gpu_time = Some(ok);
    for invalid in [None, Some(Duration::ZERO)] {
        let rejected = std::panic::catch_unwind(|| second.observed(&stats, submitted, 2, invalid));
        assert!(rejected.is_err(), "accepted invalid timing {invalid:?}");
    }
    assert_eq!(notes(&sums)["gpu_frames"], 1.);
    assert!((notes(&sums)["gpu_us"] - 80.).abs() < 1e-9);
    assert!(
        second
            .observed(&stats, None, 1, None)
            .unwrap()
            .gpu_time
            .is_none()
    );
}

#[test]
fn reused_frames_count_toward_draw_means_but_have_no_gpu_sample() {
    let mut sums = Sums::default();
    let mut reused = FrameStats::default();
    reused.render.skipped = true;
    reused.phases.build = 2_000;
    sums.add(&reused, 0);
    assert!(!notes(&sums).contains_key("gpu_us"));
    for (draws, micros) in [(4, 15), (5, 45)] {
        let mut stats = FrameStats {
            gpu_time: Some(Duration::from_micros(micros)),
            ..FrameStats::default()
        };
        stats.render.draw_calls = draws;
        stats.render.instances = 10 * draws;
        stats.phases.build = 5_000;
        sums.add(&stats, 3);
    }
    let means = notes(&sums);
    assert_eq!(means.get("draw_calls"), Some(&3.0));
    assert_eq!(means.get("instances"), Some(&30.0));
    assert_eq!(means.get("build_us"), Some(&4.0));
    assert_eq!(means.get("allocs_per_frame"), Some(&2.0));
    assert_eq!(means.get("gpu_frames"), Some(&2.0));
    assert_eq!(means.get("submitted_frames"), Some(&2.0));
    assert!((means["gpu_us"] - 30.0).abs() < 1e-9);
}
