use std::collections::BTreeMap;
use std::time::Duration;

use ev_ui::{FrameStats, Presentation};

use super::{FrameStart, Sums};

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
        serial: 3,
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
        serial: 3,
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
    assert_eq!(time(submitted, 3), None);
    assert_eq!(time(submitted, 5), None);
    assert_eq!(time(None, 3), None);
    assert_eq!(time(Some(Presentation::Failed), 4), None);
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
    assert!((means["gpu_us"] - 30.0).abs() < 1e-9);
}
