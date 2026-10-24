use super::*;
use crate::root::fixture;

fn session(id: &str, parent: Option<&str>, fork: Option<&str>) -> ev_client::SessionInfo {
    serde_json::from_value(serde_json::json!({
        "id": id, "cwd": "/tmp", "status": "idle", "updated": fixture::at(1),
        "parent": parent.map(|p| serde_json::json!({"session": p, "call": "fixture"})),
        "fork": fork.map(|p| serde_json::json!({"session": p, "seq": 3})),
    }))
    .unwrap()
}

fn entries(sessions: &[ev_client::SessionInfo]) -> Vec<Entry<'_>> {
    sessions.iter().map(|s| ("mac", s)).collect()
}

fn opened(sessions: &[ev_client::SessionInfo]) -> HashSet<Key> {
    sessions
        .iter()
        .map(|s| ("mac".into(), s.id.clone()))
        .collect()
}

#[test]
fn nested_rows_keep_continuous_guides_and_only_the_current_row_selected() {
    let sessions = [
        session("root", None, None),
        session("agent", Some("root"), None),
        session("deep", Some("agent"), None),
        session("fork", None, Some("root")),
    ];
    let seen = Seen::new(fixture::at(150));
    let all = entries(&sessions);
    let forest = Forest::new(&all, &seen, Some(&("mac".into(), "deep".into())));
    let rows = forest.rows(0, &opened(&sessions), &seen);
    assert_eq!(
        rows.iter().map(|r| r.gutter.depth).collect::<Vec<_>>(),
        [0, 1, 2, 1]
    );
    assert_eq!(
        rows.iter().map(|r| r.descendants).collect::<Vec<_>>(),
        [3, 1, 0, 0]
    );
    assert_eq!(
        rows.iter().map(|r| r.gutter.selected).collect::<Vec<_>>(),
        [false, false, true, false]
    );
    assert_eq!(rows[3].gutter.kind, Kind::Fork);
    assert_eq!(rows[0].gutter.before, 0);
    assert_eq!(rows[3].gutter.after, 0);
    for pair in rows.windows(2) {
        assert_eq!(pair[0].gutter.after, pair[1].gutter.before);
    }
    let changed = Forest::new(&all, &seen, Some(&("mac".into(), "fork".into())));
    let changed = changed.rows(0, &opened(&sessions), &seen);
    assert_eq!(
        changed
            .iter()
            .map(|r| r.gutter.selected)
            .collect::<Vec<_>>(),
        [false, false, false, true]
    );
}

#[test]
fn archived_ownership_promotes_independent_branches_but_not_agents() {
    let mut sessions = [
        session("root", None, None),
        session("agent", Some("root"), None),
        session("fork", None, Some("agent")),
        session("nested", Some("fork"), None),
    ];
    sessions[0].status = "closed".into();
    let seen = Seen::new(fixture::at(150));
    let all = entries(&sessions);
    let forest = Forest::new(&all, &seen, None);
    assert_eq!(forest.roots, [0, 2]);
    assert_eq!(forest.parents, [None, Some(0), None, Some(2)]);
    assert_eq!(forest.gone, [true, true, false, false]);
    assert_eq!(forest.rows(2, &opened(&sessions), &seen).len(), 2);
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
    let seen = Seen::new(fixture::at(150));
    for all in [
        entries(&sessions),
        entries(&sessions).into_iter().rev().collect(),
    ] {
        let forest = Forest::new(&all, &seen, None);
        let roots = forest
            .roots
            .iter()
            .map(|&i| forest.entries[i].1.id.as_str())
            .collect::<HashSet<_>>();
        assert_eq!(roots, HashSet::from(["a", "self", "orphan"]));
        let rows = forest
            .roots
            .iter()
            .flat_map(|&i| forest.rows(i, &opened(&sessions), &seen))
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), sessions.len());
        assert_eq!(
            rows.iter().map(|r| r.index).collect::<HashSet<_>>().len(),
            sessions.len()
        );
    }
}

