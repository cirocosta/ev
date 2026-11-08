use std::collections::HashSet;

use ev_client::SessionInfo;
use ev_gui::{AppContext as _, Modifiers, TestAppContext};

use super::*;
use crate::root::Root;
use crate::root::fixture;
use crate::root::sidebar::Side;

// one creation time: the sidebar breaks the tie by id.
const AT: &str = "2026-01-01T00:00:00Z";

fn session(id: &str, parent: Option<&str>, fork: Option<&str>) -> SessionInfo {
    serde_json::from_value(serde_json::json!({
        "id": id, "cwd": "/tmp/family", "repo": "host/family", "title": id,
        "project_id": "family",
        "status": "idle", "updated": AT, "created": AT,
        "parent": parent.map(|p| serde_json::json!({"session": p, "machine": "mac", "call": "c"})),
        "fork": fork.map(|p| serde_json::json!({"session": p, "seq": 3})),
    }))
    .unwrap()
}

fn on_mac(sessions: &[SessionInfo]) -> Vec<Entry<'_>> {
    sessions.iter().map(|s| ("mac", s)).collect()
}

fn seen() -> Seen {
    Seen::new(fixture::at(150))
}

/// Every conversation the trees show, with every branch open.
fn walk_open<'a>(forest: &mut Forest<'a>) -> Vec<(&'a str, u8, usize)> {
    forest.open = (0..forest.entries.len()).collect();
    let mut rows = Vec::new();
    for root in forest.roots().collect::<Vec<_>>() {
        let root = forest.find(root).unwrap();
        forest.walk(root, |n| {
            rows.push((n.entry.1.id.as_str(), n.depth, n.descendants));
        });
    }
    rows
}

/// A root with a subagent that delegated again, a fork, and a fork of
/// the fork.
fn family() -> Vec<SessionInfo> {
    vec![
        session("root", None, None),
        session("agent", Some("root"), None),
        session("deep", Some("agent"), None),
        session("fork", None, Some("root")),
        session("refork", None, Some("fork")),
    ]
}

#[test]
fn cache_reuses_exclusive_places_after_readdressing_reordering_and_machine_change() {
    let first = family();
    let second = first.clone();
    let all = on_mac(&first);
    let seen = seen();
    let mut cache = Cache::default();
    let (places, scope, strings, shape, marks) = {
        let forest = cache.forest(None, &all, &seen, 1).unwrap();
        (
            Rc::as_ptr(&forest.places),
            forest.places.scope.as_ptr(),
            forest
                .places
                .scope
                .iter()
                .map(|(m, _)| m.as_ptr())
                .collect::<Vec<_>>(),
            Rc::as_ptr(&forest.shape),
            Rc::as_ptr(&forest.marks),
        )
    };
    {
        let hit = cache.forest(None, &all, &seen, 1).unwrap();
        assert_eq!(Rc::as_ptr(&hit.places), places);
        assert_eq!(Rc::as_ptr(&hit.shape), shape);
        assert_eq!(Rc::as_ptr(&hit.marks), marks);
    }
    let mut reversed = on_mac(&second);
    reversed.reverse();
    let remote: Vec<_> = second.iter().map(|s| ("xps", s)).collect();
    for (generation, entries) in [on_mac(&second), reversed, remote].into_iter().enumerate() {
        let mut kept = cache
            .forest(None, &entries, &seen, generation as u64 + 2)
            .unwrap();
        assert_eq!(Rc::as_ptr(&kept.places), places);
        assert_eq!(kept.places.scope.as_ptr(), scope);
        assert_eq!(
            kept.places
                .scope
                .iter()
                .map(|(m, _)| m.as_ptr())
                .collect::<Vec<_>>(),
            strings
        );
        if generation == 0 {
            assert_eq!(Rc::as_ptr(&kept.shape), shape);
        }
        for &entry in &all {
            assert_eq!(kept.find(entry), None);
        }
        for (index, &entry) in entries.iter().enumerate() {
            assert_eq!(kept.find(entry), Some(index));
        }
        let mut fresh = Forest::new(&entries, &seen).unwrap();
        assert_eq!(walk_open(&mut kept), walk_open(&mut fresh));
        if generation == 2 {
            assert!(!kept.places.at.contains_key("mac"));
        }
    }
}

