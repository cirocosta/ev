//! Owned Chart glyph jobs and the actual window wake/paint boundaries.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use crate::common::timeline::{TimelineRig, complete};
use crate::timeline_view::fixture;
use ev_desk::app::Desk;
use ev_desk::keys::Action;
use ev_desk::timeline::{LabelsPhase, LabelsProbe};
use ev_draw::atlas::Atlas;
use ev_host::Event;

fn open(mut rig: TimelineRig) -> TimelineRig {
    rig.desk().open_timeline_view();
    rig.nudge();
    rig.laid_out();
    rig.wait(
        "the complete current glyph set painted",
        Desk::timeline_drawn,
    );
    rig
}

fn probe(rig: &mut TimelineRig) -> LabelsProbe {
    rig.desk()
        .shown_timeline_mut()
        .expect("timeline")
        .labels_probe()
}

fn zoom(rig: &mut TimelineRig, factor: f64) {
    rig.desk()
        .shown_timeline_mut()
        .expect("timeline")
        .zoom_about(factor, 0.0);
    rig.nudge();
}

fn one_frame(rig: &mut TimelineRig) {
    let window = rig.window;
    rig.send(Event::Visibility(true));
    assert!(
        rig.script.frame(window),
        "the explicit input requests one frame"
    );
}

#[test]
fn a_cached_changed_set_is_ready_in_its_first_paint_without_a_job_or_timer() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    zoom(&mut rig, 2.0);
    rig.wait("cached B", Desk::timeline_drawn);
    zoom(&mut rig, 0.5);
    rig.wait("cached A", Desk::timeline_drawn);
    assert_eq!(rig.pump(), 0);
    let labels = probe(&mut rig);
    let before = labels.work();
    rig.desk()
        .shown_timeline_mut()
        .expect("timeline")
        .zoom_about(2.0, 0.0);
    one_frame(&mut rig);
    assert!(
        rig.desk().timeline_drawn(),
        "B needs no result hint or second paint"
    );
    let after = labels.work();
    assert_ne!(after.painted_ticket, before.painted_ticket);
    assert_eq!(after.jobs, before.jobs);
    assert_eq!(after.clock_deadlines, before.clock_deadlines);
    assert_eq!(rig.pump(), 0);
}

#[test]
fn superseding_a_pending_set_resubmits_every_still_needed_key_without_overlap() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    let labels = probe(&mut rig);
    let held = labels.hold_next(LabelsPhase::BeforeShape);
    let before = labels.work();
    zoom(&mut rig, 2.0);
    complete("old pending set captured", held.entered());
    zoom(&mut rig, 2.0);
    // before-shape is cancellation aware; no release is needed for old work.
    rig.wait("replacement complete set painted", Desk::timeline_drawn);
    let after = labels.work();
    assert!(after.joined > before.joined);
    assert_eq!(after.peak_active, 1);
    assert!(after.painted_ticket.is_some());
}

#[test]
fn dropping_a_view_waits_for_the_real_native_handle_before_final_stop() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    let labels = probe(&mut rig);
    let held = labels.hold_header(LabelsPhase::Native);
    zoom(&mut rig, 2.0);
    complete("entered synchronous header shape", held.entered());
    let before = labels.work();
    let serial = rig.desk().views().shown.expect("timeline");
    let watch = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .watch_probe();
    rig.desk().close_view(serial);
    complete("Labels owner reached terminal join", labels.closing());
    complete("timeline owner released independently", watch.stopped());
    complete("final receipt cannot precede native completion", async {
        tokio::select! {
            biased;
            () = labels.stopped() => panic!("stopped before its native child joined"),
            () = std::future::ready(()) => {},
        }
    });
    assert_eq!(labels.work().joined, before.joined);
    assert_eq!(labels.work().active, 1);
    held.release();
    complete("whole Labels future after actual join", labels.stopped());
    assert_eq!(labels.work().active, 0);
    assert_eq!(labels.work().posts, before.posts);
}

