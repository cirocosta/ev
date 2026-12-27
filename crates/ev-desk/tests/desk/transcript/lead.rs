//! Input attribution for the Mac window's Transcript scroll lead.
use super::{Rig, common, page, transcript};
use ev_draw::geom::Point;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, Scroll, ScrollUnit, TextEvent, code};
use std::time::Duration;

fn fixture() -> Rig {
    let mut rig = transcript(&common::journal(&[("question", "answer"); 48]), None);
    rig.script
        .set_refresh_interval(Duration::from_nanos(16_666_667));
    rig
}

fn lead(rig: &Rig) -> Duration {
    rig.script.window(rig.window).unwrap().frame_lead().unwrap()
}

fn wheel(rig: &mut Rig, p: Point) {
    rig.send(Event::Scroll(
        Scroll::new((0., 72.), ScrollUnit::Pixels).with_position((p.x, p.y)),
    ));
}

// ignore rows declared just beyond the viewport for overscan.
fn first_line(rig: &Rig) -> u64 {
    let (_, top, _, height) = rig.rect_of("Lines").unwrap();
    rig.script
        .handler()
        .geometry()
        .iter()
        .find_map(|node| {
            let r = node.rect();
            if !(top..top + height).contains(&(r.y + r.h / 2.)) {
                return None;
            }
            node.label()
                .strip_prefix("Line ")?
                .split(',')
                .next()?
                .parse()
                .ok()
        })
        .unwrap()
}

#[test]
fn interrupt_and_wheel_before_one_frame() {
    for interrupt in [
        Event::Text(TextEvent::Commit("x".into()), ev_host::Time::default()),
        Event::Key(KeyEvent::new(KeyState::Down, Key::char('x')).with_code(code::X)),
    ] {
        let mut rig = fixture();
        let p = rig.center_of("Lines").unwrap();
        wheel(&mut rig, p);
        assert!(rig.frame_once());
        for wheel_last in [false, true] {
            let before = first_line(&rig);
            if !wheel_last {
                assert_eq!(lead(&rig), Duration::from_millis(6));
                wheel(&mut rig, p);
            }
            rig.send(interrupt.clone());
            assert_eq!(lead(&rig), Duration::from_millis(3));
            if wheel_last {
                wheel(&mut rig, p);
            }
            assert!(rig.frame_once());
            assert_ne!(first_line(&rig), before);
            assert_eq!(
                lead(&rig),
                Duration::from_millis(if wheel_last { 6 } else { 3 })
            );
        }
    }
}

fn split() -> (Rig, Point, Point) {
    let mut rig = fixture();
    rig.key(
        Key::Right,
        Modifiers::META | Modifiers::ALT,
        code::ARROW_RIGHT,
    );
    let id = rig
        .desk()
        .tabs()
        .get(0)
        .unwrap()
        .data
        .composer
        .field_id
        .unwrap();
    let r = rig.script.handler().geometry().rect(id).unwrap();
    let lines = rig.center_of("Lines").unwrap();
    assert!(r.w > 0. && r.h > 0. && r.x + r.w <= rig.rect_of("Lines").unwrap().0);
    (rig, Point::new(r.x + r.w / 2., r.y + r.h / 2.), lines)
}

#[test]
fn other_pane_wheel_does_not_claim_selection_reveal() {
    for with_wheel in [false, true] {
        let (mut rig, composer, lines) = split();
        rig.click(lines.x, lines.y);
        rig.key(Key::Home, Modifiers::NONE, code::HOME);
        rig.nudge();
        let head = first_line(&rig);
        let home = page(&mut rig).picked();
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::End).with_code(code::END),
        ));
        assert!(rig.frame_once());
        assert_ne!(page(&mut rig).picked(), home);
        assert_eq!(first_line(&rig), head, "reveal is pending");
        if with_wheel {
            wheel(&mut rig, composer);
        }
        rig.send(Event::Visibility(true));
        assert!(rig.frame_once());
        assert_ne!(first_line(&rig), head);
        assert_eq!(lead(&rig), Duration::from_millis(3));
    }
}

#[test]
fn bench_consumed_diagonal_does_not_block_a_later_list_wheel() {
    let (mut rig, _, _) = split();
    rig.resize(700., 800.);
    rig.nudge();
    let geometry = rig.script.handler().geometry();
    let list = geometry
        .iter()
        .find(|node| node.label() == "Lines")
        .unwrap();
    let visible = list.rect().intersect(list.clip());
    assert!(!visible.is_empty());
    let p = Point::new(visible.x + visible.w / 2., visible.y + visible.h / 2.);
    let left = list.rect().x;
    let before = first_line(&rig);
    // If the bench's diagonal were recorded as a list wheel, this interrupt
    // would block the genuine vertical wheel on the same list until next build.
    rig.send(Event::Scroll(
        Scroll::new((48., 8.), ScrollUnit::Pixels).with_position((p.x, p.y)),
    ));
    rig.send(Event::Focus(false));
    wheel(&mut rig, p);
    assert!(rig.frame_once());
    assert_ne!(first_line(&rig), before);
    assert_eq!(lead(&rig), Duration::from_millis(6));
    rig.nudge();
    assert!(
        rig.rect_of("Lines").unwrap().0 > left,
        "bench moved horizontally"
    );
}

#[test]
fn wheel_on_visible_list_does_not_require_command_focus() {
    let (mut rig, composer, lines) = split();
    rig.click(composer.x, composer.y);
    let before = first_line(&rig);
    wheel(&mut rig, composer);
    rig.send(Event::Visibility(true));
    assert!(rig.frame_once());
    assert_eq!(first_line(&rig), before);
    assert_eq!(lead(&rig), Duration::from_millis(3));
    wheel(&mut rig, lines);
    assert!(rig.frame_once());
    assert_ne!(first_line(&rig), before);
    assert!(rig.desk().views().shown.is_none());
    assert_eq!(lead(&rig), Duration::from_millis(6));
}