#[test]
fn exclusive_places_refill_complete_scopes_and_keep_machine_and_duplicate_identity() {
    let sessions = family();
    let root = &sessions[0];
    let child = &sessions[1];
    let first = [
        ("long-machine", root),
        ("long-machine", child),
        ("xps", root),
        ("xps", child),
        ("long-machine", root),
    ];
    let shorter = [
        ("m", root),
        ("m", child),
        ("xps", root),
        ("xps", child),
        ("m", root),
    ];
    let shrunk = [("xps", root), ("xps", child)];
    let seen = seen();
    let mut cache = Cache::default();
    let places = {
        let forest = cache.forest(None, &first, &seen, 1).unwrap();
        assert_eq!(forest.find(("long-machine", root)), Some(4));
        assert_eq!(forest.find(("xps", root)), Some(2));
        Rc::as_ptr(&forest.places)
    };
    for (generation, entries) in [shorter.as_slice(), shrunk.as_slice(), shorter.as_slice()]
        .into_iter()
        .enumerate()
    {
        let forest = cache
            .forest(None, entries, &seen, generation as u64 + 2)
            .unwrap();
        assert_eq!(Rc::as_ptr(&forest.places), places);
        assert_eq!(forest.places.scope.len(), entries.len());
        for ((name, at), &(machine, session)) in forest.places.scope.iter().zip(entries) {
            assert_eq!(name, machine);
            assert_eq!(*at, address(session));
        }
        let mut fresh = Forest::new(entries, &seen).unwrap();
        let mut kept = forest;
        for &entry in entries {
            assert_eq!(kept.find(entry), fresh.find(entry));
        }
        assert_eq!(walk_open(&mut kept), walk_open(&mut fresh));
        assert!(!kept.places.at.contains_key("long-machine"));
        if generation == 1 {
            assert!(!kept.places.at.contains_key("m"));
            assert_eq!(kept.places.at["xps"].len(), 2);
        }
    }
    assert!(cache.forest(None, &[("xps", root)], &seen, 6).is_none());
    assert_eq!(cache.0.len(), 0);
    assert!(cache.forest(None, &[], &seen, 7).is_none());
    assert_eq!(cache.0.len(), 0);
}

#[test]
fn cache_keeps_aliased_places_unchanged_for_old_forests() {
    for reorder in [false, true] {
        let first = family();
        let second = first.clone();
        let all = on_mac(&first);
        let mut current = on_mac(&second);
        if reorder {
            current.reverse();
        }
        let seen = seen();
        let mut cache = Cache::default();
        let mut old = cache.forest(None, &all, &seen, 1).unwrap();
        let mut new = cache.forest(None, &current, &seen, 2).unwrap();
        assert!(!Rc::ptr_eq(&old.places, &new.places));
        for (index, &entry) in all.iter().enumerate() {
            assert_eq!(old.find(entry), Some(index));
            assert_eq!(new.find(entry), None);
        }
        for (index, &entry) in current.iter().enumerate() {
            assert_eq!(new.find(entry), Some(index));
            assert_eq!(old.find(entry), None);
        }
        assert_eq!(
            walk_open(&mut old),
            walk_open(&mut Forest::new(&all, &seen).unwrap())
        );
        assert_eq!(
            walk_open(&mut new),
            walk_open(&mut Forest::new(&current, &seen).unwrap())
        );
    }
}

#[ev_gui::test]
fn listing_refresh_retains_both_global_feed_scopes(cx: &mut TestAppContext) {
    let root = cx.new(|cx| {
        let mut root = crate::root::fixture::root(seen(), cx);
        root.machines = Ok(fixture::listing(family().into_iter()));
        root
    });
    root.update(cx, |root, _| {
        root.session_list_rows(None);
        assert_eq!(root.forests.0.len(), 2);
        let mut machines = root.machines.clone().unwrap();
        machines[0].sessions_mut().unwrap().reverse();
        root.replace_listing(Ok(machines));
        assert_eq!(
            root.forests.0.len(),
            2,
            "the filtered scope is global, not a removed machine"
        );
        let (rows, _) = root.session_list_rows(None);
        assert_eq!(rows.len(), 3);
        assert_eq!(root.forests.0.len(), 2);
    });
}

