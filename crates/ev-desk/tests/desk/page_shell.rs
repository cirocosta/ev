//! The page shell every full-window page is laid out on: no header row
//! under the strip, the page's title in the display role at the top of
//! the column (48 under the strip), "Back to app" on the title's row
//! ending on the column's right edge, the column's words on one edge and
//! the sections 24 under the title's block. The machine page's column
//! keeps its words a chrome bleed in (its memory rows hang their fill
//! that far); Settings' a reading bleed.

use crate::common;
use crate::memory_rig::{self, Store, fact};

use common::Rig;
use ev_desk::chrome::machine::MEMORY_HELP;
use ev_draw::geom::Rect;
use ev_protocol::LEVEL_MACHINE;
use ev_ui::Role;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

fn node(rig: &Rig, role: Role, label: &str) -> Rect {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .rev()
        .filter_map(|i| geometry.node(i))
        .find(|n| n.role() == role && n.label() == label)
        .map_or_else(|| panic!("no {role:?} {label:?}"), |n| n.rect())
}

#[test]
fn the_machine_page_is_a_page_of_the_shell() {
    let store = Store {
        facts: vec![fact("m1", LEVEL_MACHINE, "The deploy host is on the VPN.")],
        ..Store::default()
    };
    let (mut rig, _server) = memory_rig::rig(store);
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    rig.settle("the page's memory is listed", |desk| desk.memory_listed());
    rig.settle("the host is polled", |desk| desk.machine_page_polls() >= 1);
    rig.pump();
    let title = node(&rig, Role::Label, "alpha");
    let back = node(&rig, Role::Button, "Back to app");
    // the system under the title closes the title's block; the host's
    // section is the first
    let system = node(&rig, Role::Label, "macos/arm64 \u{b7} up 1d 1h");
    let heading = node(&rig, Role::Label, "Host");
    let memory = node(&rig, Role::Label, "Memory");
    let help = node(&rig, Role::Label, MEMORY_HELP);
    let mut off = Vec::new();
    // the strip is 36: the title 48 under it, nothing between
    if !near(title.y, 36.0 + 48.0) || !near(title.h, 28.0) {
        off.push(format!("title {title:?}"));
    }
    if (back.y + back.h / 2.0 - (title.y + title.h / 2.0)).abs() > 0.51 {
        off.push(format!("Back to app {back:?} beside {title:?}"));
    }
    // one text edge; the first section 24 under the title's block
    let edges = [system.x, heading.x, memory.x, help.x];
    if edges.iter().any(|x| !near(*x, title.x)) {
        off.push(format!("edges {title:?} {edges:?}"));
    }
    if !near(system.y - (title.y + title.h), 4.0) {
        off.push(format!("system {system:?} under {title:?}"));
    }
    if !near(heading.y - (system.y + system.h), 24.0) {
        off.push(format!("section {heading:?} under {system:?}"));
    }
    // Back to app ends on the column's box, a chrome bleed past the words
    let column = title.x - 8.0 + 640.0 + 2.0 * 8.0;
    if !near(back.x + back.w, column) {
        off.push(format!(
            "Back to app ends at {}, column at {column}",
            back.x + back.w
        ));
    }
    assert_eq!(off, Vec::<String>::new());
}

#[test]
fn the_project_page_is_a_page_of_the_same_shell() {
    use crate::memory_rig::{PROJECT, PROJECT_ID, PROJECT_NAME};
    let store = Store {
        facts: vec![fact("m1", ev_protocol::LEVEL_PROJECT, "Tiles are cached.")],
        filed: true,
        ..Store::default()
    };
    let (mut rig, _server) = memory_rig::rig(store);
    rig.settle("the catalog is in", |desk| {
        desk.project_choices()
            .iter()
            .any(|(_, n)| n == PROJECT_NAME)
    });
    rig.desk().open_project_page(PROJECT_ID);
    rig.nudge();
    rig.settle("the page's memory is listed", |desk| desk.memory_listed());
    rig.pump();
    let title = node(&rig, Role::Label, PROJECT_NAME);
    let back = node(&rig, Role::Button, "Back to app");
    let heading = node(&rig, Role::Label, "Memory");
    let help = format!("Facts every session in {PROJECT} starts with, on every machine.");
    let help = node(&rig, Role::Label, &help);
    let mut off = Vec::new();
    if !near(title.y, 36.0 + 48.0) || !near(title.h, 28.0) {
        off.push(format!("title {title:?}"));
    }
    if (back.y + back.h / 2.0 - (title.y + title.h / 2.0)).abs() > 0.51 {
        off.push(format!("Back to app {back:?} beside {title:?}"));
    }
    if !near(heading.x, title.x) || !near(help.x, title.x) {
        off.push(format!("edges {title:?} {heading:?} {help:?}"));
    }
    if !near(heading.y - (title.y + title.h), 24.0) {
        off.push(format!("section {heading:?} under {title:?}"));
    }
    let column = title.x - 8.0 + 640.0 + 2.0 * 8.0;
    if !near(back.x + back.w, column) {
        off.push(format!("Back to app ends at {}", back.x + back.w));
    }
    assert_eq!(off, Vec::<String>::new());
}
