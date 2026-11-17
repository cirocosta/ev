//! Necessary instructions and state feedback remain readable in both themes.

use crate::common;

use common::{Rig, calm, ink, journal};
use ev_desk::theme::{Type, height, icon, role, space};
use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::geom::Rect;
use ev_host::{Appearance, code};

/// The paints of the glyphs drawn inside the node with this label.
fn ink_in(rig: &Rig, label: &str) -> Vec<Paint> {
    let (left, top, width, height) = rig.rect_of(label).unwrap_or_else(|| panic!("no {label}"));
    let bounds = Rect::new(left, top, width, height);
    ink::glyphs_in(rig, bounds)
}

#[test]
fn the_sidebar_search_placeholder_is_the_second_ink() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let ink = ink_in(&rig, "Search sessions");
    assert!(!ink.is_empty(), "the placeholder is drawn");
    assert!(
        ink.iter().all(|p| *p == Paint::indexed(role::TEXT_2)),
        "{ink:?}"
    );
}

#[test]
fn the_composer_placeholder_is_the_second_ink() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.ready();
    let label = [
        "Send a message, or / for commands",
        "Steer the running turn, or / for commands",
    ]
    .into_iter()
    .find(|l| rig.rect_of(l).is_some())
    .expect("the composer's field");
    let ink = ink_in(&rig, label);
    assert!(!ink.is_empty(), "the placeholder is drawn");
    assert!(
        ink.iter().all(|p| *p == Paint::indexed(role::TEXT_2)),
        "{ink:?}"
    );
}

/// Resolve emitted glyph paint over the fixture's opaque surface. These
/// fixtures leave provider rows unselected and put counts on the raised popup.
fn assert_readable_in_both_themes(rig: &mut Rig, label: &str, surface: u8) {
    fn luminance(rgb: [f64; 3]) -> f64 {
        let linear = rgb.map(|c| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]
    }
    for appearance in [Appearance::Light, Appearance::Dark] {
        rig.script.set_appearance(appearance);
        rig.pump();
        let palette = rig.desk().theme().palette;
        let background = palette.get(PaletteIndex(surface));
        assert_eq!(background.a, 255, "the fixture surface is opaque");
        let rgb = |c: ev_draw::color::Rgba| {
            [f64::from(c.r), f64::from(c.g), f64::from(c.b)].map(|v| v / 255.0)
        };
        let background = rgb(background);
        let (left, top, width, height) = rig.rect_of(label).expect("feedback label");
        let paints = ink::glyphs_on_surface(
            rig,
            Rect::new(left, top, width, height),
            Paint::indexed(surface),
        );
        assert!(!paints.is_empty(), "{label:?} must emit glyphs");
        let mut minimum = f64::INFINITY;
        for paint in paints {
            let (color, alpha) = match paint {
                Paint::Literal(color) => (color, 1.0),
                Paint::Indexed { index, alpha } => (palette.get(index), f64::from(alpha) / 255.0),
            };
            let alpha = alpha * f64::from(color.a) / 255.0;
            let foreground =
                std::array::from_fn(|at| rgb(color)[at] * alpha + background[at] * (1.0 - alpha));
            let (ink_luma, surface_luma) = (luminance(foreground), luminance(background));
            let contrast =
                (ink_luma.max(surface_luma) + 0.05) / (ink_luma.min(surface_luma) + 0.05);
            minimum = minimum.min(contrast);
            assert!(
                contrast >= 4.5,
                "{appearance:?} {label:?}: {contrast:.6}:1 from {paint:?}"
            );
        }
        println!("{appearance:?} {label:?} minimum glyph contrast: {minimum:.6}:1");
    }
}

