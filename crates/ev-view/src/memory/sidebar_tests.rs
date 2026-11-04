use super::*;
use ev_gui::{TestAppContext, VisualTestContext};

fn fact(id: &str, level: &str, scope: &str) -> Fact {
    Fact {
        id: id.into(),
        text: id.into(),
        level: level.into(),
        scope: scope.into(),
        ..Fact::default()
    }
}

fn uses(facts: &[Fact]) -> Vec<MemoryUse> {
    facts
        .iter()
        .map(|fact| MemoryUse {
            fact: fact.clone(),
            recalled: Some((0, 1)),
            written: None,
            action: String::new(),
        })
        .collect()
}

fn list(facts: Vec<Fact>) -> MemoryList {
    MemoryList {
        facts,
        ..MemoryList::default()
    }
}

fn panel(facts: Vec<Fact>) -> MemoryPanel {
    let mut panel = MemoryPanel::detached(crate::bench_client(), Scope::Session("s".into()));
    panel.uses = uses(&facts);
    panel.set_list(list(facts), vec![]);
    panel
}

fn visible(panel: &MemoryPanel) -> Vec<String> {
    let ids: Vec<_> = panel
        .parts()
        .iter()
        .filter_map(|part| match part {
            Part::Row(ix) => Some(panel.rows[*ix].fact.id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids.iter().collect::<HashSet<_>>().len(),
        ids.len(),
        "no duplicate rows"
    );
    ids
}

fn click(cx: &mut VisualTestContext, key: &GroupKey, control: &str) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    let bounds = cx
        .debug_bounds(key.id(control).leak())
        .expect("visible group control");
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
}

#[test]
fn groups_follow_ownership_in_deterministic_order_with_project_previews() {
    let mut facts = vec![
        fact("other-session", LEVEL_SESSION, "z"),
        fact("machine", LEVEL_MACHINE, "writer-machine"),
        fact("this-session", LEVEL_SESSION, "s"),
    ];
    for scope in ["b", "a"] {
        facts.extend((0..5).map(|i| fact(&format!("{scope}{i}"), LEVEL_PROJECT, scope)));
    }
    let panel = panel(facts);
    assert_eq!(
        panel
            .groups
            .iter()
            .map(|g| g.key.clone())
            .collect::<Vec<_>>(),
        [
            GroupKey::Project("a".into()),
            GroupKey::Project("b".into()),
            GroupKey::Machine,
            GroupKey::Session("s".into()),
            GroupKey::Session("z".into()),
        ]
    );
    assert_eq!(visible(&panel), ["a0", "a1", "a2", "b0", "b1", "b2"]);
    assert_eq!(
        panel
            .parts()
            .iter()
            .filter(|p| matches!(p, Part::GroupControls(_, 2)))
            .count(),
        2
    );
    assert_eq!(
        GroupKey::Session("s".into()).title(&panel.scope),
        "This session"
    );
}

#[test]
fn moved_facts_use_current_ownership_and_forgotten_facts_use_recalled_ownership() {
    let original = vec![
        fact("moved", LEVEL_PROJECT, "old"),
        fact("gone", LEVEL_PROJECT, "old"),
    ];
    let mut panel = panel(original);
    let moved = fact("moved", LEVEL_SESSION, "s");
    let mut gone = fact("gone", LEVEL_MACHINE, "");
    gone.forgotten = true;
    panel.set_list(list(vec![gone, moved]), vec![]);
    assert_eq!(
        panel
            .groups
            .iter()
            .map(|g| g.key.clone())
            .collect::<Vec<_>>(),
        [
            GroupKey::Project("old".into()),
            GroupKey::Session("s".into()),
        ]
    );
    assert_eq!(visible(&panel), ["gone"]);
    assert_eq!(
        panel
            .rows
            .iter()
            .find(|r| r.fact.id == "gone")
            .unwrap()
            .gone,
        Gone::Forgotten
    );
    assert_eq!(
        panel
            .rows
            .iter()
            .find(|r| r.fact.id == "moved")
            .unwrap()
            .gone,
        Gone::No
    );
}

#[ev_gui::test]
fn group_controls_are_independent_and_survive_live_updates(cx: &mut TestAppContext) {
    let facts: Vec<_> = ["a", "b"]
        .into_iter()
        .flat_map(|scope| (0..4).map(move |i| fact(&format!("{scope}{i}"), LEVEL_PROJECT, scope)))
        .collect();
    let a = GroupKey::Project("a".into());
    let b = GroupKey::Project("b".into());
    let (view, cx) = cx.add_window_view(|_, _| panel(facts.clone()));
    click(cx, &a, "more");
    view.read_with(cx, |p, _| {
        assert_eq!(visible(p), ["a0", "a1", "a2", "a3", "b0", "b1", "b2"]);
    });
    click(cx, &b, "group");
    view.update(cx, |p, cx| {
        let mut reordered = facts.clone();
        reordered.reverse();
        p.set_list(list(reordered), vec![]);
        let mut recalled = uses(&facts);
        recalled.rotate_left(1);
        p.set_uses(&recalled, cx);
    });
    view.read_with(cx, |p, _| {
        assert_eq!(visible(p).len(), 4);
        assert!(visible(p).iter().all(|id| id.starts_with('a')));
    });
    click(cx, &a, "fewer");
    view.read_with(cx, |p, _| assert_eq!(visible(p).len(), 3));
    click(cx, &b, "group");
    view.read_with(cx, |p, _| assert_eq!(visible(p).len(), 6));
    click(cx, &b, "more");
    view.read_with(cx, |p, _| assert_eq!(visible(p).len(), 7));
    click(cx, &b, "fewer");
    view.read_with(cx, |p, _| assert_eq!(visible(p).len(), 6));
}

#[ev_gui::test]
fn editing_a_hidden_row_survives_fewer_collapse_and_live_reorder(cx: &mut TestAppContext) {
    let facts: Vec<_> = (0..5)
        .map(|i| fact(&format!("a{i}"), LEVEL_PROJECT, "a"))
        .collect();
    let key = GroupKey::Project("a".into());
    let (view, cx) = cx.add_window_view(|_, _| panel(facts.clone()));
    click(cx, &key, "more");
    view.update(cx, |p, cx| p.start_edit("a4".into(), "unsaved draft", cx));
    let editor = view.read_with(cx, |p, _| p.editing.as_ref().unwrap().editor.clone());
    click(cx, &key, "fewer");
    view.read_with(cx, |p, _| assert_eq!(visible(p), ["a0", "a1", "a2", "a4"]));
    click(cx, &key, "group");
    view.read_with(cx, |p, _| assert_eq!(visible(p), ["a0", "a1", "a2", "a4"]));
    view.update(cx, |p, cx| {
        let mut reordered = facts;
        reordered.rotate_left(1);
        p.set_list(list(reordered.clone()), vec![]);
        p.set_uses(&uses(&reordered), cx);
    });
    view.read_with(cx, |p, cx| {
        assert_eq!(visible(p), ["a1", "a2", "a3", "a4"]);
        assert_eq!(p.editing.as_ref().unwrap().editor, editor);
        assert_eq!(editor.read(cx).text(), "unsaved draft");
    });
}

#[test]
fn standalone_pages_keep_the_forty_row_limit_and_show_all() {
    for (scope, level) in [
        (Scope::Project("a".into()), LEVEL_PROJECT),
        (Scope::Machine, LEVEL_MACHINE),
    ] {
        let mut panel = MemoryPanel::detached(crate::bench_client(), scope);
        panel.set_list(
            list(
                (0..45)
                    .map(|i| fact(&format!("f{i}"), level, "a"))
                    .collect(),
            ),
            vec![],
        );
        assert!(panel.groups.is_empty());
        assert_eq!(visible(&panel).len(), 40);
        assert!(panel.parts().contains(&Part::More(5)));
        panel.all = true;
        assert_eq!(visible(&panel).len(), 45);
        assert!(!panel.parts().iter().any(|p| matches!(p, Part::More(_))));
    }
}

#[test]
fn more_counts_hidden_facts_not_already_visible_mutation_feedback() {
    for feedback in ["busy", "moving", "refusal", "saved"] {
        let facts = (0..9)
            .map(|i| fact(&format!("a{i}"), LEVEL_PROJECT, "a"))
            .collect();
        let mut panel = panel(facts);
        match feedback {
            "busy" => {
                panel.busy.insert("a4".into());
            }
            "moving" => panel.moving = Some("a4".into()),
            "refusal" => {
                panel.refusal = Some(Refusal {
                    id: "a4".into(),
                    text: "Refused".into(),
                });
            }
            _ => panel.saved = Some("a4".into()),
        }
        assert_eq!(visible(&panel), ["a0", "a1", "a2", "a4"]);
        assert!(panel.parts().contains(&Part::GroupControls(0, 5)));
        panel.show_more(&GroupKey::Project("a".into()));
        assert_eq!(visible(&panel), ["a0", "a1", "a2", "a3", "a4", "a5", "a6"]);
        assert!(panel.parts().contains(&Part::GroupControls(0, 2)));
    }
}

fn release(cx: &mut VisualTestContext, key: &str) {
    cx.simulate_keystrokes(key);
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse(key).unwrap(),
    });
    cx.update(|window, cx| window.draw(cx).clear());
}