#[ev_gui::test]
fn activity_rank_changes_reuse_ownership_shape_without_freezing_display_order(
    cx: &mut TestAppContext,
) {
    let root = cx.new(|cx| {
        let mut root = crate::root::fixture::root(seen(), cx);
        let mut sessions = family();
        sessions.push(session("other", None, None));
        let mut closed = session("archive", None, None);
        closed.status = "closed".into();
        sessions.push(closed);
        root.machines = Ok(fixture::listing(sessions.into_iter()));
        root
    });
    root.update(cx, |root, _| {
        assert_eq!(
            feed_sessions(root),
            [
                ("root".into(), 0),
                ("fork".into(), 0),
                ("other".into(), 0),
                ("refork".into(), 0)
            ]
        );
        let shape = root
            .forests
            .0
            .iter()
            .find(|scope| scope.scope.is_none())
            .unwrap()
            .shape
            .clone();
        let mut machines = root.machines.clone().unwrap();
        machines[0]
            .sessions_mut()
            .unwrap()
            .iter_mut()
            .find(|s| s.id == "other")
            .unwrap()
            .status = "running".into();
        root.replace_listing(Ok(machines));
        assert_eq!(
            feed_sessions(root),
            [
                ("other".into(), 0),
                ("root".into(), 0),
                ("fork".into(), 0),
                ("refork".into(), 0)
            ]
        );
        let current = root
            .forests
            .0
            .iter()
            .find(|scope| scope.scope.is_none())
            .unwrap();
        assert!(
            Rc::ptr_eq(&shape, &current.shape),
            "rank does not change archive ownership topology"
        );
    });
}

#[test]
fn delegated_children_nest_but_forks_are_independent() {
    let sessions = family();
    let all = on_mac(&sessions);
    let mut forest = Forest::new(&all, &seen()).unwrap();
    assert_eq!(
        walk_open(&mut forest),
        [
            ("root", 0, 2),
            ("agent", 1, 1),
            ("deep", 2, 0),
            ("fork", 0, 0),
            ("refork", 0, 0),
        ]
    );
    // a listing without origins needs no forest.
    let plain = [session("a", None, None), session("b", None, None)];
    assert!(Forest::new(&on_mac(&plain), &seen()).is_none());
}

#[test]
fn archived_origin_frees_independent_branches_but_keeps_its_subagents() {
    let mut sessions = [
        session("root", None, None),
        session("agent", Some("root"), None),
        session("fork", None, Some("agent")),
        session("nested", Some("fork"), None),
    ];
    sessions[0].status = "closed".into();
    let all = on_mac(&sessions);
    let mut forest = Forest::new(&all, &seen()).unwrap();
    let roots: Vec<&str> = forest.roots().map(|(_, s)| s.id.as_str()).collect();
    assert_eq!(roots, ["root", "fork"]);
    assert_eq!(forest.shape.gone, [true, true, false, false]);
    let mut gone = Vec::new();
    forest.open = (0..forest.entries.len()).collect();
    forest.walk(0, |n| gone.push(n.origin_gone));
    assert_eq!(gone, [false, true], "the open subagent is archived with it");
}

#[test]
fn missing_origins_and_cycles_never_hide_or_duplicate_conversations() {
    let sessions = [
        session("b", Some("a"), None),
        session("a", None, Some("b")),
        session("tree", Some("b"), None),
        session("self", None, Some("self")),
        session("orphan", None, Some("missing")),
    ];
    for all in [
        on_mac(&sessions),
        on_mac(&sessions).into_iter().rev().collect(),
    ] {
        let mut forest = Forest::new(&all, &seen()).unwrap();
        let roots: HashSet<&str> = forest.roots().map(|(_, s)| s.id.as_str()).collect();
        assert_eq!(roots, HashSet::from(["a", "self", "orphan"]));
        let shown: Vec<&str> = walk_open(&mut forest).into_iter().map(|r| r.0).collect();
        assert_eq!(shown.len(), sessions.len());
        assert_eq!(shown.iter().collect::<HashSet<_>>().len(), sessions.len());
    }
}

#[test]
fn deep_chains_share_the_last_level() {
    let sessions: Vec<SessionInfo> = (0..40)
        .map(|i| {
            let parent = (i > 0).then(|| format!("s{}", i - 1));
            session(&format!("s{i}"), parent.as_deref(), None)
        })
        .collect();
    let all = on_mac(&sessions);
    let mut forest = Forest::new(&all, &seen()).unwrap();
    let rows = walk_open(&mut forest);
    assert_eq!(rows.len(), 40);
    assert_eq!(rows[0], ("s0", 0, 39));
    assert!(rows[DEPTH as usize..].iter().all(|r| r.1 == DEPTH));
}