#[test]
fn collapsed_attention_bubbles_pending_and_failed_work_but_not_quiet_completions() {
    let mut sessions = [
        session("root", None, None),
        session("agent", Some("root"), None),
        session("deep", Some("agent"), None),
    ];
    let seen = Seen::new(fixture::at(150));
    for (status, expected) in [
        ("approval", Mark::Approval),
        ("question", Mark::Question),
        ("running", Mark::Running),
        ("idle", Mark::Quiet),
    ] {
        sessions[2].status = status.into();
        let all = entries(&sessions);
        let forest = Forest::new(&all, &seen, None);
        let rows = forest.rows(0, &HashSet::new(), &seen);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].gutter.mark, expected);
        assert_eq!(rows[0].descendants, 2);
    }
    sessions[2].ended = Some(ev_client::Ended {
        turn: "t".into(),
        time: fixture::at(1),
        status: "failed".into(),
        error: "fixture failure".into(),
    });
    let all = entries(&sessions);
    let forest = Forest::new(&all, &seen, None);
    assert_eq!(
        forest.rows(0, &HashSet::new(), &seen)[0].gutter.mark,
        Mark::Failed
    );
}

#[test]
fn deep_chains_and_wide_families_have_bounded_geometry() {
    let seen = Seen::new(fixture::at(150));
    for chain in [true, false] {
        let sessions = (0..4000)
            .map(|i| {
                session(
                    &i.to_string(),
                    (i > 0)
                        .then(|| if chain { i - 1 } else { 0 })
                        .as_ref()
                        .map(ToString::to_string)
                        .as_deref(),
                    None,
                )
            })
            .collect::<Vec<_>>();
        let all = entries(&sessions);
        let forest = Forest::new(&all, &seen, None);
        let rows = forest.rows(0, &opened(&sessions), &seen);
        assert_eq!(rows.len(), 4000);
        assert_eq!(rows[0].descendants, 3999);
        assert!(
            rows.iter()
                .all(|r| r.gutter.lane() < LANES && r.gutter.before < 16 && r.gutter.after < 16)
        );
        assert_eq!(rows.last().unwrap().gutter.after, 0);
    }
}

#[test]
fn machine_local_scope_promotes_a_child_whose_origin_is_remote() {
    let sessions = [
        session("root", None, None),
        session("agent", Some("root"), None),
        session("fork", None, Some("agent")),
    ];
    let all = [
        ("mac", &sessions[0]),
        ("remote", &sessions[1]),
        ("remote", &sessions[2]),
    ];
    let seen = Seen::new(fixture::at(150));
    assert_eq!(Forest::new(&all, &seen, None).roots, [0]);
    assert_eq!(Forest::new(&all[1..], &seen, None).roots, [0]);
}

#[test]
fn gutter_indentation_matches_editor_steps_and_caps_deep_chains() {
    let sessions = (0..8)
        .map(|i| {
            session(
                &i.to_string(),
                (i > 0).then(|| (i - 1).to_string()).as_deref(),
                None,
            )
        })
        .collect::<Vec<_>>();
    let seen = Seen::new(fixture::at(150));
    let all = entries(&sessions);
    let forest = Forest::new(&all, &seen, None);
    let rows = forest.rows(0, &opened(&sessions), &seen);
    assert_eq!(
        rows.iter()
            .map(|row| row.gutter.width().to_bits())
            .collect::<Vec<_>>(),
        [20_f32, 34., 48., 62., 62., 62., 62., 62.].map(f32::to_bits)
    );
}

#[test]
fn quiet_and_running_work_have_no_attention_vertex() {
    for mark in [Mark::Quiet, Mark::Running] {
        assert_eq!(visible_mark(mark), Mark::Quiet);
    }
    for mark in [Mark::Approval, Mark::Question, Mark::Unread, Mark::Failed] {
        assert_eq!(visible_mark(mark), mark);
    }
}