#[ev_gui::test]
fn sidebar_controls_support_tab_enter_and_space(cx: &mut TestAppContext) {
    let facts = (0..7)
        .map(|i| fact(&format!("a{i}"), LEVEL_PROJECT, "a"))
        .collect();
    let key = GroupKey::Project("a".into());
    let (view, cx) = cx.add_window_view(|_, _| panel(facts));
    click(cx, &key, "group");
    view.read_with(cx, |p, _| assert_eq!(visible(p), Vec::<String>::new()));
    release(cx, "enter");
    view.read_with(cx, |p, _| assert_eq!(visible(p).len(), 3));
    cx.simulate_keystrokes("tab");
    release(cx, "enter");
    view.read_with(cx, |p, _| assert_eq!(visible(p).len(), 6));
    cx.simulate_keystrokes("tab");
    release(cx, "space");
    view.read_with(cx, |p, _| assert_eq!(visible(p).len(), 3));
}

#[ev_gui::test]
fn successful_add_and_move_reveal_the_result_not_the_entire_group(cx: &mut TestAppContext) {
    for level in [LEVEL_SESSION, LEVEL_MACHINE] {
        let facts: Vec<_> = (0..6).map(|i| fact(&format!("f{i}"), level, "s")).collect();
        let saved = fact("saved", level, "s");
        let mut initial = facts.clone();
        // A moved fact was encountered while still owned by a project.
        if level == LEVEL_MACHINE {
            initial.push(fact("saved", LEVEL_PROJECT, "a"));
        }
        let (view, cx) = cx.add_window_view(|_, _| panel(initial));
        view.update(cx, |p, cx| {
            // Keep this deterministic: the test supplies the next authoritative listing.
            p.settling = Some(Task::ready(()));
            if level == LEVEL_SESSION {
                p.start_edit(String::new(), "saved", cx);
                p.editing.as_mut().unwrap().saving = true;
            }
            let result = saved.clone();
            p.send_result(
                cx,
                if level == LEVEL_SESSION {
                    String::new()
                } else {
                    "saved".into()
                },
                move || Ok(Some(result)),
            );
        });
        cx.run_until_parked();
        view.update(cx, |p, _| {
            let mut listed = facts.clone();
            listed.push(saved.clone());
            p.set_list(list(listed), vec![]);
            assert!(p.editing.is_none());
            assert_eq!(visible(p), ["f0", "f1", "f2", "saved"]);
        });
        // A successful save does not make the group impossible to fold.
        click(cx, &GroupKey::of(&saved), "group");
        view.read_with(cx, |p, _| assert_eq!(visible(p), Vec::<String>::new()));
    }
}

