//! The frame lead of the Mac window while a session's feed scrolls.
//!
//! An SVG, Mermaid or code header in view asks for a frame after each
//! scrolled one, so the display link keeps running and draws `lead`
//! before the refresh. At 60 Hz the usual lead leaves the GPU too little.
use super::common::{self, Rig};
use ev_draw::geom::Point;
use ev_host::{Event, Key, KeyEvent, KeyState, Scroll, ScrollPhase, ScrollUnit, TextEvent, Time};
use std::time::Duration;

const SLOW: Duration = Duration::from_nanos(16_666_667);
const FAST: Duration = Duration::from_nanos(8_333_333);
const USUAL: Duration = Duration::from_millis(3);
const SCROLLING: Duration = Duration::from_millis(6);

const PICTURE: &str = "Before.\n\n```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"360\" height=\"120\"><rect width=\"360\" height=\"120\"/></svg>\n```\n\nAfter.";

fn fixture(interval: Duration) -> (Rig, Point) {
    let mut turns = vec![("question", "answer"); 24];
    turns.push(("draw it", PICTURE));
    let mut rig = Rig::with_journal(&common::journal(&turns));
    rig.script.set_refresh_interval(interval);
    rig.nudge();
    let field = rig.desk().tabs().get(0).unwrap().data.composer.field_id;
    let field = rig
        .script
        .handler()
        .geometry()
        .rect(field.unwrap())
        .unwrap();
    // over the feed, which ends above the composer
    (rig, Point::new(field.x + field.w / 2., field.y - 150.))
}

fn lead(rig: &Rig) -> Duration {
    rig.script.window(rig.window).unwrap().frame_lead().unwrap()
}

fn wheel(rig: &mut Rig, at: Point, dy: f32) {
    rig.send(Event::Scroll(
        Scroll::new((0., dy), ScrollUnit::Pixels).with_position((at.x, at.y)),
    ));
}

fn scrolled(rig: &mut Rig) -> f32 {
    let feed = rig.desk().feed().unwrap();
    feed.view().layout().unwrap().scroll
}

#[test]
fn a_feed_scroll_leaves_the_gpu_time_at_60_hz() {
    let (mut rig, feed) = fixture(SLOW);
    assert_eq!(lead(&rig), USUAL);
    let before = scrolled(&mut rig);
    wheel(&mut rig, feed, 24.);
    assert!(rig.frame_once());
    assert_ne!(scrolled(&mut rig), before);
    assert_eq!(lead(&rig), SCROLLING);

    // the frame after the scroll ends takes the usual lead again
    rig.script.advance(Duration::from_millis(150));
    rig.send(Event::Visibility(true));
    rig.frame_once();
    assert_eq!(lead(&rig), USUAL);
}

#[test]
fn a_feed_scroll_keeps_the_usual_lead_at_120_hz() {
    let (mut rig, feed) = fixture(FAST);
    wheel(&mut rig, feed, 24.);
    assert!(rig.frame_once());
    assert_eq!(lead(&rig), USUAL);
}

#[test]
fn typing_ends_the_lead_of_a_feed_scroll() {
    let (mut rig, feed) = fixture(SLOW);
    wheel(&mut rig, feed, 24.);
    assert!(rig.frame_once());
    assert_eq!(lead(&rig), SCROLLING);
    rig.send(Event::Text(TextEvent::Commit("x".into()), Time::default()));
    assert_eq!(lead(&rig), USUAL);
}

/// Lets the lead of an earlier scroll run out.
fn rest(rig: &mut Rig) {
    rig.script.advance(Duration::from_millis(150));
    rig.send(Event::Visibility(true));
    rig.frame_once();
    assert_eq!(lead(rig), USUAL);
}

#[test]
fn a_wheel_against_an_end_keeps_the_usual_lead() {
    let (mut rig, feed) = fixture(SLOW);
    // positive deltas move toward the top
    for outward in [24., -24.] {
        wheel(&mut rig, feed, outward * 10_000.);
        rig.nudge();
        // the rows near the end replaced their estimates: go to the true end
        wheel(&mut rig, feed, outward * 10_000.);
        rig.nudge();
        rest(&mut rig);

        let end = scrolled(&mut rig);
        wheel(&mut rig, feed, outward);
        rig.frame_once();
        assert_eq!(scrolled(&mut rig), end);
        assert_eq!(lead(&rig), USUAL, "outward {outward}");

        wheel(&mut rig, feed, -outward);
        assert!(rig.frame_once());
        assert_ne!(scrolled(&mut rig), end);
        assert_eq!(lead(&rig), SCROLLING, "inward from {outward}");
        rest(&mut rig);
    }
}

