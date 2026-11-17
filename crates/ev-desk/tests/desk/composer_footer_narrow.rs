//! Footer controls stay visible and reachable as the column narrows.

use crate::common::Rig;
use crate::common::footer;
use crate::common::rest::assert_rests;
use ev_draw::geom::{Point, Rect};
use ev_ui::{Id, Role};

fn control(rig: &Rig, label: &str) -> (Id, Rect) {
    rig.script
        .handler()
        .geometry()
        .iter()
        .find(|n| n.role() == Role::Button && n.label() == label)
        .map_or_else(|| panic!("no button {label:?}"), |n| (n.id(), n.rect()))
}

#[test]
fn idle_and_running_footers_fit_short_and_selected_long_choices() {
    for running in [true, false] {
        for long in [false, true] {
            let (mut rig, _, _) = footer::rig(running, long);
            for width in [640.0, 1200.0, 640.0] {
                rig.resize(width, 800.0);
                let field = rig
                    .script
                    .handler()
                    .geometry()
                    .iter()
                    .find(|n| {
                        n.role() == Role::TextField
                            && n.label()
                                == if running {
                                    "Steer the running turn"
                                } else {
                                    "Send a message"
                                }
                    })
                    .expect("composer")
                    .rect();
                let labels = [
                    if long { footer::MODEL } else { "m" },
                    if long { footer::EFFORT } else { "high" },
                    "Draw a canvas",
                    "Send",
                ];
                let mut controls: Vec<_> =
                    labels.iter().map(|label| control(&rig, label)).collect();
                if running {
                    controls.push(control(&rig, "Stop"));
                }
                for &(id, r) in &controls {
                    assert!(
                        r.x >= field.x
                            && r.x + r.w <= (field.x + field.w).min(width) + 0.01
                            && r.y + r.h <= 800.01,
                        "{running}/{long} at {width}: {r:?}"
                    );
                    let p = Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0);
                    assert_eq!(
                        rig.script.handler().geometry().hit(p).map(|n| n.id()),
                        Some(id)
                    );
                }
                for (at, (_, a)) in controls.iter().enumerate() {
                    for (_, b) in &controls[at + 1..] {
                        assert!(
                            a.x + a.w <= b.x + 0.01
                                || b.x + b.w <= a.x + 0.01
                                || a.y + a.h <= b.y + 0.01
                                || b.y + b.h <= a.y + 0.01,
                            "overlap at {width}: {a:?} {b:?}"
                        );
                    }
                }
                let (_, picker) = controls[0];
                let (_, send) = control(&rig, "Send");
                if !long && width > 1000.0 {
                    assert!((picker.y - send.y).abs() < 1.0);
                }
                if running {
                    let (_, stop) = control(&rig, "Stop");
                    assert!(stop.x < send.x && (stop.y - send.y).abs() < 1.0);
                }
                assert_rests(&mut rig, "a footer after resize");
            }
        }
    }
}

#[test]
fn narrow_send_and_stop_each_enter_once_while_their_answer_is_held() {
    for long in [false, true] {
        let (mut rig, gates, notifications) = footer::rig(true, long);
        rig.resize(640.0, 800.0);
        rig.click_label("Send");
        let mut request = gates.next();
        if long {
            assert!(
                matches!(request.command, ev_live::Command::Configure { ref model, ref effort, .. }
                if model == footer::MODEL && effort == footer::EFFORT)
            );
            rig.click_label("Send");
            request.accept_published(&mut rig);
            request = gates.next();
        }
        assert!(
            matches!(request.command, ev_live::Command::Submit { ref text, .. } if text == "next")
        );
        rig.click_label("Send");
        request.accept();
        notifications.until(&mut rig, "Send consumed its acceptance", |desk| {
            desk.feed()
                .is_some_and(|f| !f.composer.sending() && f.composer.field.text().is_empty())
        });
        gates.barrier(&mut rig, &notifications);
        rig.click_label("Stop");
        let request = gates.next();
        assert!(matches!(
            request.command,
            ev_live::Command::Interrupt { .. }
        ));
        rig.click_label("Stopping\u{2026}");
        request.accept();
        gates.barrier(&mut rig, &notifications);
        notifications.until(&mut rig, "Stop consumed its acceptance", |desk| {
            desk.feed().is_some_and(|f| !f.composer.is_stopping())
        });
        assert_rests(&mut rig, "Send and Stop accepted");
    }
}