#[test]
fn ids_resolve_on_the_same_machine_first() {
    let sessions = [
        session("origin", None, None),
        session("origin", None, None),
        session("child", Some("origin"), None),
        session("remote", Some("origin-elsewhere"), None),
        session("origin-elsewhere", None, None),
    ];
    let all: Vec<Entry> = vec![
        ("mac", &sessions[0]),
        ("xps", &sessions[1]),
        ("xps", &sessions[2]),
        ("xps", &sessions[3]),
        ("mac", &sessions[4]),
    ];
    let forest = Forest::new(&all, &seen()).unwrap();
    // an id listed on two machines resolves on the child's machine; one
    // listed once resolves wherever it is.
    assert_eq!(forest.shape.parent, [None, None, Some(1), Some(4), None]);
}

#[test]
fn shared_session_addresses_keep_machine_identity_in_places_and_cache() {
    let origin = session("origin", None, None);
    let child = session("child", Some("origin"), None);
    let all = [("mac", &origin), ("xps", &origin), ("xps", &child)];
    let mut cache = Cache::default();
    let forest = cache.forest(None, &all, &seen(), 1).unwrap();
    assert_eq!(forest.find(all[0]), Some(0));
    assert_eq!(forest.find(all[1]), Some(1));
    assert_eq!(forest.shape.parent[2], Some(1));

    let moved = [("xps", &origin), ("mac", &origin), ("xps", &child)];
    let forest = cache.forest(None, &moved, &seen(), 1).unwrap();
    assert_eq!(forest.find(moved[0]), Some(0));
    assert_eq!(forest.find(moved[1]), Some(1));
    assert_eq!(forest.shape.parent[2], Some(0));
}

#[test]
fn folded_branches_carry_their_most_pressing_mark() {
    let mut sessions = family();
    sessions[2].status = "approval".into();
    sessions[4].status = "running".into();
    let all = on_mac(&sessions);
    let mut forest = Forest::new(&all, &seen()).unwrap();
    let mut folded = Vec::new();
    forest.walk(0, |n| folded.push((n.descendants, n.hidden)));
    assert_eq!(folded, [(2, Mark::Approval)]);
    let mut open = Vec::new();
    forest.unfold(&HashSet::from([("mac".into(), "root".into())]));
    forest.walk(0, |n| open.push((n.entry.1.id.as_str(), n.hidden)));
    assert_eq!(open, [("root", Mark::Quiet), ("agent", Mark::Approval),]);
}

#[test]
fn active_branch_work_takes_priority_over_a_failed_descendant() {
    let mut sessions = family();
    sessions[1].ended = Some(ev_client::Ended {
        turn: "old".into(),
        time: fixture::at(10),
        status: "error".into(),
        error: "boom".into(),
    });
    sessions[2].status = "running".into();
    let all = on_mac(&sessions);
    let forest = Forest::new(&all, &seen()).unwrap();
    forest.walk(0, |n| assert_eq!(n.hidden, Mark::Running));

    sessions[2].status = "idle".into();
    sessions[0].status = "running".into();
    let all = on_mac(&sessions);
    let forest = Forest::new(&all, &seen()).unwrap();
    forest.walk(0, |n| {
        assert_eq!(n.hidden, Mark::Failed);
        assert_eq!(
            attention::shown(attention::mark("mac", &sessions[0], None), n.hidden),
            Mark::Running
        );
    });
}

fn root_with(cx: &mut TestAppContext, sessions: Vec<SessionInfo>) -> ev_gui::Entity<Root> {
    cx.new(|cx| {
        let mut root = crate::root::fixture::root(seen(), cx);
        root.machines = Ok(fixture::listing(sessions.into_iter()));
        root
    })
}

/// The single feed's conversations, with their ancestry depth.
fn feed_sessions(root: &mut Root) -> Vec<(String, u8)> {
    let rows = root.session_list_rows(None).0;
    let machines = root.machines.as_ref().unwrap();
    rows.into_iter()
        .filter_map(|row| match row {
            Side::Session {
                at: (mi, si),
                depth,
                ..
            } => Some((
                machines[mi].sessions.as_deref().unwrap()[si].id.clone(),
                depth,
            )),
            _ => None,
        })
        .collect()
}