#[test]
fn an_interrupt_before_the_frame_cancels_the_wheels_lead() {
    let (mut rig, feed) = fixture(SLOW);
    let before = scrolled(&mut rig);
    wheel(&mut rig, feed, 24.);
    rig.send(Event::Text(TextEvent::Commit("x".into()), Time::default()));
    assert!(rig.frame_once());
    assert_ne!(scrolled(&mut rig), before);
    assert_eq!(lead(&rig), USUAL);
}

#[test]
fn a_move_that_no_wheel_made_keeps_the_usual_lead() {
    let (mut rig, feed) = fixture(SLOW);
    wheel(&mut rig, feed, 240_000.);
    rig.nudge();
    wheel(&mut rig, feed, 240_000.);
    rig.nudge();
    rest(&mut rig);
    let top = scrolled(&mut rig);
    // clamped, then the view moves for another reason in the same frame
    wheel(&mut rig, feed, 24.);
    let feed = rig.desk().feed().unwrap();
    feed.view().surface_mut().scroll_by(200.);
    assert!(rig.frame_once());
    assert_ne!(scrolled(&mut rig), top);
    assert_eq!(lead(&rig), USUAL);
}

#[test]
fn a_wheel_after_an_interrupt_in_the_same_frame_takes_the_lead() {
    let (mut rig, feed) = fixture(SLOW);
    wheel(&mut rig, feed, 24.);
    rig.send(Event::Text(TextEvent::Commit("x".into()), Time::default()));
    wheel(&mut rig, feed, 24.);
    assert!(rig.frame_once());
    assert_eq!(lead(&rig), SCROLLING);
}

/// A code block at the very top of the feed, and its "Copy code" button:
/// the button passes its wheels to the feed in the build.
fn control() -> (Rig, Point) {
    let code = format!("```text\n{}```", "a line of code\n".repeat(80));
    let mut rig = Rig::with_journal(&common::journal(&[("write it", code.as_str())]));
    rig.script.set_refresh_interval(SLOW);
    rig.nudge();
    let feed = rig.desk().feed().unwrap();
    feed.view().surface_mut().scroll_by(-240_000.);
    rig.nudge();
    rest(&mut rig);
    let copy = rig.center_of("Copy code").expect("the code copy control");
    (rig, copy)
}

#[test]
fn a_wheel_over_a_control_takes_the_lead_when_it_moves_the_feed() {
    let (mut rig, copy) = control();
    let top = scrolled(&mut rig);
    wheel(&mut rig, copy, 24.);
    rig.frame_once();
    assert_eq!(scrolled(&mut rig), top);
    assert_eq!(lead(&rig), USUAL);

    wheel(&mut rig, copy, -24.);
    assert!(rig.frame_once());
    assert_ne!(scrolled(&mut rig), top);
    assert_eq!(lead(&rig), SCROLLING);
}

#[test]
fn a_notched_wheel_over_a_control_takes_the_lead() {
    let (mut rig, copy) = control();
    let top = scrolled(&mut rig);
    rig.send(Event::Scroll(
        Scroll::new((0., -1.), ScrollUnit::Lines).with_position((copy.x, copy.y)),
    ));
    assert!(rig.frame_once());
    assert_eq!(scrolled(&mut rig), top + 40.);
    assert_eq!(lead(&rig), SCROLLING);
}

#[test]
fn wheels_that_cancel_out_in_one_frame_keep_the_usual_lead() {
    let (mut rig, copy) = control();
    let below = Point::new(copy.x - 200., copy.y + 100.);
    for at in [copy, below] {
        let top = scrolled(&mut rig);
        wheel(&mut rig, at, -24.);
        wheel(&mut rig, at, 24.);
        rig.frame_once();
        assert_eq!(scrolled(&mut rig), top);
        assert_eq!(lead(&rig), USUAL, "at {at:?}");
    }
}

#[test]
fn momentum_after_a_cancel_over_a_control_keeps_the_usual_lead() {
    let (mut rig, copy) = control();
    let top = scrolled(&mut rig);
    for (dy, phase) in [(0., ScrollPhase::Cancelled), (-24., ScrollPhase::Momentum)] {
        let scroll = Scroll::new((0., dy), ScrollUnit::Pixels).with_phase(phase);
        rig.send(Event::Scroll(scroll.with_position((copy.x, copy.y))));
    }
    rig.frame_once();
    assert_eq!(scrolled(&mut rig), top);
    assert_eq!(lead(&rig), USUAL);
}

#[test]
fn a_key_scroll_in_the_frame_leaves_a_control_wheel_uncredited() {
    let (mut rig, copy) = control();
    let top = scrolled(&mut rig);
    // not `rig.key`, which draws a frame of its own
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Down)));
    wheel(&mut rig, copy, -24.);
    rig.frame_once();
    assert_ne!(scrolled(&mut rig), top);
    assert_eq!(lead(&rig), USUAL);
    // the next wheel takes it again
    wheel(&mut rig, copy, -24.);
    rig.frame_once();
    assert_eq!(lead(&rig), SCROLLING);
}