#[test]
fn hiding_before_the_post_turn_closes_the_hint_permission_and_joins() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    let serial = rig.desk().views().shown.expect("timeline");
    let labels = probe(&mut rig);
    let held = labels.hold_next(LabelsPhase::Post);
    zoom(&mut rig, 2.0);
    complete("complete batch before posting permission", held.entered());
    // this job starts only after the opening job has joined and counted its post.
    let before = labels.work();
    rig.desk().run(Action::Settings);
    rig.nudge();
    let epoch = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("retained timeline")
        .labels_ownership();
    complete("hidden Labels joined and cleared", labels.closed(epoch));
    assert_eq!(labels.work().posts, before.posts);
    assert_eq!(labels.work().joined, before.joined + 1);
    assert_eq!(labels.work().active, 0);
    let frames = rig.frames();
    assert_eq!(rig.pump(), 0);
    assert_eq!(rig.frames(), frames);
}

#[test]
fn a_queued_real_hint_consumed_after_hide_does_not_request_its_first_frame() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    // This persistent field keeps focus across the navigation. A removed
    // chart focus would legitimately queue a separate "hover" frame.
    rig.click_label("Search sessions");
    assert_eq!(rig.pump(), 0);
    let serial = rig.desk().views().shown.expect("timeline");
    let labels = probe(&mut rig);
    let held = labels.hold_next(LabelsPhase::Post);
    let posts = labels.work().posts;
    zoom(&mut rig, 2.0);
    complete("batch ready to post", held.entered());
    // The legitimate navigation frame consumes this bounded prefix, leaving
    // the actual old-owner hint queued until after its close receipt.
    rig.desk().pose_labels_mail(None, 32, None);
    held.release();
    complete(
        "actual Inbox push and waker completed",
        labels.posted_after(posts),
    );
    rig.desk().run(Action::Settings);
    one_frame(&mut rig);
    assert!(
        rig.desk().mail_waiting(),
        "real glyph hint remains in the tail"
    );
    let view = rig.desk().views().timeline(serial).expect("timeline");
    let watch = view.watch_probe();
    let revision = view.watch_revision();
    let epoch = view.labels_ownership();
    complete("hidden timeline receipt", watch.suspended(revision));
    complete("hidden Labels receipt", labels.closed(epoch));
    let frames = rig.frames();
    let pending = rig
        .script
        .window(rig.window)
        .expect("window")
        .frame_requested();
    let drawn = rig.pump();
    let cause = rig.script.handler().stats().cause;
    let pumps = rig.desk().labels_mail_pumps();
    assert_eq!(
        drawn, 0,
        "reject before generic Inbox frame decision; pending before wake={pending}, cause={cause}, pumps={pumps:?}"
    );
    assert_eq!(rig.frames(), frames);
    assert!(!rig.desk().mail_waiting());
}

#[test]
fn both_wake_and_required_frame_bound_stale_hints_without_reordering_ordinary_mail() {
    let mut rig = TimelineRig::new(&fixture("timeline-study"));
    assert_eq!(rig.pump(), 0);
    rig.desk()
        .pose_labels_mail(Some("before"), 97, Some("after"));
    let window = rig.window;
    assert!(rig.script.wake_pending());
    assert!(rig.script.frame(window));
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("before"));
    assert_eq!(rig.desk().labels_mail_pumps().last_frame, 32);
    assert!(rig.desk().mail_waiting(), "ordered tail is deferred intact");
    let frames = rig.frames();
    assert!(rig.script.wake_pending());
    assert!(
        !rig.script.frame(window),
        "a stale-only continuation requests no frame"
    );
    assert!(rig.script.wake_pending());
    assert!(!rig.script.frame(window));
    assert_eq!(rig.frames(), frames);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("before"));
    assert!(rig.script.wake_pending());
    assert!(
        rig.script.frame(window),
        "trailing ordinary mail keeps its frame"
    );
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("after"));
    assert!(!rig.desk().mail_waiting());
    let work = rig.desk().labels_mail_pumps();
    assert_eq!(work.frame, 32);
    assert_eq!(work.wake, 65);
    assert!(work.peak_frame <= 32 && work.peak_wake <= 32);
}