#[ev_gui::test]
fn narrow_sidebar_keeps_group_controls_within_its_width(cx: &mut TestAppContext) {
    let key = GroupKey::Project("github.com/very-long-owner/very-long-project-name".into());
    let scope = match &key {
        GroupKey::Project(scope) => scope.as_str(),
        _ => unreachable!(),
    };
    let facts = (0..10)
        .map(|i| fact(&format!("a{i}"), LEVEL_PROJECT, scope))
        .collect();
    let (_, cx) = cx.add_window_view(|_, _| panel(facts));
    cx.simulate_resize(ev_gui::size(px(240.), px(800.)));
    click(cx, &key, "more");
    cx.update(|window, cx| window.draw(cx).clear());
    let header = cx.debug_bounds(key.id("group").leak()).unwrap();
    for control in ["more", "fewer"] {
        let bounds = cx.debug_bounds(key.id(control).leak()).unwrap();
        assert!(bounds.left() >= header.left());
        assert!(bounds.right() <= header.right());
    }
    assert_eq!(header.size.height, px(24.));
}

#[test]
fn closing_groups_keeps_panel_errors_undo_and_add_reachable() {
    let mut panel = panel(vec![fact("a", LEVEL_PROJECT, "a")]);
    panel.reveals.insert(
        GroupKey::Project("a".into()),
        GroupReveal {
            open: false,
            limit: 3,
        },
    );
    panel.error = Some("Could not load memory".into());
    panel.undo = Some(Undo {
        fact: fact("forgotten", LEVEL_SESSION, "s"),
        _expire: Task::ready(()),
    });
    let parts = panel.parts();
    assert!(parts.contains(&Part::Undo));
    assert!(parts.contains(&Part::Error));
    assert!(parts.contains(&Part::Add));
    assert_eq!(visible(&panel), Vec::<String>::new());
}

