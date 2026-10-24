use std::collections::HashSet;

use ev_client::SessionInfo;
use gpui::{AppContext as _, Modifiers, TestAppContext};

use super::*;
use crate::root::fixture;
use crate::root::sidebar::{Archive, Group, Side};
use crate::root::{Key, Root};

// one creation time: the sidebar breaks the tie by id.
const AT: &str = "2026-01-01T00:00:00Z";

fn session(id: &str, parent: Option<&str>, fork: Option<&str>) -> SessionInfo {
    serde_json::from_value(serde_json::json!({
        "id": id, "cwd": "/tmp/family", "repo": "host/family", "title": id,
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
fn walk_open<'a>(forest: &Forest<'a>) -> Vec<(&'a str, u8, usize)> {
    let mut rows = Vec::new();
    for root in forest.roots().collect::<Vec<_>>() {
        let root = forest.find(root).unwrap();
        forest.walk(
            root,
            |_| true,
            |n| rows.push((n.entry.1.id.as_str(), n.depth, n.descendants)),
        );
    }
    rows
}

/// A root with a subagent that delegated again, a fork, and an aside
/// of the fork.
fn family() -> Vec<SessionInfo> {
    let mut aside = session("aside", None, Some("fork"));
    aside.aside = Some(
        serde_json::from_value(serde_json::json!({
            "policy": "fixed", "request_hash": "h", "display_cwd": "/tmp/family",
        }))
        .unwrap(),
    );
    vec![
        session("root", None, None),
        session("agent", Some("root"), None),
        session("deep", Some("agent"), None),
        session("fork", None, Some("root")),
        aside,
    ]
}

#[test]
fn branches_follow_listing_order_beneath_their_origin() {
    let sessions = family();
    let all = on_mac(&sessions);
    let forest = Forest::new(&all, &seen()).unwrap();
    assert_eq!(
        walk_open(&forest),
        [
            ("root", 0, 4),
            ("agent", 1, 1),
            ("deep", 2, 0),
            ("fork", 1, 1),
            ("aside", 2, 0),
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
    let forest = Forest::new(&all, &seen()).unwrap();
    let roots: Vec<&str> = forest.roots().map(|(_, s)| s.id.as_str()).collect();
    assert_eq!(roots, ["root", "fork"]);
    assert_eq!(forest.gone, [true, true, false, false]);
    let mut gone = Vec::new();
    forest.walk(0, |_| true, |n| gone.push(n.origin_gone));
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
        let forest = Forest::new(&all, &seen()).unwrap();
        let roots: HashSet<&str> = forest.roots().map(|(_, s)| s.id.as_str()).collect();
        assert_eq!(roots, HashSet::from(["a", "self", "orphan"]));
        let shown: Vec<&str> = walk_open(&forest).into_iter().map(|r| r.0).collect();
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
    let forest = Forest::new(&all, &seen()).unwrap();
    let rows = walk_open(&forest);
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
    assert_eq!(forest.parent, [None, None, Some(1), Some(4), None]);
}

#[test]
fn folded_branches_carry_their_most_pressing_mark() {
    let mut sessions = family();
    sessions[2].status = "approval".into();
    sessions[4].status = "running".into();
    let all = on_mac(&sessions);
    let forest = Forest::new(&all, &seen()).unwrap();
    let mut folded = Vec::new();
    forest.walk(0, |_| false, |n| folded.push((n.descendants, n.hidden)));
    assert_eq!(folded, [(4, Mark::Approval)]);
    let mut open = Vec::new();
    let root: Key = ("mac".into(), "root".into());
    forest.walk(
        0,
        |(m, s)| m == root.0 && s.id == root.1,
        |n| open.push((n.entry.1.id.as_str(), n.hidden)),
    );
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
    let machines = root.machines.as_ref().unwrap();
    root.side_rows(None)
        .0
        .into_iter()
        .filter(|row| row.indent.to_bits() == (2. * crate::root::sidebar::INDENT).to_bits())
        .filter_map(|row| match row.side {
            Side::Session {
                at: (mi, si),
                depth,
                ..
            } => Some((
                machines[mi].sessions.as_ref().unwrap()[si].id.clone(),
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
    sessions[2].repo = "host/elsewhere".into();
    let root = root_with(cx, sessions);
    root.update(cx, |root, _| {
        root.reveal("mac", "deep");
        root.reveal("mac", "aside");
        for id in ["root", "agent", "fork"] {
            assert!(root.unfolded.contains(&("mac".into(), id.into())));
        }
        assert!(root.opened.contains(&Group::project("host/family".into())));
        assert!(
            !root
                .opened
                .contains(&Group::project("host/elsewhere".into()))
        );
        assert_eq!(
            project_sessions(root),
            [
                ("root".into(), 0),
                ("agent".into(), 1),
                ("deep".into(), 2),
                ("fork".into(), 1),
                ("aside".into(), 2),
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
        root.reveal("mac", "aside");
        let ids = |root: &Root| -> Vec<String> {
            project_sessions(root).into_iter().map(|r| r.0).collect()
        };
        assert_eq!(
            ids(root),
            ["fork", "aside"],
            "the archived origin stays put"
        );
        root.archives
            .insert(Archive::Sessions(Group::project("host/family".into())));
        root.unfolded.insert(("mac".into(), "root".into()));
        root.unfolded.insert(("mac".into(), "agent".into()));
        assert_eq!(ids(root), ["fork", "aside", "root", "agent", "deep"]);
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
                        machines[mi].sessions.as_ref().unwrap()[si].id.clone(),
                        hidden,
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    draw(cx);
    // root, agent, deep, and the fork, whose aside stays folded.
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