#[test]
fn a_slow_header_paints_its_frozen_time_before_the_next_clock_is_admitted() {
    const BASE: i64 = 1_800_000_000_000;
    let session_event = serde_json::json!({"seq":1,"type":"session","time":"2027-01-15T08:00:00Z","session":{"id":"fixture","cwd":"/w","settings":{"model":"m"}}});
    let running = crate::timeline_range::turn(0)
        .lines()
        .take(2)
        .collect::<Vec<_>>()
        .join("\n");
    let clock = Arc::new(AtomicI64::new(BASE + 10_000));
    let observed = Arc::clone(&clock);
    let mut rig = TimelineRig::with_clock(
        &format!("{session_event}\n{running}"),
        Arc::new(move || observed.load(Ordering::Acquire)),
    );
    rig.desk().open_timeline_view();
    let labels = probe(&mut rig);
    let held = labels.hold_header(LabelsPhase::Native);
    rig.nudge();
    rig.laid_out();
    complete("slow header entered", held.entered());
    let frozen = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .render_time();
    for second in [11, 12, 13] {
        clock.store(BASE + second * 1_000, Ordering::Release);
        one_frame(&mut rig);
        assert_eq!(
            rig.desk()
                .shown_timeline_mut()
                .expect("timeline")
                .render_time(),
            frozen
        );
        assert!(labels.work().painted_ticket.is_none());
    }
    let posts = labels.work().posts;
    held.release();
    complete("header result posted", labels.posted_after(posts));
    assert!(!rig.desk().timeline_drawn());
    clock.store(BASE + 14_000, Ordering::Release);
    let window = rig.window;
    assert!(rig.script.wake_pending());
    assert!(rig.script.frame(window));
    let painted = labels.work();
    assert_eq!(
        rig.desk()
            .shown_timeline_mut()
            .expect("timeline")
            .render_time(),
        frozen
    );
    assert_eq!(painted.clock_admissions, 0);
    assert_eq!(painted.range.as_of, frozen);
    assert!(
        painted.range.text().contains("0:10"),
        "actual header draw: {:?}",
        painted.range
    );
    assert_eq!(painted.painted_ticket, Some(painted.range.ticket));
    clock.store(BASE + 15_000, Ordering::Release);
    one_frame(&mut rig);
    assert_eq!(
        rig.desk()
            .shown_timeline_mut()
            .expect("timeline")
            .render_time(),
        BASE + 15_000
    );
    assert_eq!(labels.work().clock_admissions, 1);
}

fn reset_atlas(atlas: &Atlas) {
    let edge = atlas.page_size();
    let rgba = vec![255; usize::from(edge) * usize::from(edge) * 4];
    let before = atlas.epoch();
    for _ in 0..2 {
        atlas.image(edge, edge, &rgba);
    }
    assert!(
        atlas.epoch() > before,
        "actual page exhaustion advances epoch"
    );
}

#[test]
fn actual_atlas_resets_during_build_and_before_adoption_retry_the_complete_set() {
    let mut rig = open(TimelineRig::with_atlas(
        &fixture("timeline-study"),
        Atlas::with_page_limit(2048, 1),
    ));
    let labels = probe(&mut rig);
    for phase in [LabelsPhase::Built, LabelsPhase::Post] {
        let held = labels.hold_next(phase);
        let posts = labels.work().posts;
        zoom(&mut rig, 2.0);
        complete("batch at atlas boundary", held.entered());
        if phase == LabelsPhase::Post {
            held.release();
            complete(
                "old-epoch result posted but not adopted",
                labels.posted_after(posts),
            );
            reset_atlas(&rig.atlas);
        } else {
            reset_atlas(&rig.atlas);
            held.release();
        }
        rig.wait(
            "current complete set rebuilt and actually painted",
            Desk::timeline_drawn,
        );
        assert_eq!(labels.work().peak_active, 1);
        assert!(labels.work().painted_ticket.is_some());
    }
}

