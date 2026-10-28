use std::collections::HashSet;

use ev_client::SessionInfo;
use gpui::{AppContext as _, Modifiers, TestAppContext};

use super::*;
use crate::root::Root;
use crate::root::fixture;
use crate::root::sidebar::INDENT;
use crate::root::sidebar::{Archive, Group, Side};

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
fn branches_follow_listing_order_beneath_their_origin() {
    let sessions = family();
    let all = on_mac(&sessions);
    let mut forest = Forest::new(&all, &seen()).unwrap();
    assert_eq!(
        walk_open(&mut forest),
        [
            ("root", 0, 4),
            ("agent", 1, 1),
            ("deep", 2, 0),
            ("fork", 1, 1),
            ("refork", 2, 0),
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
    assert_eq!(folded, [(4, Mark::Approval)]);
    let mut open = Vec::new();
    forest.unfold(&HashSet::from([("mac".into(), "root".into())]));
    forest.walk(0, |n| open.push((n.entry.1.id.as_str(), n.hidden)));
    assert_eq!(
        open,
        [
            ("root", Mark::Quiet),
            ("agent", Mark::Approval),
            ("fork", Mark::Running),
        ]
    );
    assert_eq!(forest.tally(&[all[0]]), (1, true));
}

fn root_with(cx: &mut TestAppContext, sessions: Vec<SessionInfo>) -> gpui::Entity<Root> {
    let (_, rx) = async_channel::bounded(1);
    cx.new(|cx| {
        let mut root = Root::with_feed(None, rx, seen(), cx);
        root.machines = Ok(fixture::listing(sessions.into_iter()));
        root
    })
}

/// The project rows' conversations, with their depth.
fn project_sessions(root: &Root) -> Vec<(String, u8)> {
    sessions_at(root, 2. * INDENT)
}

/// The conversations of rows at `indent`, with their depth: those of
/// Projects at two indents, those of a machine's list at three.
fn sessions_at(root: &Root, indent: f32) -> Vec<(String, u8)> {
    let machines = root.machines.as_ref().unwrap();
    root.side_rows(None)
        .0
        .into_iter()
        .filter(|row| row.indent.to_bits() == indent.to_bits())
        .filter_map(|row| match row.side {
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

#[gpui::test]
fn reveal_unfolds_every_ancestor_in_the_root_project(cx: &mut TestAppContext) {
    let mut sessions = family();
    // a branch shows in its root's project, wherever it runs.
    sessions[2].project_id = Some("elsewhere".into());
    let root = root_with(cx, sessions);
    root.update(cx, |root, _| {
        root.reveal("mac", "deep");
        root.reveal("mac", "refork");
        for id in ["root", "agent", "fork"] {
            assert!(root.unfolded.contains(&("mac".into(), id.into())));
        }
        assert!(
            root.opened
                .contains(&Group::project("\0project:family".into()))
        );
        assert!(
            !root
                .opened
                .contains(&Group::project("\0project:elsewhere".into()))
        );
        assert_eq!(
            project_sessions(root),
            [
                ("root".into(), 0),
                ("agent".into(), 1),
                ("deep".into(), 2),
                ("fork".into(), 1),
                ("refork".into(), 2),
            ]
        );
    });
}

#[gpui::test]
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

#[gpui::test]
fn live_fork_of_an_archived_origin_stays_listed_once(cx: &mut TestAppContext) {
    let mut sessions = family();
    sessions[0].status = "closed".into();
    let root = root_with(cx, sessions);
    root.update(cx, |root, _| {
        root.reveal("mac", "refork");
        let ids = |root: &Root| -> Vec<String> {
            project_sessions(root).into_iter().map(|r| r.0).collect()
        };
        assert_eq!(
            ids(root),
            ["fork", "refork"],
            "the archived origin stays put"
        );
        root.archives
            .insert(Archive::Sessions(Group::project("\0project:family".into())));
        root.unfolded.insert(("mac".into(), "root".into()));
        root.unfolded.insert(("mac".into(), "agent".into()));
        assert_eq!(ids(root), ["fork", "refork", "root", "agent", "deep"]);
    });
}

#[gpui::test]
fn folding_keeps_the_selection_and_shows_hidden_attention(cx: &mut TestAppContext) {
    let mut sessions = family();
    sessions[2].status = "question".into();
    let (_, rx) = async_channel::bounded(1);
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = Root::with_feed(None, rx, seen(), cx);
        root.machines = Ok(fixture::listing(sessions.into_iter()));
        root.selected = Some(("mac".into(), "deep".into()));
        root.reveal("mac", "deep");
        root
    });
    let draw = |cx: &mut gpui::VisualTestContext| {
        let sidebar = root.read_with(cx, |root, _| root.sidebar_view.clone());
        sidebar.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| window.draw(cx).clear());
    };
    let drawn = |cx: &mut gpui::VisualTestContext| {
        root.read_with(cx, |root, _| {
            let machines = root.machines.as_ref().unwrap();
            root.side
                .iter()
                .filter_map(|row| match row.side {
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
    // root, agent, deep, and the fork, whose own fork stays folded.
    assert_eq!(drawn(cx).len(), 4);
    let fold = cx.debug_bounds("kids/mac/root").expect("the root's toggle");
    cx.simulate_click(fold.center(), Modifiers::default());
    draw(cx);
    assert_eq!(drawn(cx), [("root".into(), Mark::Question)]);
    root.read_with(cx, |root, _| {
        assert_eq!(root.selected, Some(("mac".into(), "deep".into())));
        assert_eq!(
            root.spots.borrow().len(),
            1,
            "the folded root breathes for the question"
        );
    });
    cx.simulate_click(fold.center(), Modifiers::default());
    draw(cx);
    assert_eq!(drawn(cx).len(), 4, "the branch opens as it was");
}

#[gpui::test]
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
            project_sessions(root),
            [
                ("root".into(), 0),
                ("agent".into(), 1),
                ("deep".into(), 2),
                ("fork".into(), 1),
            ]
        );
        let rows = root.side_rows(None).0;
        let counts: Vec<_> = rows
            .iter()
            .filter_map(|row| match &row.side {
                Side::Session { descendants, .. } if *descendants > 0 => Some(*descendants),
                Side::Archived { label, .. } => {
                    assert_eq!(label, "1 archived");
                    None
                }
                Side::Project { count, .. } if row.indent.to_bits() == INDENT.to_bits() => {
                    assert_eq!(count.0, 4, "the project counts its live branches");
                    None
                }
                _ => None,
            })
            .collect();
        assert_eq!(counts, [3, 1], "a count says what unfolding shows");
        root.archives
            .insert(Archive::Sessions(Group::project("\0project:family".into())));
        assert_eq!(project_sessions(root).last(), Some(&("refork".into(), 0)));
    });
}

#[gpui::test]
fn a_machine_list_starts_branches_at_origins_it_lists(cx: &mut TestAppContext) {
    let root = root_with(cx, Vec::new());
    root.update(cx, |root, _| {
        let mut machines = fixture::listing([session("origin", None, None)].into_iter());
        let mut xps = machines[0].clone();
        xps.server.machine = "xps".into();
        xps.sessions = Ok(vec![session("child", Some("origin"), None)].into());
        machines.push(xps);
        root.machines = Ok(machines);
        root.opened_machines.extend(["mac".into(), "xps".into()]);
        root.reveal("xps", "child");
        root.opened.insert(Group {
            machine: Some("mac".into()),
            key: "\0project:family".into(),
        });
        assert_eq!(
            project_sessions(root),
            [("origin".into(), 0), ("child".into(), 1)]
        );
        assert_eq!(
            sessions_at(root, 3. * INDENT),
            [("origin".into(), 0), ("child".into(), 0)],
            "each machine lists its own conversations at the top"
        );
    });
}

#[gpui::test]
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

#[gpui::test]
fn kept_forests_follow_every_input(cx: &mut TestAppContext) {
    let mut sessions = family();
    // a finished turn the reader has not seen marks the fork unread.
    sessions[3].ended =
        serde_json::from_value(serde_json::json!({"time": AT, "status": "done"})).unwrap();
    sessions[4].status = "closed".into();
    let since = chrono::DateTime::parse_from_rfc3339("2025-01-01T00:00:00Z").unwrap();
    let (_, rx) = async_channel::bounded(1);
    let root = cx.new(|cx| {
        let mut root = Root::with_feed(None, rx, Seen::new(since), cx);
        root.machines = Ok(fixture::listing(sessions.into_iter()));
        root.reveal("mac", "deep");
        root
    });
    let rows = |root: &Root| root.side_rows(None).0;
    // a change shows at once, as rows built without a kept forest show it.
    let changes = |root: &mut Root, change: &dyn Fn(&mut Root)| {
        let before = rows(root);
        change(root);
        let kept = rows(root);
        root.forests.get_mut().clear();
        assert_eq!(kept, rows(root));
        assert_ne!(kept, before);
    };
    root.update(cx, |root, _| {
        rows(root);
        let shape = |root: &Root| root.forests.borrow().0[0].shape.clone();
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
        let trees = shape(root);
        let fork = root.listed(&("mac".into(), "fork".into())).unwrap().clone();
        root.seen.mark("mac", &fork);
        let kept = rows(root);
        assert!(Rc::ptr_eq(&trees, &shape(root)), "the trees stand");
        root.forests.get_mut().clear();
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
        root.forests.get_mut().clear();
        assert_eq!(before, rows(root));
        // a listing that keeps every origin keeps the trees.
        let before = rows(root);
        let trees = shape(root);
        relist(root, &|sessions| sessions[2].status = "approval".into());
        let kept = rows(root);
        assert!(Rc::ptr_eq(&trees, &shape(root)), "the trees stand");
        root.forests.get_mut().clear();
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
            root.archives
                .insert(Archive::Sessions(Group::project("\0project:family".into())));
        });
    });
}