#[ev_gui::test]
fn reveal_unfolds_every_ancestor_in_the_root_project(cx: &mut TestAppContext) {
    let mut sessions = family();
    // a branch shows in its root's project, wherever it runs.
    sessions[2].project_id = Some("elsewhere".into());
    let root = root_with(cx, sessions);
    root.update(cx, |root, _| {
        root.reveal("mac", "deep");
        root.reveal("mac", "refork");
        for id in ["root", "agent"] {
            assert!(root.unfolded.contains(&("mac".into(), id.into())));
        }
        assert!(!root.activity.auto_expand_branches());
        assert_eq!(
            feed_sessions(root),
            [
                ("root".into(), 0),
                ("agent".into(), 1),
                ("deep".into(), 2),
                ("fork".into(), 0),
                ("refork".into(), 0),
            ]
        );
    });
}

#[ev_gui::test]
fn provenance_never_widens_what_archive_takes(cx: &mut TestAppContext) {
    let root = root_with(cx, family());
    root.update(cx, |root, _| {
        let owned: HashSet<String> = root
            .archive_tree(&("mac".into(), "root".into()))
            .into_iter()
            .map(|(key, _)| key.1)
            .collect();
        assert_eq!(
            owned,
            HashSet::from(["root".into(), "agent".into(), "deep".into()])
        );
    });
}

#[ev_gui::test]
fn live_fork_of_an_archived_origin_stays_listed_once(cx: &mut TestAppContext) {
    let mut sessions = family();
    sessions[0].status = "closed".into();
    let root = root_with(cx, sessions);
    root.update(cx, |root, _| {
        root.reveal("mac", "refork");
        let ids = |root: &mut Root| -> Vec<String> {
            feed_sessions(root).into_iter().map(|r| r.0).collect()
        };
        assert_eq!(
            ids(root),
            ["fork", "refork"],
            "the archived origin stays put"
        );
        let records: HashSet<_> = root
            .archive_records()
            .into_iter()
            .map(|r| r.session.id)
            .collect();
        assert_eq!(
            records,
            HashSet::from(["root".into(), "agent".into(), "deep".into()])
        );
        assert_eq!(
            ids(root),
            ["fork", "refork"],
            "Archives never duplicates live forks in the feed"
        );
    });
}

#[ev_gui::test]
fn child_overflow_keeps_hidden_attention_and_supports_mouse_and_keyboard(cx: &mut TestAppContext) {
    let mut sessions = vec![session("root", None, None)];
    sessions.extend((0..6).map(|n| session(&format!("child-{n}"), Some("root"), None)));
    let mut grandchild = session("grandchild", Some("child-5"), None);
    grandchild.status = "question".into();
    sessions.push(grandchild);
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = crate::root::fixture::root(seen(), cx);
        root.machines = Ok(fixture::listing(sessions.into_iter()));
        root.selected = Some(("mac".into(), "root".into()));
        root.unfolded.insert(("mac".into(), "root".into()));
        root
    });
    let draw = |cx: &mut ev_gui::VisualTestContext| {
        root.read_with(cx, |root, _| root.sidebar_view.clone())
            .update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| window.draw(cx).clear());
    };
    draw(cx);
    root.update(cx, |root, _| {
        assert_eq!(feed_sessions(root).len(), 4);
        assert!(matches!(
            root.side[0],
            Side::Session {
                hidden: Mark::Question,
                ..
            }
        ));
    });
    let more = cx.debug_bounds("children-more/mac/root").unwrap();
    cx.simulate_click(more.center(), Modifiers::default());
    draw(cx);
    root.update(cx, |root, _| assert_eq!(feed_sessions(root).len(), 7));
    cx.simulate_keystrokes("enter");
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse("enter").unwrap(),
    });
    draw(cx);
    root.update(cx, |root, _| {
        assert_eq!(feed_sessions(root).len(), 4);
        assert_eq!(root.selected, Some(("mac".into(), "root".into())));
    });
    cx.simulate_keystrokes("space");
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse("space").unwrap(),
    });
    draw(cx);
    root.update(cx, |root, _| assert_eq!(feed_sessions(root).len(), 7));
}