#[test]
fn a_worker_failure_has_a_terminal_current_receipt_and_new_intent_can_recover() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    let labels = probe(&mut rig);
    let held = labels.hold_header(LabelsPhase::Native);
    zoom(&mut rig, 2.0);
    complete("native failure boundary", held.entered());
    held.fail_on_release();
    rig.wait("terminal current glyph error consumed", |desk| {
        desk.shown_timeline_mut()
            .expect("timeline")
            .labels_probe()
            .work()
            .failed
    });
    assert!(labels.work().painted_ticket.is_none());
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rig.desk().timeline_drawn()))
            .is_err(),
        "a readiness fixture reports the failure instead of hanging"
    );
    zoom(&mut rig, 2.0);
    rig.wait("new intent recovered and painted", Desk::timeline_drawn);
    assert!(!labels.work().failed);
    assert_eq!(labels.work().peak_active, 1);
}

#[test]
fn a_rapid_hide_show_waits_for_the_old_native_job_then_uses_the_new_epoch() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    let labels = probe(&mut rig);
    let held = labels.hold_header(LabelsPhase::Native);
    zoom(&mut rig, 2.0);
    complete("old ownership native job", held.entered());
    let serial = rig.desk().views().shown.expect("timeline");
    let old = labels.work();
    rig.desk().run(Action::Settings);
    rig.nudge();
    let hidden = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .labels_ownership();
    rig.desk().show_view(serial);
    rig.nudge();
    let shown = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .labels_ownership();
    assert!(shown > hidden);
    assert_eq!(labels.work().jobs, old.jobs, "no successor before join");
    held.release();
    complete("old scope close acknowledged", labels.closed(hidden));
    rig.wait("new epoch complete set painted", Desk::timeline_drawn);
    assert_eq!(labels.work().epoch, shown);
    assert_eq!(labels.work().peak_active, 1);
}

#[test]
fn joining_old_native_work_retains_only_the_latest_pending_key_descriptor() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    let labels = probe(&mut rig);
    let held = labels.hold_header(LabelsPhase::Native);
    zoom(&mut rig, 2.0);
    complete("old native request", held.entered());
    let before = labels.work();
    zoom(&mut rig, 2.0);
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    let (superseded, witness) = view.labels_set_witness();
    let epoch = view.labels_ownership();
    complete(
        "intermediate control consumed before old join",
        labels.observed(epoch, Some(superseded)),
    );
    zoom(&mut rig, 2.0);
    let released = witness.upgrade().is_none();
    let waiting_jobs = labels.work().jobs;
    held.release();
    rig.wait(
        "only the latest request is built and painted",
        Desk::timeline_drawn,
    );
    assert!(
        released,
        "no captured intermediate key array beside the latest watch demand"
    );
    assert_eq!(waiting_jobs, before.jobs);
    assert_eq!(labels.work().jobs, before.jobs + 1);
    assert_eq!(labels.work().peak_active, 1);
}

