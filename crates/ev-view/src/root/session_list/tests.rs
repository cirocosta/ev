use super::*;
use crate::attention::Seen;
use crate::root::fixture;
use ev_gui::{AppContext as _, TestAppContext};

fn session(id: &str, project: &str, age: i64) -> ev_client::SessionInfo {
    serde_json::from_value(serde_json::json!({
        "id": id, "title": id, "cwd": format!("/work/{id}"), "project_id": project,
        "status": "idle", "created": fixture::at(age), "updated": fixture::at(age),
    }))
    .unwrap()
}
fn child(id: &str, project: &str, age: i64, parent: &str) -> ev_client::SessionInfo {
    let mut child = session(id, project, age);
    child.parent = Some(ev_protocol::Parent {
        session: parent.into(),
        machine: "mac".into(),
        call: "c".into(),
    });
    child
}
fn root(cx: &mut TestAppContext, sessions: Vec<ev_client::SessionInfo>) -> ev_gui::Entity<Root> {
    cx.new(|cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(sessions.into_iter()));
        root
    })
}
fn keys(root: &mut Root) -> Vec<super::super::Key> {
    let rows = root.session_list_rows(None).0;
    let machines = root.machines.as_ref().unwrap();
    rows.into_iter()
        .filter_map(|row| {
            let Side::Session { at: (mi, si), .. } = row else {
                return None;
            };
            Some((
                machines[mi].server.machine.clone(),
                machines[mi].sessions.as_ref().unwrap()[si].id.clone(),
            ))
        })
        .collect()
}
fn ids(root: &mut Root) -> Vec<String> {
    keys(root).into_iter().map(|(_, id)| id).collect()
}

#[ev_gui::test]
fn children_follow_the_root_project_in_filters_search_and_reveal(cx: &mut TestAppContext) {
    let root = root(
        cx,
        vec![
            session("parent", "alpha", 1),
            child("worker", "", 2, "parent"),
        ],
    );
    root.update(cx, |root, cx| {
        root.machines.as_mut().unwrap()[0].work_projects = Ok(vec![ev_client::WorkProject {
            id: "alpha".into(),
            name: "Research".into(),
            description: None,
            archived: false,
        }]);
        root.session_filter_event(&Event::Project(Some("\0project:alpha".into())), cx);
        assert_eq!(ids(root), ["parent", "worker"]);
        root.session_filter_event(&Event::Query("research".into()), cx);
        assert_eq!(ids(root), ["parent", "worker"]);
        root.reveal("mac", "worker");
        assert_eq!(root.activity.project.as_deref(), Some("\0project:alpha"));
        assert_eq!(root.activity.query, "research");
        root.session_filter_event(&Event::Query(String::new()), cx);
        root.session_filter_event(&Event::Project(Some(listing::GENERAL_KEY.into())), cx);
        assert_eq!(ids(root), [] as [String; 0]);
    });
}

#[test]
fn subagent_overflow_is_three_rows_and_search_and_reveal_still_reach_every_child() {
    let mut cx = TestAppContext::single();
    let mut sessions = vec![session("parent", "alpha", 90)];
    sessions.extend((0..6).map(|n| child(&format!("child-{n}"), "alpha", 10, "parent")));
    let root = root(&mut cx, sessions);
    root.update(&mut cx, |root, _| {
        let key = ("mac".into(), "parent".into());
        root.unfolded.insert(key.clone());
        let rows = root.session_list_rows(None).0;
        assert_eq!(ids(root).len(), 4);
        assert!(matches!(
            rows.last().unwrap(),
            Side::ChildrenMore {
                remaining: 3,
                expanded: false,
                ..
            }
        ));
        let before = root.side_inputs();
        root.expanded_children.insert(key.clone());
        assert_ne!(root.side_inputs(), before);
        assert_eq!(ids(root).len(), 7);
        assert!(matches!(
            root.session_list_rows(None).0.last().unwrap(),
            Side::ChildrenMore { expanded: true, .. }
        ));
        root.expanded_children.remove(&key);
        root.activity.query = "child".into();
        assert_eq!(ids(root).len(), 6);
        assert!(
            !root
                .session_list_rows(None)
                .0
                .iter()
                .any(|row| matches!(row, Side::ChildrenMore { .. }))
        );
        root.activity.query.clear();
        assert_eq!(ids(root).len(), 4);
        root.reveal("mac", "child-5");
        assert!(ids(root).contains(&"child-5".into()));
        assert!(root.expanded_children.contains(&key));
        let mut listing = root.machines.clone();
        listing.as_mut().unwrap()[0].sessions_mut().unwrap().clear();
        root.replace_listing(listing);
        assert!(root.expanded_children.is_empty());
    });
}