#[test]
fn chat_search_feedback_has_readable_contrast() {
    let mut rig = Rig::with_journal(&journal(&[("needle", "needle")]));
    rig.cmd('f', code::F);
    rig.type_text("needle");
    rig.until_shown("1 of 2");
    assert_readable_in_both_themes(&mut rig, "1 of 2", role::BG_RAISED);
    rig.cmd('a', code::A);
    rig.type_text("not present");
    rig.until_shown("no match");
    assert_readable_in_both_themes(&mut rig, "no match", role::BG_RAISED);
}

#[test]
fn editor_search_feedback_has_readable_contrast() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hi", "hello")]));
    rig.desk().open_file("notes.txt", 1);
    rig.settle("file read requested", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok(("abc\nabc\n", "v1")));
    rig.settle("file shown", |desk| desk.documents_consumed() > before);
    rig.cmd('f', code::F);
    rig.type_text("abc");
    rig.until_shown("1 of 2");
    assert_readable_in_both_themes(&mut rig, "1 of 2", role::BG_RAISED);
}

#[test]
fn provider_configuration_feedback_has_readable_contrast() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    rig.desk().set_settings_open(true);
    rig.nudge();
    rig.click_label("Providers");
    rig.until_shown("Not configured");
    assert_readable_in_both_themes(&mut rig, "Not configured", role::BG);
}

#[test]
fn health_refresh_feedback_has_readable_contrast() {
    use common::machine::{self, Call};
    let (mut rig, server) = machine::page();
    let Call::Info(initial) = server.next() else {
        panic!("initial health");
    };
    initial
        .send(Ok(machine::info()))
        .expect("initial health waits");
    machine::published(&mut rig, |health| health.polled);
    rig.click_label("Refresh");
    let Call::Discovery(discovery) = server.next() else {
        panic!("refresh discovery");
    };
    discovery.send(Ok(())).expect("discovery waits");
    let Call::Info(fresh) = server.next() else {
        panic!("refreshed health");
    };
    fresh
        .send(Err(ev_live::RequestError::new("connection refused")))
        .expect("health waits");
    machine::published(&mut rig, |health| health.refreshed == 1);
    assert_readable_in_both_themes(&mut rig, "connection refused", role::BG);
    assert!(rig.rect_of("2.0 of 8 CPUs").is_some(), "last report stays");
}

#[test]
fn details_edit_instructions_have_readable_contrast() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hi", "hello")]));
    rig.desk().show_details();
    rig.nudge();
    assert_readable_in_both_themes(&mut rig, "Permissions: ask", role::BG);
    let geometry = rig.script.handler().geometry();
    let title = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == "hi" && n.rect().x >= 272.0 && n.rect().y >= 40.0)
        .expect("Details title")
        .rect();
    rig.click(title.x + title.w / 2.0, title.y + title.h / 2.0);
    assert_readable_in_both_themes(&mut rig, "Enter to save · Esc to cancel", role::BG);
    bus.hold(true);
    rig.type_text(" edited");
    rig.enter(false);
    assert_readable_in_both_themes(&mut rig, "Saving", role::BG);
    bus.hold(false);
    // the bus records SetMeta but does not journal it; seed the durable result.
    let edited = format!(
        "{}\n{}\n",
        journal(&[("hi", "hello")]),
        serde_json::json!({"seq": 7, "time": "2026-10-18T10:00:00Z",
            "type": "meta", "meta": {"title": "Mine"}})
    );
    let mut rig = Rig::with_journal(&edited);
    rig.desk().show_details();
    rig.nudge();
    assert_readable_in_both_themes(&mut rig, "Reset to auto", role::BG);
    assert_readable_in_both_themes(&mut rig, "Set a goal", role::BG);
}

const LONG_STEP: &str = "Check that delivery reaches the review queue, then record the result for the next person who works on this session.";