#[test]
fn initially_hidden_and_acknowledged_hidden_labels_ignore_ordinary_appends() {
    let mut rig = TimelineRig::restored_timeline(&fixture("timeline-study"));
    let serial = rig
        .desk()
        .views()
        .iter()
        .find(|view| matches!(view.body, ev_desk::views::Body::Timeline(_)))
        .expect("restored timeline")
        .serial;
    let labels = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .labels_probe();
    complete("initial parked Labels owner", labels.closed(0));
    assert_eq!(labels.work().jobs, 0);
    rig.desk().show_view(serial);
    rig.nudge();
    rig.wait("shown labels painted", Desk::timeline_drawn);
    rig.desk().run(Action::Settings);
    rig.nudge();
    let view = rig.desk().views().timeline(serial).expect("timeline");
    let epoch = view.labels_ownership();
    let watch = view.watch_probe();
    let revision = view.watch_revision();
    complete("hidden timeline", watch.suspended(revision));
    complete("hidden Labels", labels.closed(epoch));
    let key = rig.desk().active_key().expect("session").clone();
    let ordinary = rig.desk().hub().open(key.clone());
    let base = ordinary.load().seq;
    let events = crate::common::more_turns(1, &[("append", "done")])
        .lines()
        .enumerate()
        .map(|(n, line)| {
            let mut event: serde_json::Value = serde_json::from_str(line).expect("event");
            event["seq"] = (base + n as u64 + 1).into();
            event["time"] = "2030-01-01T00:00:00Z".into();
            event.to_string()
        })
        .collect::<Vec<_>>();
    let target = base + events.len() as u64;
    let before = labels.work();
    let frames = rig.frames();
    rig.append(&events.join("\n"));
    complete("ordinary append folded", async {
        loop {
            let seen = ordinary.generation();
            if ordinary.load().seq >= target {
                break;
            }
            ordinary.changed(seen).await;
        }
    });
    complete(
        "owner barrier after append",
        rig.desk().hub().timeline_owner(&key),
    );
    assert_eq!(labels.work().jobs, before.jobs);
    assert_eq!(labels.work().posts, before.posts);
    assert_eq!(rig.pump(), 0);
    assert_eq!(rig.frames(), frames);
}

#[test]
fn the_unbuilt_mode_releases_chart_glyph_work_without_retiring_the_timeline_lease() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    rig.click_label("Search sessions");
    let labels = probe(&mut rig);
    let held = labels.hold_next(LabelsPhase::Post);
    zoom(&mut rig, 2.0);
    complete("old Chart glyph post", held.entered());
    let old_work = labels.work();
    let revision = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .watch_revision();
    let before = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .labels_ownership();
    rig.click_label("Graph");
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    let epoch = view.labels_ownership();
    assert_eq!(view.mode, ev_desk::timeline::Mode::Graph);
    assert!(
        epoch > before,
        "the actual Graph button retires Chart glyph permission"
    );
    assert_eq!(view.watch_revision(), revision);
    complete("Chart glyph scope joined", labels.closed(epoch));
    assert_eq!(labels.work().posts, old_work.posts);
    assert_eq!(labels.work().joined, old_work.joined + 1);
    assert_eq!(rig.pump(), 0);
    rig.click_label("Chart");
    rig.wait("returned Chart current set painted", Desk::timeline_drawn);
    assert!(
        rig.desk()
            .shown_timeline_mut()
            .expect("timeline")
            .labels_ownership()
            > epoch
    );
    assert_eq!(
        labels.work().jobs,
        old_work.jobs + 1,
        "fresh current-epoch demand replaces canceled missing words"
    );
    assert_eq!(
        rig.desk()
            .shown_timeline_mut()
            .expect("timeline")
            .watch_revision(),
        revision
    );
}

#[test]
fn a_held_result_disposal_finishes_before_the_hidden_close_receipt() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    let labels = probe(&mut rig);
    let built = labels.hold_next(LabelsPhase::Built);
    let disposing = labels.hold_next(LabelsPhase::Drop);
    zoom(&mut rig, 2.0);
    complete("complete exclusive result", built.entered());
    let before = labels.work();
    let serial = rig.desk().views().shown.expect("timeline");
    rig.desk().run(Action::Settings);
    rig.nudge();
    complete("synchronous result disposal entered", disposing.entered());
    let view = rig.desk().views().timeline(serial).expect("timeline");
    let epoch = view.labels_ownership();
    let watch = view.watch_probe();
    let revision = view.watch_revision();
    complete(
        "inactive Labels control consumed",
        labels.observed(epoch, None),
    );
    complete(
        "timeline suspension independent of glyph disposal",
        watch.suspended(revision),
    );
    complete("close cannot precede actual disposal and join", async {
        tokio::select! {
            biased;
            () = labels.closed(epoch) => panic!("acknowledged before result disposal completed"),
            () = std::future::ready(()) => {},
        }
    });
    assert_eq!(labels.work().joined, before.joined);
    disposing.release();
    complete(
        "result freed and actual handle joined",
        labels.closed(epoch),
    );
    assert_eq!(labels.work().joined, before.joined + 1);
    assert_eq!(labels.work().posts, before.posts);
    assert_eq!(labels.work().active, 0);
}