#[ev_gui::test]
fn large_groups_render_only_prefixes_and_sparse_feedback(cx: &mut TestAppContext) {
    let facts: Vec<_> = (0..10_000)
        .flat_map(|i| {
            [
                fact(&format!("p{i}"), LEVEL_PROJECT, "a"),
                fact(&format!("m{i}"), LEVEL_MACHINE, ""),
                fact(&format!("s{i}"), LEVEL_SESSION, "s"),
            ]
        })
        .collect();
    let view = cx.new(|cx| {
        let mut panel = panel(facts);
        panel.start_edit("m9999".into(), "draft", cx);
        panel
            .busy
            .extend(["p9998".into(), "m9999".into(), "absent".into()]);
        panel.moving = Some("p9997".into());
        panel.refusal = Some(Refusal {
            id: "m9998".into(),
            text: "refused".into(),
        });
        panel.saved = Some("p9999".into());
        panel
    });
    view.update(cx, |panel, _| {
        assert_eq!(
            visible(panel),
            [
                "p0", "p1", "p2", "p9997", "p9998", "p9999", "m0", "m1", "m2", "m9998", "m9999",
            ]
        );
        assert_eq!(panel.render_row_visits.get(), 11);
        let parts = panel.parts();
        assert!(parts.contains(&Part::GroupControls(0, 9994)));
        assert!(parts.contains(&Part::GroupControls(1, 9995)));
        assert!(!parts.iter().any(|p| matches!(p, Part::GroupControls(2, _))));
        assert_eq!(
            panel
                .revealed_positions()
                .values()
                .map(|r| r.positions.len())
                .sum::<usize>(),
            5
        );
        assert!(panel.group_protected(&GroupKey::Machine));
        panel.clear_saved(&GroupKey::Machine);
        assert_eq!(panel.saved.as_deref(), Some("p9999"));
        panel.clear_saved(&GroupKey::Project("a".into()));
        assert!(panel.saved.is_none());
        panel.show_more(&GroupKey::Project("a".into()));
        assert_eq!(panel.group_limit(&GroupKey::Project("a".into())), 6);
        assert_eq!(visible(panel).len(), 13);
        assert_eq!(panel.render_row_visits.get(), 13);
    });
}