#[ev_gui::test]
fn folding_keeps_the_selection_and_shows_hidden_attention(cx: &mut TestAppContext) {
    let mut sessions = family();
    sessions[2].status = "question".into();
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = crate::root::fixture::root(seen(), cx);
        root.machines = Ok(fixture::listing(sessions.into_iter()));
        root.selected = Some(("mac".into(), "deep".into()));
        root.reveal("mac", "deep");
        root
    });
    let draw = |cx: &mut ev_gui::VisualTestContext| {
        let sidebar = root.read_with(cx, |root, _| root.sidebar_view.clone());
        sidebar.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| window.draw(cx).clear());
    };
    let drawn = |cx: &mut ev_gui::VisualTestContext| {
        root.read_with(cx, |root, _| {
            let machines = root.machines.as_ref().unwrap();
            root.side
                .iter()
                .filter_map(|row| match *row {
                    Side::Session {
                        at: (mi, si),
                        hidden,
                        ..
                    } => Some((
                        machines[mi].sessions.as_deref().unwrap()[si].id.clone(),
                        hidden,
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    draw(cx);
    // delegated children nest; independent forks remain visible alongside the root.
    assert_eq!(drawn(cx).len(), 5);
    let fold = cx.debug_bounds("kids/mac/root").expect("the root's toggle");
    cx.simulate_click(fold.center(), Modifiers::default());
    draw(cx);
    assert_eq!(
        drawn(cx),
        [
            ("root".into(), Mark::Question),
            ("fork".into(), Mark::Quiet),
            ("refork".into(), Mark::Quiet)
        ]
    );
    root.read_with(cx, |root, _| {
        assert_eq!(root.selected, Some(("mac".into(), "deep".into())));
    });
    cx.simulate_click(fold.center(), Modifiers::default());
    draw(cx);
    assert_eq!(drawn(cx).len(), 5, "the branch opens as it was");
}

#[ev_gui::test]
fn archived_forks_stay_with_the_archived(cx: &mut TestAppContext) {
    let mut sessions = family();
    sessions[4].fork = Some(ev_protocol::Fork {
        session: "root".into(),
        seq: 3,
    });
    sessions[4].status = "closed".into();
    let root = root_with(cx, sessions);
    root.update(cx, |root, _| {
        root.reveal("mac", "deep");
        root.unfolded.insert(("mac".into(), "fork".into()));
        assert_eq!(
            feed_sessions(root),
            [
                ("root".into(), 0),
                ("agent".into(), 1),
                ("deep".into(), 2),
                ("fork".into(), 0),
            ]
        );
        let rows = root.session_list_rows(None).0;
        let counts: Vec<_> = rows
            .iter()
            .filter_map(|row| match row {
                Side::Session { descendants, .. } if *descendants > 0 => Some(*descendants),
                _ => None,
            })
            .collect();
        assert_eq!(counts, [2, 1], "a count says what unfolding shows");
        assert_eq!(
            root.archive_records()
                .iter()
                .map(|r| r.session.id.as_str())
                .collect::<Vec<_>>(),
            ["refork"]
        );
    });
}

#[ev_gui::test]
fn a_machine_list_starts_branches_at_origins_it_lists(cx: &mut TestAppContext) {
    let root = root_with(cx, Vec::new());
    root.update(cx, |root, _| {
        let mut machines = fixture::listing([session("origin", None, None)].into_iter());
        let mut xps = machines[0].clone();
        xps.server.machine = "xps".into();
        xps.sessions = Ok(vec![session("child", Some("origin"), None)].into());
        machines.push(xps);
        root.machines = Ok(machines);
        root.reveal("xps", "child");
        assert_eq!(
            feed_sessions(root),
            [("origin".into(), 0), ("child".into(), 1)]
        );
        root.activity.machine = Some("xps".into());
        assert_eq!(
            feed_sessions(root),
            [("child".into(), 0)],
            "a filtered child stays reachable without its other-machine origin"
        );
    });
}

#[ev_gui::test]
fn replacing_the_listing_forgets_branches_no_longer_listed(cx: &mut TestAppContext) {
    let root = root_with(cx, family());
    root.update(cx, |root, _| {
        root.reveal("mac", "deep");
        root.unfolded.insert(("xps".into(), "elsewhere".into()));
        let mut machines = root.machines.clone();
        machines.as_mut().unwrap()[0]
            .sessions_mut()
            .unwrap()
            .retain(|s| s.id != "agent");
        root.replace_listing(machines);
        // a machine not listed now may be back with its branches.
        assert_eq!(
            root.unfolded,
            HashSet::from([
                ("mac".into(), "root".into()),
                ("xps".into(), "elsewhere".into()),
            ])
        );
    });
}

#[test]
fn a_repeated_listing_does_not_draw_the_first_tree_twice() {
    let sessions = [
        session("root", None, None),
        session("root", None, None),
        session("kid", Some("root"), None),
    ];
    let all = on_mac(&sessions);
    let mut forest = Forest::new(&all, &seen()).unwrap();
    // the kid nests under the first; the repeat draws as a row of its own.
    assert_eq!(
        walk_open(&mut forest),
        [("root", 0, 1), ("kid", 1, 0), ("root", 0, 0)]
    );
}

#[ev_gui::test]
fn kept_forests_follow_every_input(cx: &mut TestAppContext) {
    let mut sessions = family();
    // a finished turn the reader has not seen marks the fork unread.
    sessions[3].ended =
        serde_json::from_value(serde_json::json!({"time": AT, "status": "done"})).unwrap();
    sessions[4].status = "closed".into();
    let since = chrono::DateTime::parse_from_rfc3339("2025-01-01T00:00:00Z").unwrap();
    let root = cx.new(|cx| {
        let mut root = crate::root::fixture::root(Seen::new(since), cx);
        root.machines = Ok(fixture::listing(sessions.into_iter()));
        root.reveal("mac", "deep");
        root
    });
    let rows = |root: &mut Root| root.session_list_rows(None).0;
    // a change shows at once, as rows built without a kept forest show it.
    let changes = |root: &mut Root, change: &dyn Fn(&mut Root)| {
        let before = rows(root);
        change(root);
        let kept = rows(root);
        root.forests.0.clear();
        assert_eq!(kept, rows(root));
        assert_ne!(kept, before);
    };
    root.update(cx, |root, _| {
        rows(root);
        let shape = |root: &Root| root.forests.0[0].shape.clone();
        let first = shape(root);
        rows(root);
        assert!(
            Rc::ptr_eq(&first, &shape(root)),
            "an unchanged frame keeps it"
        );
        changes(root, &|root| {
            root.unfolded.remove(&("mac".into(), "root".into()));
        });
        // seeing a session moves its marks and keeps the trees.
        let before = rows(root);
        let fork = root.listed(&("mac".into(), "fork".into())).unwrap().clone();
        root.seen.mark("mac", &fork);
        let kept = rows(root);
        root.forests.0.clear();
        assert_eq!(kept, rows(root));
        assert_ne!(kept, before);
        let relist = |root: &mut Root, change: &dyn Fn(&mut [SessionInfo])| {
            let mut machines = root.machines.clone();
            change(machines.as_mut().unwrap()[0].sessions_mut().unwrap());
            root.replace_listing(machines);
        };
        // the same listing heard again, in another allocation.
        let before = rows(root);
        let trees = shape(root);
        for m in root.machines.as_mut().unwrap() {
            let sessions = m.sessions.as_deref().unwrap().clone();
            m.sessions = Ok(std::sync::Arc::new(sessions));
        }
        assert_eq!(before, rows(root));
        assert!(Rc::ptr_eq(&trees, &shape(root)), "the trees stand");
        root.forests.0.clear();
        assert_eq!(before, rows(root));
        // a listing that keeps every origin keeps the trees.
        let before = rows(root);
        relist(root, &|sessions| sessions[2].status = "approval".into());
        let kept = rows(root);
        root.forests.0.clear();
        assert_eq!(kept, rows(root));
        assert_ne!(kept, before);
        changes(root, &|root| {
            relist(root, &|sessions| sessions[3].status = "closed".into());
        });
        changes(root, &|root| {
            relist(root, &|sessions| sessions[2].parent = None);
        });
        changes(root, &|root| {
            relist(root, &|sessions| sessions[0].status = "closed".into());
        });
        // the same origin, no longer delegated: a fork of the archived
        // root stays out of its archive.
        changes(root, &|root| {
            relist(root, &|sessions| {
                let origin = sessions[1].parent.take().unwrap().session;
                sessions[1].fork = Some(ev_protocol::Fork {
                    session: origin,
                    seq: 3,
                });
            });
        });
        changes(root, &|root| {
            root.listed_mut(&("mac".into(), "deep".into()))
                .unwrap()
                .status = "idle".into();
        });
        changes(root, &|root| {
            root.activity.machine = Some("elsewhere".into());
        });
    });
}