fn operation_point(rig: &mut TimelineRig) -> (f32, f32) {
    let chart = {
        let geometry = rig.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|n| geometry.node(n))
            .find(|node| node.role() == ev_ui::Role::List && node.rect().x > 100.0)
            .expect("chart")
            .rect()
    };
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    let (row, span) = view
        .snapshot()
        .rows
        .iter()
        .enumerate()
        .find_map(|(row, spans)| {
            spans
                .iter()
                .find(|span| span.kind == ev_live::timeline::Kind::Shell)
                .map(|span| (row, span))
        })
        .expect("fixed shell operation");
    let mut hint = 0;
    let a = view.snapshot().axis.at(span.start, &mut hint);
    let b = view.snapshot().axis.at(span.end, &mut hint);
    let (from, to) = view.window();
    #[allow(clippy::cast_possible_truncation)]
    let x = chart.x + ((a.midpoint(b) - from) / (to - from)) as f32 * chart.w;
    let row = u16::try_from(row).expect("few fixture rows");
    (
        x,
        chart.y + f32::from(row) * ev_desk::timeline::PITCH + ev_desk::timeline::ROW / 2.0
            - view.scroll,
    )
}

fn click_edge(rig: &mut TimelineRig, at: (f32, f32), kind: ev_host::PointerKind) {
    rig.send(Event::Pointer(ev_host::Pointer {
        kind,
        position: at,
        button: Some(ev_host::Button::Left),
        clicks: 2,
        modifiers: ev_host::Modifiers::NONE,
        time: ev_host::Time::default(),
    }));
}

#[test]
fn the_first_cached_input_zoom_paint_is_stamped_with_the_range_it_actually_drew() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    let at = operation_point(&mut rig);
    rig.click(at.0, at.1);
    for kind in [
        ev_host::PointerKind::Moved,
        ev_host::PointerKind::Down,
        ev_host::PointerKind::Up,
    ] {
        click_edge(&mut rig, at, kind);
        rig.pump();
    }
    rig.wait("cached span zoom", Desk::timeline_drawn);
    assert!(rig.desk().shown_timeline_mut().expect("timeline").zoomed());
    rig.click_label("Reset");
    rig.wait("cached whole chart", Desk::timeline_drawn);
    let whole = rig.desk().shown_timeline_mut().expect("timeline").window();
    let labels = probe(&mut rig);
    let jobs = labels.work().jobs;
    let at = operation_point(&mut rig);
    rig.click(at.0, at.1);
    let mut first_changed = None;
    for kind in [
        ev_host::PointerKind::Moved,
        ev_host::PointerKind::Down,
        ev_host::PointerKind::Up,
    ] {
        click_edge(&mut rig, at, kind);
        let window = rig.window;
        assert!(rig.script.frame(window));
        let view = rig.desk().shown_timeline_mut().expect("timeline");
        let actual = view.window();
        if first_changed.is_none() && actual != whole {
            first_changed = Some((
                labels.work().painted_window,
                (
                    actual.0.to_bits(),
                    actual.1.to_bits(),
                    view.scroll.to_bits(),
                ),
            ));
        }
    }
    rig.pump();
    let (painted, actual) = first_changed.expect("actual double-click changed the range");
    assert_eq!(
        labels.work().jobs,
        jobs,
        "all required words were already cached"
    );
    assert_eq!(
        painted,
        Some(actual),
        "first completed ready paint qualified its actual input range"
    );
}

