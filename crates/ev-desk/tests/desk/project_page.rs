//! A project's page: the project filter offers it once a project is
//! chosen; it shows the project's name and one Memory section per
//! repository of the project's sessions, the memory panel in the
//! repository's project scope; a project none of whose sessions has a
//! repository says memory needs one.

use crate::common;
use crate::memory_rig::{self, PROJECT, PROJECT_ID, PROJECT_NAME, Store, fact};

use common::Rig;
use ev_desk::chrome::project::NO_REPOSITORY;
use ev_live::MemoryRequest;
use ev_protocol::{LEVEL_PROJECT, LEVEL_SESSION};

const KEPT: &str = "The atlas build needs the map tiles cached.";

fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label() == text)
}

fn filed() -> Store {
    Store {
        facts: vec![
            fact("m1", LEVEL_PROJECT, KEPT),
            fact("m2", LEVEL_SESSION, "A fact of the session only."),
        ],
        filed: true,
        ..Store::default()
    }
}

#[test]
fn the_project_filter_opens_the_project_page_with_its_repository_s_memory() {
    let (mut rig, server) = memory_rig::rig(filed());
    rig.settle("the catalog reached the menu", |desk| {
        desk.project_choices()
            .iter()
            .any(|(_, n)| n == PROJECT_NAME)
    });
    rig.pump();
    rig.click_label("Filter sessions");
    assert!(!says(&rig, "Project page"), "no project chosen, no page");
    rig.click_label(PROJECT_NAME);
    rig.click_label("Filter sessions");
    rig.click_label("Project page");
    assert_eq!(rig.desk().project_page(), Some(PROJECT_ID));
    rig.settle("the repository's memory is listed", |desk| {
        desk.memory_listed()
    });
    rig.pump();
    assert!(says(&rig, PROJECT_NAME), "the title is the project's name");
    assert!(says(&rig, "Memory"));
    let help = format!("Facts every session in {PROJECT} starts with, on every machine.");
    assert!(says(&rig, &help));
    assert!(says(&rig, KEPT), "the repository's project fact is listed");
    assert!(
        !says(&rig, "A fact of the session only."),
        "a session's fact is not the project's"
    );
    // a fact remembered here is the repository's
    rig.click_label("Remember something");
    rig.type_text("Tiles live in the shared bucket.");
    rig.enter(false);
    rig.settle("the fact is sent", |_| {
        server
            .writes()
            .iter()
            .any(|w| matches!(w, MemoryRequest::Add(_)))
    });
    let added = server.writes().into_iter().find_map(|w| match w {
        MemoryRequest::Add(draft) => Some(draft),
        _ => None,
    });
    let draft = added.expect("an add");
    assert_eq!(
        (draft.level.as_str(), draft.scope.as_str()),
        (LEVEL_PROJECT, PROJECT)
    );
    rig.click_label("Back to app");
    assert_eq!(rig.desk().project_page(), None);
}

#[test]
fn a_project_without_a_repository_says_memory_needs_one() {
    let (mut rig, _server) = memory_rig::rig(Store::default());
    rig.desk().open_project_page(PROJECT_ID);
    rig.nudge();
    rig.settle("the repositories are known", |desk| {
        desk.project_page_repositories().is_some()
    });
    rig.pump();
    assert_eq!(rig.desk().project_page_repositories(), Some(Vec::new()));
    assert!(says(&rig, NO_REPOSITORY));
    assert!(
        !says(&rig, "Remember something"),
        "no panel without a scope"
    );
}