#[test]
fn ownership_order_preserves_exact_canonical_addresses_and_machine_identity() {
    let mut older = session("same", "older", 10);
    older.status = "closed".into();
    let newer = session("same", "newer", 1);
    let all = [
        ("mac", &older),
        ("xps", &older),
        ("mac", &newer),
        ("mac", &newer),
    ];
    let canonical = [("mac", &newer), ("xps", &older)];
    let stable = ownership_entries(&all, &canonical);
    assert_eq!(stable.len(), 2);
    assert_eq!(stable[0].0, "xps");
    assert!(std::ptr::eq(stable[0].1, &raw const older));
    assert_eq!(stable[1].0, "mac");
    assert!(std::ptr::eq(stable[1].1, &raw const newer));
    assert_eq!(stable[1].1.project_id.as_deref(), Some("newer"));
    assert_eq!(stable[1].1.status, "idle");
}

#[test]
fn filter_query_machine_and_project_are_combined_and_clearable() {
    let mut cx = TestAppContext::single();
    let root = root(
        &mut cx,
        vec![
            session("lookup alpha", "alpha", 10),
            session("lookup beta", "beta", 20),
        ],
    );
    root.update(&mut cx, |root, cx| {
        let mut remote = root.machines.as_ref().unwrap()[0].clone();
        remote.server.machine = "xps".into();
        root.machines.as_mut().unwrap().push(remote);
        root.listing_changes += 1;
        root.session_filter_event(&Event::Query("lookup".into()), cx);
        root.session_filter_event(&Event::Machine(Some("xps".into())), cx);
        root.session_filter_event(&Event::Project(Some("\0project:alpha".into())), cx);
        assert_eq!(keys(root), [("xps".into(), "lookup alpha".into())]);
        root.session_filter_event(&Event::Query("missing".into()), cx);
        assert_eq!(
            keys(root),
            [] as [(std::string::String, std::string::String); 0]
        );
        assert!(root.session_list_rows(None).0.iter().any(
            |row| matches!(row, Side::Message(text, false) if text == "No matching sessions")
        ));
        root.session_filter_event(&Event::Query(String::new()), cx);
        root.session_filter_event(&Event::Machine(None), cx);
        root.session_filter_event(&Event::Project(None), cx);
        assert_eq!(keys(root).len(), 4);
    });
}

#[ev_gui::test]
fn project_choices_and_search_keep_their_catalog_precedence(cx: &mut TestAppContext) {
    let root = root(
        cx,
        vec![
            session("first", "shared", 1),
            session("second", "shared", 2),
        ],
    );
    root.update(cx, |root, cx| {
        let mut machines = root.machines.clone().unwrap();
        let project = ev_client::WorkProject {
            id: "shared".into(),
            name: "Archived first".into(),
            description: None,
            archived: true,
        };
        machines[0].work_projects = Ok(vec![project.clone()]);
        let mut remote = machines[0].clone();
        remote.server.machine = "remote".into();
        remote.sessions = Ok(Vec::new().into());
        remote.work_projects = Ok(vec![ev_client::WorkProject {
            name: "Active last".into(),
            archived: false,
            ..project
        }]);
        machines.push(remote);
        root.replace_listing(Ok(machines.clone()));
        root.sync_session_filters(cx);
        let choices = &root.session_filters.read(cx).projects;
        assert!(choices.contains(&("\0project:shared".into(), "Active last".into())));
        root.session_filter_event(&Event::Query("archived first".into()), cx);
        assert_eq!(ids(root).len(), 2);
        machines[0].work_projects.as_mut().unwrap()[0].name = "Renamed first".into();
        root.replace_listing(Ok(machines));
        assert_eq!(ids(root), [] as [String; 0]);
        root.session_filter_event(&Event::Query("renamed first".into()), cx);
        assert_eq!(ids(root).len(), 2);
    });
}