fn empty_journal() -> String {
    let journal = fixture("timed");
    let head = journal.lines().next().expect("session");
    format!(
        "{head}\n{}",
        serde_json::json!({
            "seq":2,"time":"2026-10-18T22:02:48+02:00","type":"message",
            "message":{"role":"assistant","text":"No work has started."}
        })
    )
}

#[test]
fn a_fresh_empty_chart_finishes_an_empty_glyph_paint_and_stays_idle() {
    let mut rig = TimelineRig::new(&empty_journal());
    rig.desk().open_timeline_view();
    rig.nudge();
    rig.wait("fresh empty timeline", |desk| {
        desk.shown_timeline_mut()
            .is_some_and(|view| view.snapshot().ready)
    });
    let labels = probe(&mut rig);
    assert!(
        rig.desk().timeline_drawn(),
        "the visible empty header completed its paint"
    );
    let work = labels.work();
    assert_eq!(work.admitted, 0);
    assert_eq!(work.jobs, 0);
    assert_eq!(work.clock_deadlines, 0);
    assert!(work.painted_ticket.is_some());
    assert_eq!(rig.pump(), 0);
    rig.send(Event::Resized {
        size: (0.0, 0.0),
        scale: 2.0,
    });
    rig.pump();
    assert!(
        !rig.desk().timeline_drawn(),
        "a header outside the viewport cannot qualify"
    );
    rig.send(Event::Resized {
        size: crate::common::Rig::window_size(),
        scale: 2.0,
    });
    rig.wait("visible empty header again", Desk::timeline_drawn);
    let serial = rig.desk().views().shown.expect("timeline");
    rig.desk().run(Action::Settings);
    rig.nudge();
    assert!(
        !rig.desk().timeline_drawn(),
        "covered content is not a ready paint"
    );
    let epoch = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .labels_ownership();
    complete("empty owner closed", labels.closed(epoch));
    assert_eq!(labels.work().jobs, 0);
}

#[test]
fn a_fresh_empty_replay_cancels_the_old_job_without_reopening_its_post_permission() {
    let mut rig = open(TimelineRig::new(&fixture("timeline-study")));
    let labels = probe(&mut rig);
    let held = labels.hold_next(LabelsPhase::Native);
    zoom(&mut rig, 2.0);
    complete("old synchronous glyph work", held.entered());
    let before = labels.work();
    let generation = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .snapshot()
        .generation;
    rig.reset(&empty_journal());
    let slot = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .watch_slot()
        .clone();
    complete("current empty replay publication", async {
        loop {
            let seen = slot.generation();
            let snap = slot.load();
            if snap.generation > generation && snap.ready && snap.spans == 0 {
                break;
            }
            slot.changed(seen).await;
        }
    });
    assert!(
        !rig.desk().timeline_drawn(),
        "the prior revision is still stale"
    );
    rig.wait("fresh empty glyph paint", Desk::timeline_drawn);
    assert_eq!(labels.work().admitted, 0);
    assert_eq!(labels.work().jobs, before.jobs);
    assert_eq!(
        labels.work().joined,
        before.joined,
        "empty paint does not pretend the native call joined"
    );
    held.release();
    complete(
        "obsolete native work actually joined",
        labels.joined_after(before.joined),
    );
    assert_eq!(labels.work().posts, before.posts);
    assert_eq!(labels.work().active, 0);
    assert_eq!(rig.pump(), 0);
    let serial = rig.desk().views().shown.expect("timeline");
    rig.desk().run(Action::Settings);
    rig.nudge();
    let epoch = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .labels_ownership();
    complete(
        "normal hidden close after empty admission",
        labels.closed(epoch),
    );
    assert_eq!(labels.work().posts, before.posts);
}