#[test]
fn a_focused_open_picker_keeps_its_id_and_anchor_across_both_layouts() {
    use ev_desk::chrome::picker::Which;
    use ev_host::{Key, Modifiers, code};

    let (mut rig, gates, notifications) = footer::rig(true, false);
    let before = control(&rig, "m").0;
    rig.desk().focus_picker(Which::Model);
    rig.nudge();
    rig.enter(false);
    for width in [640.0, 1200.0, 640.0, 1200.0] {
        rig.resize(width, 800.0);
        let (id, trigger) = control(&rig, "m");
        assert_eq!(id, before);
        assert!(rig.desk().feed().expect("feed").composer.open.is_some());
        let item = rig
            .script
            .handler()
            .geometry()
            .iter()
            .find(|n| n.role() == Role::MenuItem && n.label() == footer::MODEL)
            .expect("anchored picker option")
            .rect();
        assert!(item.x >= 0.0 && item.x + item.w <= width + 0.01);
        assert!(item.y + item.h <= trigger.y + 0.01);
        assert!(
            item.x < trigger.x + trigger.w && item.x + item.w > trigger.x,
            "the clamped menu remains above its trigger: {item:?} {trigger:?}"
        );
    }
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.desk().feed().expect("feed").composer.open.is_none());
    rig.enter(false);
    assert!(
        rig.desk().feed().expect("feed").composer.open.is_some(),
        "focus stayed on trigger"
    );
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    gates.barrier(&mut rig, &notifications);
    assert_rests(&mut rig, "the picker closed after resize");
}

#[test]
fn a_long_choice_or_takeover_label_cannot_use_the_old_short_width() {
    use ev_host::Event;
    let (mut rig, _, _) = footer::controlled();
    rig.resize(640.0, 800.0);
    {
        let feed = rig.desk().feed().expect("feed");
        feed.composer.staged.model = footer::MODEL.into();
        feed.composer.staged.effort = footer::EFFORT.into();
    }
    rig.send(Event::Visibility(true));
    // Inspect the first newly painted frame, before the natural-width
    // cache can contain these longer names.
    assert!(rig.script.frame(rig.window));
    let mut rects = Vec::new();
    for label in [
        footer::MODEL,
        footer::EFFORT,
        "Draw a canvas",
        "Take control and stop",
        "Take control and send",
    ] {
        let (id, rect) = control(&rig, label);
        assert!(
            rect.w > 0.0 && rect.x >= 0.0 && rect.x + rect.w <= 640.01,
            "{label}: {rect:?}"
        );
        let center = Point::new(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        assert_eq!(
            rig.script.handler().geometry().hit(center).map(|n| n.id()),
            Some(id)
        );
        rects.push(rect);
    }
    let stop = rects[3];
    let send = rects[4];
    assert!(stop.x + stop.w <= send.x && (stop.y - send.y).abs() < 1.0);
    assert_rests(&mut rig, "the changed footer labels");
}

#[test]
fn default_picker_labels_do_not_shrink_send_at_intermediate_widths() {
    let (mut rig, _, _) = footer::rig(false, false);
    {
        let composer = &mut rig.desk().feed().unwrap().composer;
        composer.staged.model = "Server default model".into();
        composer.staged.effort = "Default effort".into();
    }
    rig.nudge();
    rig.resize(1400.0, 900.0);
    let full = crate::common::ink::glyphs_in(&rig, control(&rig, "Send").1).len();
    assert!(full >= 4);
    for width in [816.0, 816.5, 750.0, 751.0, 749.0, 800.0] {
        rig.resize(width, 900.0);
        let send = control(&rig, "Send").1;
        let glyphs = crate::common::ink::glyphs_in(&rig, send).len();
        assert_eq!(glyphs, full, "Send was truncated at {width}: {send:?}");
    }
}