#[ev_gui::test]
fn project_choices_deduplicate_ids_not_names_and_normalize_empty_associations(
    cx: &mut TestAppContext,
) {
    let mut none = session("none", "", 3);
    none.project_id = None;
    let root = root(
        cx,
        vec![
            session("a", "a", 1),
            session("b", "b", 2),
            none,
            session("empty", "", 4),
        ],
    );
    root.update(cx, |root, cx| {
        root.machines.as_mut().unwrap()[0].work_projects = Ok(["a", "b"]
            .map(|id| ev_client::WorkProject {
                id: id.into(),
                name: "Same name".into(),
                description: None,
                archived: false,
            })
            .into());
        root.sync_session_filters(cx);
        let choices = &root.session_filters.read(cx).projects;
        assert_eq!(
            choices
                .iter()
                .filter(|(_, label)| label == "Same name")
                .count(),
            2
        );
        assert_eq!(
            choices
                .iter()
                .filter(|(key, _)| key == listing::GENERAL_KEY)
                .count(),
            1
        );
        root.session_filter_event(&Event::Query("same name".into()), cx);
        assert_eq!(ids(root).len(), 2);
        root.session_filter_event(&Event::Query("unassigned".into()), cx);
        assert_eq!(ids(root), ["none", "empty"]);
        root.session_filter_event(&Event::Query("  ".into()), cx);
        root.session_filter_event(&Event::Project(Some(listing::GENERAL_KEY.into())), cx);
        assert_eq!(ids(root), ["none", "empty"]);
    });
}

fn feed_window(
    cx: &mut TestAppContext,
    sessions: Vec<ev_client::SessionInfo>,
) -> (ev_gui::Entity<Root>, &mut ev_gui::VisualTestContext) {
    cx.add_window_view(|_, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(sessions.into_iter()));
        root
    })
}

