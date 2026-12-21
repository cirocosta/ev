//! The project catalog from the servers: the menu lists the real names
//! and filters by them, and the search matches a session by its
//! project's name.

use crate::common;
use crate::inbox_rig;

use common::Rig;
use ev_desk::app::Desk;
use inbox_rig::{Listed, projects_rig};

fn catalog_arrived(rig: &mut Rig, names: usize) {
    rig.settle("the catalog reached the menu", |desk| {
        desk.project_choices().len() == names + 1
    });
    rig.pump();
}

#[test]
fn the_sidebar_renders_the_project_and_its_new_name_after_a_catalog_update() {
    let (mut rig, _server) = projects_rig(&[("p1", "Atlas")], Listed::In("p1"));
    catalog_arrived(&mut rig, 1);
    let detail = |desk: &mut Desk| {
        let row = desk.sidebar().view().surface().shown_rows().next()?;
        let text = row.chunk?.texts().last()?;
        Some(
            text.shaped
                .glyphs()
                .iter()
                .filter_map(|glyph| char::from_u32(glyph.glyph))
                .collect::<String>(),
        )
    };
    rig.settle("the sidebar row painted", |desk| detail(desk).is_some());
    assert_eq!(detail(rig.desk()).as_deref(), Some("Atlas \u{b7} alpha"));

    rig.desk()
        .set_projects(vec![("p1".to_owned(), "Cedar".to_owned())]);
    rig.nudge();
    assert_eq!(detail(rig.desk()).as_deref(), Some("Cedar \u{b7} alpha"));
}

#[test]
fn the_project_menu_lists_the_servers_projects_and_choosing_one_filters() {
    let (mut rig, _server) = projects_rig(&[("p2", "Billing"), ("p1", "Atlas")], Listed::In("p1"));
    catalog_arrived(&mut rig, 2);
    rig.settle("the session is listed", |desk| desk.sidebar().len() == 1);
    rig.click_label("Filter sessions");
    let atlas = rig.rect_of("Atlas").expect("the menu lists Atlas");
    assert!(rig.rect_of("Billing").is_some() && rig.rect_of("Unassigned").is_some());
    rig.click(atlas.0 + 10.0, atlas.1 + atlas.3 / 2.0);
    assert_eq!(rig.desk().sidebar_filter().project.as_deref(), Some("p1"));
    rig.settle("the list is the project's", |desk| {
        desk.sidebar().len() == 1
    });
    // the other project holds none of the sessions
    rig.click_label("Filter sessions");
    let billing = rig.rect_of("Billing").expect("the menu");
    rig.click(billing.0 + 10.0, billing.1 + billing.3 / 2.0);
    rig.settle("the list is empty", |desk| desk.sidebar().is_empty());
}

#[test]
fn the_search_matches_a_session_by_its_projects_name() {
    let (mut rig, _server) = projects_rig(&[("p1", "Zanzibar")], Listed::In("p1"));
    catalog_arrived(&mut rig, 1);
    rig.settle("the session is listed", |desk| desk.sidebar().len() == 1);
    let field = rig.rect_of("Search sessions").expect("the field");
    rig.click(field.0 + 20.0, field.1 + field.3 / 2.0);
    // the title says nothing of it: only the project's name matches
    rig.type_text("zanzibar");
    rig.settle("the project's name matches", |desk| {
        desk.sidebar().len() == 1
    });
    rig.type_text("x");
    rig.settle("a name that is not there matches nothing", |desk| {
        desk.sidebar().is_empty()
    });
}
