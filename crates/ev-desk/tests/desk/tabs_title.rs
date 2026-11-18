use crate::common::{Rig, journal};

use ev_desk::keys::{Action, PaneAction};
use ev_ui::Role;
use serde_json::{Value, json};

fn generated(seq: u64, base: u64, through: u64, title: &str) -> Value {
    json!({
        "seq": seq, "time": "2026-10-18T10:01:00Z", "type": "observation",
        "observation": {
            "companion": ev_protocol::companion_id("0123456789abcdef0123456789abcdef"),
            "exchange": format!("x{seq}"), "base": base, "through": through,
            "label": {"title": title, "state": "done"}
        }
    })
}

fn edited(seq: u64, title: &str) -> Value {
    json!({
        "seq": seq, "time": "2026-10-18T10:01:00Z", "type": "meta",
        "meta": {"title": title, "client": "test"}
    })
}

fn assert_title(rig: &mut Rig, seq: u64, expected: &str) {
    rig.settle("the journal update is shown", |desk| {
        desk.feed().is_some_and(|tab| tab.facts().seq == seq)
    });
    assert_eq!(
        rig.desk().feed().unwrap().facts().display_title(),
        expected,
        "journal event {seq}"
    );
    let geometry = rig.script.handler().geometry();
    let tab = (0..geometry.len())
        .filter_map(|at| geometry.node(at))
        .find(|node| node.role() == Role::Tab)
        .expect("session tab");
    assert_eq!(tab.label(), expected, "journal event {seq}");
}

#[test]
fn conversation_tab_follows_the_journals_title() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("Original prompt", "Answer")]));
    assert_title(&mut rig, 6, "Original prompt");

    bus.append(&generated(7, 0, 2, "Generated title").to_string());
    assert_title(&mut rig, 7, "Generated title");

    bus.append(&edited(8, "Chosen title").to_string());
    assert_title(&mut rig, 8, "Chosen title");

    bus.append(&generated(9, 2, 6, "New generated title").to_string());
    assert_title(&mut rig, 9, "Chosen title");

    rig.desk().open_files_view();
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.nudge();
    bus.append(&edited(10, "").to_string());
    assert_title(&mut rig, 10, "New generated title");
    assert_eq!(rig.desk().feed().unwrap().snapshot().seq, 9);
}