fn sections_with_completed_work() -> Rig {
    use serde_json::json;
    let mut lines = vec![
        json!({"seq": 1, "time": "2026-10-18T10:00:00Z", "type": "session",
        "session": {"id": "fixture", "cwd": "/w"}}),
    ];
    let mut push = |kind: &str, body: serde_json::Value| {
        let seq = lines.len() + 1;
        lines.push(
            json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind,
            kind.replace('.', "_"): body}),
        );
    };
    push("turn.start", json!({"id": "t"}));
    push(
        "message",
        json!({"role": "assistant", "tool_calls": [
        {"id": "p", "name": "plan", "arguments": {"title": "Delivery"}}]}),
    );
    push(
        "message",
        json!({"role": "tool", "tool_call_id": "p", "text": "ok", "facts": {
        "plan": {"title": "Delivery", "goal": "Keep completed work readable", "steps": [
            {"text": "Completed setup", "status": "done"},
            {"text": LONG_STEP, "status": "pending"}]}}}),
    );
    for (id, path) in [
        ("a", "/w/client/main.rs"),
        ("b", "/w/server/main.rs"),
        ("c", "/w/other.rs"),
    ] {
        push(
            "message",
            json!({"role": "assistant", "tool_calls": [
            {"id": id, "name": "read_file", "arguments": {"path": path}}]}),
        );
        push(
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": "ok"}),
        );
    }
    push("turn.end", json!({"id": "t", "status": "done"}));
    push(
        "goal",
        json!({"id": "g1", "action": "set", "objective": "Reach reviewed delivery"}),
    );
    let journal = lines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let mut rig = Rig::with_journal(&journal);
    rig.resize(1400.0, 1200.0);
    rig.desk().show_details();
    rig.nudge();
    rig
}

#[test]
fn completed_plan_and_progress_have_readable_contrast() {
    let mut rig = sections_with_completed_work();
    for label in [
        "Jev is checking",
        "1/2",
        "Completed setup",
        "Keep completed work readable",
    ] {
        assert_readable_in_both_themes(&mut rig, label, role::BG);
    }
    rig.resize(640.0, 1200.0);
    let line = Type::UI.line;
    let geometry = rig.script.handler().geometry();
    for label in ["Completed setup", LONG_STEP] {
        let text = geometry
            .iter()
            .find(|n| n.label() == label)
            .expect("step text");
        let row = geometry
            .node(text.parent().expect("step parent"))
            .expect("step row");
        let column = geometry
            .iter()
            .find(|n| n.parent() == Some(row.index()) && n.id() != text.id())
            .expect("marker column");
        let mark = geometry
            .iter()
            .find(|n| n.parent() == Some(column.index()))
            .expect("step icon slot")
            .rect();
        let rect = text.rect();
        assert!((mark.w - icon::ROW).abs() < 0.01, "{mark:?}");
        assert!(
            (rect.x - (mark.x + mark.w) - space::S8).abs() < 0.01,
            "{label}"
        );
        assert!(
            (mark.y + mark.h / 2.0 - (rect.y + line / 2.0)).abs() < 0.01,
            "{label}"
        );
        if label == LONG_STEP {
            assert!(
                rect.h > line && rect.intersect(text.clip()) == rect,
                "{rect:?}"
            );
        } else {
            assert!((row.rect().h - height::SMALL).abs() < 0.01, "{label}");
        }
    }
}

#[test]
fn folded_tool_counts_and_distinguishing_directories_have_readable_contrast() {
    let mut rig = sections_with_completed_work();
    rig.click_label("Tools");
    assert_readable_in_both_themes(&mut rig, "3", role::BG);
    rig.click_label("Files");
    for label in ["./client/", "./server/"] {
        assert_readable_in_both_themes(&mut rig, label, role::BG);
    }
}

#[test]
fn archived_session_status_has_readable_contrast() {
    let closed = format!(
        "{}\n{}",
        journal(&[("hi", "hello")]),
        serde_json::json!({"seq": 7, "time": "2026-10-18T10:07:00Z", "type": "close"})
    );
    let mut rig = Rig::with_journal(&closed);
    rig.desk().show_details();
    rig.nudge();
    assert_readable_in_both_themes(&mut rig, "Archived", role::BG);
}