#[test]
fn held_row_click_revalidates_identity_after_listing_refresh() {
    for removed in [false, true] {
        let mut app = TestAppContext::single();
        let (root, cx) = feed_window(
            &mut app,
            vec![session("first", "alpha", 1), session("second", "beta", 2)],
        );
        cx.simulate_resize(ev_gui::size(px(1000.), px(800.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let at = cx.debug_bounds("mac/first").unwrap().center();
        let modifiers = ev_gui::Modifiers::default();
        cx.simulate_mouse_move(at, None, modifiers);
        cx.simulate_mouse_down(at, ev_gui::MouseButton::Left, modifiers);
        root.update(cx, |root, cx| {
            let mut listing = root.machines.clone();
            let sessions = listing.as_mut().unwrap()[0].sessions_mut().unwrap();
            sessions.reverse();
            sessions
                .iter_mut()
                .find(|s| s.id == "second")
                .unwrap()
                .status = "running".into();
            if removed {
                sessions.retain(|s| s.id != "first");
            }
            root.replace_listing(listing);
            cx.notify();
        });
        cx.simulate_mouse_up(at, ev_gui::MouseButton::Left, modifiers);
        root.read_with(cx, |root, _| {
            let expected = (!removed).then(|| ("mac".into(), "first".into()));
            assert_eq!(
                root.selected, expected,
                "a held click cannot select a replacement"
            );
        });
    }
}

#[ev_gui::test]
fn list_keyboard_focus_holds_order_then_releases_it(cx: &mut TestAppContext) {
    let (root, cx) = feed_window(
        cx,
        vec![session("first", "alpha", 1), session("second", "beta", 2)],
    );
    cx.simulate_resize(ev_gui::size(px(1000.), px(800.)));
    cx.simulate_mouse_move(
        ev_gui::point(px(900.), px(700.)),
        None,
        ev_gui::Modifiers::default(),
    );
    cx.update(|window, cx| {
        root.update(cx, |root, cx| {
            window.focus(&root.sidebar_focus);
            cx.notify();
        });
    });
    root.update(cx, |root, cx| {
        let mut listing = root.machines.clone();
        listing.as_mut().unwrap()[0]
            .sessions_mut()
            .unwrap()
            .iter_mut()
            .find(|s| s.id == "second")
            .unwrap()
            .status = "running".into();
        root.replace_listing(listing);
        cx.notify();
    });
    root.update(cx, |root, _| assert_eq!(ids(root), ["first", "second"]));
    cx.simulate_keystrokes("down");
    cx.simulate_keystrokes("enter");
    root.read_with(cx, |root, _| {
        assert_eq!(root.selected, Some(("mac".into(), "first".into())));
    });
    cx.update(|window, cx| {
        root.update(cx, |root, cx| {
            window.focus(&root.focus);
            cx.notify();
        });
    });
    root.update(cx, |root, _| {
        assert!(!root.activity.held);
        assert_eq!(ids(root), ["second", "first"]);
    });
}

#[ev_gui::test]
fn rendered_review_row_routes_to_archives(cx: &mut TestAppContext) {
    let mut reviewed = session("reviewed", "alpha", 1);
    reviewed.review = Some(ev_client::ArchiveReview::default());
    let (root, cx) = feed_window(cx, vec![reviewed]);
    cx.update(|window, cx| window.draw(cx).clear());
    let at = cx.debug_bounds("mac/reviewed").unwrap().center();
    cx.simulate_click(at, ev_gui::Modifiers::default());
    root.read_with(cx, |root, _| {
        assert!(matches!(root.page, Some(super::super::Page::Archive(_))));
        assert!(root.selected.is_none());
        assert_eq!(root.sidebar_cursor, Some(("mac".into(), "reviewed".into())));
    });
}

#[ev_gui::test]
fn machine_filter_preserves_branch_collapse_and_child_preview(cx: &mut TestAppContext) {
    let mut sessions = vec![session("parent", "alpha", 2)];
    sessions.extend((0..6).map(|n| child(&format!("child-{n}"), "alpha", 1, "parent")));
    let (root, cx) = feed_window(cx, sessions);
    root.update(cx, |root, cx| {
        root.session_filter_event(&Event::Machine(Some("mac".into())), cx);
        assert_eq!(ids(root), ["parent"]);
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let toggle = cx.debug_bounds("kids/mac/parent").unwrap();
    cx.simulate_click(toggle.center(), ev_gui::Modifiers::default());
    let toggle = cx
        .debug_bounds("kids/mac/parent")
        .expect("machine scope keeps fold control");
    root.update(cx, |root, _| assert_eq!(ids(root).len(), 4));
    let more = cx.debug_bounds("children-more/mac/parent").unwrap();
    cx.simulate_click(more.center(), ev_gui::Modifiers::default());
    root.update(cx, |root, _| assert_eq!(ids(root).len(), 7));
    cx.simulate_click(toggle.center(), ev_gui::Modifiers::default());
    root.update(cx, |root, _| assert_eq!(ids(root), ["parent"]));
    assert!(cx.debug_bounds("children-more/mac/parent").is_none());
    let toggle = cx.debug_bounds("kids/mac/parent").unwrap();
    cx.simulate_click(toggle.center(), ev_gui::Modifiers::default());
    root.update(cx, |root, cx| {
        assert_eq!(ids(root).len(), 7);
        root.session_filter_event(&Event::Machine(None), cx);
        assert_eq!(ids(root).len(), 7);
    });
}

#[ev_gui::test]
fn filtered_results_show_children_without_an_ignored_fold_control(cx: &mut TestAppContext) {
    let child = child("child", "alpha", 1, "parent");
    let (root, cx) = feed_window(cx, vec![session("parent", "alpha", 2), child]);
    root.update(cx, |root, cx| {
        root.session_filter_event(&Event::Project(Some("\0project:alpha".into())), cx);
    });
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(cx.debug_bounds("mac/child").is_some());
    assert!(cx.debug_bounds("kids/mac/parent").is_none());
    root.update(cx, |root, cx| {
        root.session_filter_event(&Event::Project(None), cx);
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let toggle = cx.debug_bounds("kids/mac/parent").unwrap();
    assert!(cx.debug_bounds("mac/child").is_none());
    cx.simulate_click(toggle.center(), ev_gui::Modifiers::default());
    assert!(cx.debug_bounds("mac/child").is_some());
}

#[ev_gui::test]
fn machine_scope_keeps_search_and_project_matches_auto_expanded(cx: &mut TestAppContext) {
    let mut sessions = vec![session("parent", "alpha", 2)];
    sessions.extend((0..6).map(|n| child(&format!("child-{n}"), "alpha", 1, "parent")));
    let (root, cx) = feed_window(cx, sessions);
    for filter in [
        Event::Query("mac".into()),
        Event::Project(Some("\0project:alpha".into())),
    ] {
        root.update(cx, |root, cx| {
            root.session_filter_event(&Event::Machine(Some("mac".into())), cx);
            root.session_filter_event(&filter, cx);
            assert_eq!(ids(root).len(), 7);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("kids/mac/parent").is_none());
        assert!(cx.debug_bounds("children-more/mac/parent").is_none());
        root.update(cx, |root, cx| {
            root.session_filter_event(&Event::Query(String::new()), cx);
            root.session_filter_event(&Event::Project(None), cx);
        });
    }
}

#[test]
fn machine_scoped_reveal_expands_overflow_under_a_cross_machine_parent() {
    let mut cx = TestAppContext::single();
    let mut parent = child("parent", "alpha", 2, "origin");
    parent.parent.as_mut().unwrap().machine = "xps".into();
    let mut sessions = vec![parent];
    sessions.extend((0..6).map(|n| child(&format!("child-{n}"), "alpha", n + 3, "parent")));
    let root = root(&mut cx, sessions);
    root.update(&mut cx, |root, _| {
        let machines = root.machines.as_mut().unwrap();
        let mut remote = machines[0].clone();
        remote.server.machine = "xps".into();
        *remote.sessions_mut().unwrap() = vec![session("origin", "alpha", 1)];
        machines.push(remote);
        root.activity.machine = Some("mac".into());
        root.reveal("mac", "child-5");
        assert!(ids(root).contains(&"child-5".into()));
    });
}

#[test]
fn reveal_keeps_each_compatible_filter() {
    let mut cx = TestAppContext::single();
    let root = root(&mut cx, vec![session("wanted", "alpha", 1)]);
    root.update(&mut cx, |root, _| {
        let filters = &mut root.activity;
        filters.machine = Some("mac".into());
        filters.project = Some("\0project:alpha".into());
        filters.query = "missing".into();
        root.reveal("mac", "wanted");
        let filters = &root.activity;
        assert_eq!(filters.query, "");
        assert_eq!(filters.machine.as_deref(), Some("mac"));
        assert_eq!(filters.project.as_deref(), Some("\0project:alpha"));
    });
}

#[test]
fn matching_child_is_reachable_when_its_parent_does_not_match() {
    let mut cx = TestAppContext::single();
    let child = child("child", "beta", 10, "parent");
    let root = root(&mut cx, vec![session("parent", "alpha", 90), child]);
    root.update(&mut cx, |root, _| {
        root.activity.project = Some("\0project:beta".into());
        assert!(ids(root).is_empty(), "a child follows the root project");
        root.activity.project = None;
        root.activity.query = "child".into();
        assert_eq!(ids(root), ["child"]);
        root.reveal("mac", "parent");
        assert_eq!(root.activity.query, "");
        assert_eq!(ids(root), ["parent"]);
    });
}

#[test]
fn filtered_feed_preserves_archive_ownership_and_reveals_matching_children() {
    let mut cx = TestAppContext::single();
    let mut archived = session("archived", "alpha", 90);
    archived.status = "closed".into();
    let agent = child("agent", "beta", 30, "archived");
    let mut fork = session("fork", "beta", 20);
    fork.fork = Some(ev_protocol::Fork {
        session: "archived".into(),
        seq: 3,
    });
    let child = child("child", "beta", 10, "parent");
    let root = root(
        &mut cx,
        vec![archived, agent, fork, session("parent", "beta", 40), child],
    );
    root.update(&mut cx, |root, _| {
        root.activity.project = Some("\0project:beta".into());
        let found = ids(root);
        assert!(
            !found.contains(&"agent".into()),
            "archived delegate must stay hidden"
        );
        assert!(
            found.contains(&"fork".into()),
            "independent fork stays live"
        );
        assert!(
            found.contains(&"child".into()),
            "matching child must be visible"
        );
        assert!(root.unfolded.is_empty());
    });
}

#[test]
fn active_child_promotes_its_branch_without_duplicating_it() {
    let mut cx = TestAppContext::single();
    let mut child = child("child", "beta", 80, "parent");
    child.status = "running".into();
    let root = root(
        &mut cx,
        vec![
            session("parent", "alpha", 90),
            child,
            session("recent", "beta", 1),
        ],
    );
    root.update(&mut cx, |root, _| {
        assert_eq!(ids(root), ["parent", "recent"]);
        root.unfolded.insert(("mac".into(), "parent".into()));
        assert_eq!(ids(root), ["parent", "child", "recent"]);
    });
}

#[test]
fn held_order_remaps_refreshed_rows_and_release_promotes_activity() {
    let mut cx = TestAppContext::single();
    let root = root(
        &mut cx,
        vec![session("old", "alpha", 90), session("new", "beta", 10)],
    );
    root.update(&mut cx, |root, cx| {
        assert_eq!(ids(root), ["new", "old"]);
        root.hold_session_order(true, cx);
        let mut replacement = root.machines.clone();
        let sessions = replacement.as_mut().unwrap()[0].sessions_mut().unwrap();
        sessions.iter_mut().find(|s| s.id == "old").unwrap().status = "running".into();
        sessions.reverse();
        root.replace_listing(replacement);
        assert_eq!(ids(root), ["new", "old"]);
        root.hold_session_order(false, cx);
        assert_eq!(ids(root), ["old", "new"]);
    });
}

#[test]
fn filtered_new_refuses_incompatible_or_offline_scope_without_creating_draft() {
    let mut cx = TestAppContext::single();
    let root = root(&mut cx, vec![session("one", "alpha", 1)]);
    root.update(&mut cx, |root, cx| {
        root.archive_review = Some(cx.new(|cx| {
            crate::archive_review::Review::new("Retain pending review", "", None, 0, cx)
        }));
        root.activity.project = Some("\0project:alpha".into());
        root.activity.machine = Some("missing".into());
        root.session_filter_event(&Event::New, cx);
        assert!(root.new_session.is_none());
        assert!(
            root.archive_review.is_some(),
            "failed navigation must retain the pending archive review"
        );
        root.activity.machine = Some("mac".into());
        root.session_filter_event(&Event::New, cx);
        assert!(
            root.new_session.is_none(),
            "missing project catalog must not become an unseeded draft"
        );
    });
}

#[test]
fn keyboard_and_pointer_holds_are_independent() {
    let mut cx = TestAppContext::single();
    let root = root(&mut cx, vec![session("one", "alpha", 1)]);
    root.update(&mut cx, |root, cx| {
        root.sidebar_keyboard = true;
        root.hold_session_order(true, cx);
        root.hold_session_order(false, cx);
        assert!(root.activity.held);
        root.sidebar_keyboard = false;
        root.update_session_hold(cx);
        assert!(!root.activity.held);
    });
}

#[test]
fn anchor_follows_identity_when_another_session_is_promoted() {
    let mut cx = TestAppContext::single();
    let root = root(
        &mut cx,
        vec![
            session("a", "alpha", 10),
            session("b", "alpha", 20),
            session("c", "beta", 30),
        ],
    );
    root.update(&mut cx, |root, _| {
        let rows = root.session_list_rows(None).0;
        root.splice_side(rows);
        root.sidebar_list.scroll_to(ListOffset {
            item_ix: 1,
            offset_in_item: px(7.),
        });
        let mut replacement = root.machines.clone();
        let sessions = replacement.as_mut().unwrap()[0].sessions_mut().unwrap();
        sessions.iter_mut().find(|s| s.id == "c").unwrap().status = "running".into();
        sessions.reverse();
        root.replace_listing(replacement);
        let rows = root.session_list_rows(None).0;
        root.splice_side(rows);
        let top = root.sidebar_list.logical_scroll_top();
        assert_eq!(ids(root)[top.item_ix], "b");
        assert_eq!(top.offset_in_item, px(7.));
    });
}

#[ev_gui::test]
fn remote_descendants_and_machine_pages_follow_parent_moves(cx: &mut TestAppContext) {
    let root = root(
        cx,
        vec![
            session("parent", "alpha", 1),
            child("worker", "ignored", 2, "parent"),
        ],
    );
    root.update(cx, |root, cx| {
        let mut machines = root.machines.clone().unwrap();
        machines[0].work_projects = Ok([("alpha", "Research"), ("beta", "Delivery")]
            .map(|(id, name)| ev_client::WorkProject {
                id: id.into(),
                name: name.into(),
                archived: false,
                description: None,
            })
            .into());
        let mut remote = machines[0].clone();
        remote.server.machine = "remote".into();
        remote.work_projects = Ok(Vec::new());
        remote.sessions = Ok(vec![
            child("remote-worker", "", 3, "worker"),
            child("nested-worker", "", 4, "remote-worker"),
        ]
        .into());
        machines.push(remote);
        root.take_listing(Ok(machines), cx);
        root.show_machine("remote", cx);
        let super::super::Page::Machine(page) = root.page.as_ref().unwrap() else {
            panic!("machine page")
        };
        let page = page.clone();
        for (id, label) in [("alpha", "Research"), ("beta", "Delivery")] {
            if id == "beta" {
                root.listed_mut(&("mac".into(), "parent".into()))
                    .unwrap()
                    .project_id = Some(id.into());
                root.refresh_machine_page(cx);
            }
            root.sync_session_filters(cx);
            assert!(
                !root
                    .session_filters
                    .read(cx)
                    .projects
                    .iter()
                    .any(|(key, _)| key == "\0project:ignored")
            );
            root.activity.project = Some(format!("\0project:{id}"));
            root.activity.query = label.into();
            assert_eq!(
                ids(root),
                ["parent", "worker", "remote-worker", "nested-worker"]
            );
            root.activity.machine = Some("remote".into());
            assert_eq!(ids(root), ["remote-worker", "nested-worker"]);
            let reveal = Reveal::Project(format!("\0project:{id}"));
            assert_eq!(root.session_list_rows(Some(&reveal)).1, Some(0));
            root.activity.machine = None;
            let nested = root
                .listed(&("remote".into(), "nested-worker".into()))
                .unwrap();
            // the visible page excludes both its immediate and outermost parent.
            let groups = page.read(cx).session_groups(&[nested]);
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].0, label);
            assert_eq!(groups[0].1[0].id, "nested-worker");
        }
        let mut machines = root.machines.clone().unwrap();
        machines[0]
            .sessions_mut()
            .unwrap()
            .retain(|s| s.id != "parent");
        machines[0]
            .work_projects
            .as_mut()
            .unwrap()
            .push(ev_client::WorkProject {
                id: "ignored".into(),
                name: "Remaining parent".into(),
                archived: false,
                description: None,
            });
        root.take_listing(Ok(machines), cx);
        let nested = root
            .listed(&("remote".into(), "nested-worker".into()))
            .unwrap();
        assert_eq!(
            page.read(cx).session_groups(&[nested])[0].0,
            "Remaining parent"
        );
        let mut machines = root.machines.clone().unwrap();
        machines[0].sessions_mut().unwrap().clear();
        root.take_listing(Ok(machines), cx);
        let nested = root
            .listed(&("remote".into(), "nested-worker".into()))
            .unwrap();
        assert_eq!(page.read(cx).session_groups(&[nested])[0].0, "Unassigned");
    });
}
