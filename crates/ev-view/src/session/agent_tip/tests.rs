use super::*;
use ev_gui::{Entity, TestAppContext};
use serde_json::json;

fn view(cx: &mut TestAppContext) -> Entity<SessionView> {
    cx.new(|cx| crate::session::closed_view("local", "parent", cx))
}

fn listed(id: &str, provider: &str) -> SessionInfo {
    serde_json::from_value(json!({
        "id": id, "cwd": "/work", "status": "running",
        "created": "2026-10-18T12:00:00Z", "updated": "2026-10-18T12:01:00Z",
        "provider": provider, "model": "listed-model", "effort": "high"
    }))
    .unwrap()
}

fn listing(machine: &str, sessions: Vec<SessionInfo>, stale: bool) -> Listing {
    Listing {
        machine: machine.into(),
        sessions: Arc::new(sessions),
        stale,
    }
}

#[ev_gui::test]
fn completed_agent_uses_machine_qualified_listing_without_following(cx: &mut TestAppContext) {
    let view = view(cx);
    view.update(cx, |view, _| {
        view.set_agent_listings(Rc::new(RefCell::new(vec![
            listing("remote", vec![listed("child", "remote-provider")], false),
            listing("local", vec![listed("child", "local-provider")], false),
        ])));
        let tip = view.agent_tip(
            super::super::Key::top(0, 0),
            "",
            "child",
            "Review\n  the changes",
        );
        assert_eq!(tip.machine, "local");
        assert_eq!(tip.provider, "local-provider");
        assert_eq!(tip.model, "listed-model");
        assert_eq!(tip.effort, "high");
        assert_eq!(tip.status, "Running");
        assert!(tip.created.is_some());
        assert_eq!(tip.task, "Review the changes");
        assert_eq!(view.children.len(), 0, "hover never starts a follow");
    });
}

#[ev_gui::test]
fn agent_tips_read_the_shared_current_listing_without_retaining_it(cx: &mut TestAppContext) {
    let view = view(cx);
    let first = listing("local", vec![listed("child", "old")], false);
    let old = Arc::downgrade(&first.sessions);
    let current = Rc::new(RefCell::new(vec![first]));
    view.update(cx, |view, _| view.set_agent_listings(current.clone()));
    let before = view.read_with(cx, |view, _| {
        view.agent_tip(super::super::Key::top(0, 0), "local", "child", "")
    });
    *current.borrow_mut() = vec![listing("local", vec![listed("child", "new")], false)];
    let after = view.read_with(cx, |view, _| {
        view.agent_tip(super::super::Key::top(0, 0), "local", "child", "")
    });
    assert_eq!(
        before.provider, "old",
        "an open tip owns only its selected values"
    );
    assert_eq!(
        after.provider, "new",
        "a hidden view reads the current generation"
    );
    assert!(old.upgrade().is_none(), "tips must not own full listings");
}

#[ev_gui::test]
fn agent_prefix_requires_a_unique_listing_match(cx: &mut TestAppContext) {
    let view = view(cx);
    view.update(cx, |view, _| {
        view.set_agent_listings(Rc::new(RefCell::new(vec![listing(
            "local",
            vec![listed("child-one", "p")],
            false,
        )])));
        assert_eq!(
            view.agent_tip(super::super::Key::top(0, 0), "local", "child", "")
                .session,
            "child-one"
        );
        assert_eq!(
            view.agent_tip(super::super::Key::top(0, 0), "local", "", "")
                .status,
            "Unavailable"
        );
        view.set_agent_listings(Rc::new(RefCell::new(vec![listing(
            "local",
            vec![listed("child-one", "p"), listed("child-two", "q")],
            false,
        )])));
        let ambiguous = view.agent_tip(super::super::Key::top(0, 0), "local", "child", "");
        assert_eq!(ambiguous.provider, "");
        assert_eq!(ambiguous.status, "Unavailable");
        assert_eq!(
            view.agent_tip(super::super::Key::top(0, 0), "local", "child-two", "")
                .provider,
            "q"
        );
    });
}

#[ev_gui::test]
fn agent_tip_marks_stale_and_missing_fields_without_inventing_defaults(cx: &mut TestAppContext) {
    let view = view(cx);
    view.update(cx, |view, _| {
        let older: SessionInfo = serde_json::from_value(json!({
            "id":"child", "cwd":"/work", "status":"idle", "updated":"2026-10-18T12:01:00Z"
        }))
        .unwrap();
        view.set_agent_listings(Rc::new(RefCell::new(vec![listing(
            "local",
            vec![older],
            true,
        )])));
        let tip = view.agent_tip(super::super::Key::top(0, 0), "local", "child", "");
        assert!(tip.stale);
        assert_eq!(tip.status, "Idle");
        assert!(tip.created.is_none());
        assert_eq!(tip.provider, "");
        assert_eq!(tip.model, "");
        assert_eq!(tip.effort, "");
        let missing = view.agent_tip(super::super::Key::top(0, 0), "other", "child", "");
        assert_eq!(missing.status, "Unavailable");
        assert!(!missing.stale);
    });
}

#[ev_gui::test]
fn followed_agent_overrides_listing_and_reports_lost_connection(cx: &mut TestAppContext) {
    let view = view(cx);
    view.update(cx, |view, _| {
        view.set_agent_listings(Rc::new(RefCell::new(vec![listing("local", vec![listed("child", "old")], true)])));
        let mut child = crate::subagent::Child::new("local".into(), "child".into());
        child.transcript.state.session = serde_json::from_value(json!({
            "id":"child", "cwd":"/work", "settings":{"provider":"new", "model":"current", "effort":"low"}
        })).unwrap();
        child.transcript.state.turn = Some("turn".into());
        assert_eq!(child.connection_status(), Some(("Not connected", false)));
        child.apply(vec![crate::feed::Followed::Signal(ev_client::Signal::Connected)]);
        view.children.insert((0, 0), child);
        let tip = view.agent_tip(super::super::Key::top(0, 0), "local", "child", "");
        assert_eq!(tip.provider, "new");
        assert_eq!(tip.model, "current");
        assert_eq!(tip.effort, "low");
        assert_eq!(tip.status, "Running");
        assert!(!tip.stale);
        let state = &mut view.children.get_mut(&(0, 0)).unwrap().transcript.state;
        state.turn = None;
        state.delegations.push(ev_protocol::DelegationState { status: "running".into(), ..Default::default() });
        assert_eq!(view.agent_tip(super::super::Key::top(0, 0), "local", "child", "").status, "Running", "background work agrees with the session header");
        view.children.get_mut(&(0, 0)).unwrap().apply(vec![crate::feed::Followed::Signal(ev_client::Signal::Lost("offline".into()))]);
        let tip = view.agent_tip(super::super::Key::top(0, 0), "local", "child", "");
        assert_eq!(tip.status, "Reconnecting");
        assert!(tip.stale);
    });
}

#[ev_gui::test]
fn repeated_agent_links_use_the_newest_followed_state(cx: &mut TestAppContext) {
    let view = view(cx);
    view.update(cx, |view, _| {
        for (item, seq, provider) in [(0, 4, "old"), (1, 9, "new")] {
            let mut child = crate::subagent::Child::new("local".into(), "child".into());
            child.transcript.state.session = serde_json::from_value(json!({
                "id":"child", "cwd":"/work", "settings":{"provider":provider}
            }))
            .unwrap();
            child.transcript.state.last_seq = seq;
            child.apply(vec![crate::feed::Followed::Signal(
                ev_client::Signal::Connected,
            )]);
            view.children.insert((0, item), child);
        }
        assert_eq!(
            view.agent_tip(super::super::Key::top(0, 0), "local", "child", "")
                .provider,
            "new"
        );
    });
}

#[ev_gui::test]
fn unlisted_agent_uses_durable_delegation_status(cx: &mut TestAppContext) {
    let view = view(cx);
    view.update(cx, |view, _| {
        for (status, expected) in [
            ("done", "Done"),
            ("error", "Failed"),
            ("interrupted", "Stopped"),
        ] {
            view.transcript.state.delegations = vec![ev_protocol::DelegationState {
                child: "child".into(),
                status: status.into(),
                ..Default::default()
            }];
            let tip = view.agent_tip(super::super::Key::top(0, 0), "local", "child", "");
            assert_eq!(tip.status, expected);
            assert_eq!(
                tip.tone,
                if status == "error" {
                    attention::Tone::Failed
                } else {
                    attention::Tone::Idle
                }
            );
            assert_eq!(tip.provider, "");
            assert_eq!(
                view.agent_tip(super::super::Key::top(0, 0), "remote", "child", "")
                    .status,
                "Unavailable"
            );
        }
    });
}

#[ev_gui::test]
fn terminal_missing_agent_tip_keeps_delegation_status(cx: &mut TestAppContext) {
    let view = view(cx);
    view.update(cx, |view, _| {
        let mut child = crate::subagent::Child::new("local".into(), "child".into());
        child.apply(vec![crate::feed::Followed::Missing(
            "no such session (404)".into(),
        )]);
        view.children.insert((0, 0), child);
        for (status, expected) in [
            ("done", "Done"),
            ("error", "Failed"),
            ("interrupted", "Stopped"),
        ] {
            view.transcript.state.delegations = vec![ev_protocol::DelegationState {
                child: "child".into(),
                status: status.into(),
                ..Default::default()
            }];
            for (sessions, stale) in [
                (vec![], false),
                (vec![listed("child", "old")], false),
                (vec![listed("child", "old")], true),
            ] {
                view.set_agent_listings(Rc::new(RefCell::new(vec![listing(
                    "local", sessions, stale,
                )])));
                let tip = view.agent_tip(super::super::Key::top(0, 0), "local", "child", "");
                assert_eq!(
                    tip.status, expected,
                    "a missing child's terminal delegation must override the listing (stale: {stale})"
                );
                assert_eq!(tip.tone, if status == "error" { attention::Tone::Failed } else { attention::Tone::Idle });
                assert!(!tip.stale, "the delegation status is durable, not last known");
            }
        }
        view.transcript.state.delegations[0].status = "running".into();
        assert_eq!(
            view.agent_tip(super::super::Key::top(0, 0), "local", "child", "")
                .status,
            "Starting"
        );
    });
}

#[test]
fn task_preview_is_bounded_and_collapses_whitespace() {
    assert_eq!(preview("Review\n\tthese changes"), "Review these changes");
    assert_eq!(
        preview("Review\u{202e} these changes"),
        "Review these changes"
    );
    let text = preview(&"界".repeat(10_000));
    assert_eq!(text.chars().count(), 323);
    assert!(text.ends_with("..."));
}

#[ev_gui::test]
fn agent_tip_fits_narrow_windows_in_both_appearances(cx: &mut TestAppContext) {
    for dark in [false, true] {
        for (width, height) in [(360., 240.), (360., 500.), (1000., 240.), (1000., 500.)] {
            let view = view(cx);
            let mut tip = view.read_with(cx, |view, _| {
                view.agent_tip(
                    super::super::Key::top(0, 0),
                    "local",
                    "child",
                    &"Long task ".repeat(1000),
                )
            });
            tip.model = "model-name-".repeat(100);
            tip.provider = "provider-".repeat(100);
            tip.effort = "high".into();
            let (_, cx) = cx.add_window_view(|_, _| tip);
            cx.simulate_resize(ev_gui::size(px(width), px(height)));
            let previous = theme::is_dark();
            theme::set_dark(dark);
            cx.run_until_parked();
            cx.redraw();
            theme::set_dark(previous);
            let bounds = cx.debug_bounds("activity-child-tooltip").unwrap();
            assert!(bounds.size.width <= px(width - 16.));
            assert!(bounds.size.width <= px(400.));
            assert!(
                bounds.size.height <= px(320.).min(px(height - 16.)),
                "{bounds:?}"
            );
            if height >= 320. {
                let task = cx.debug_bounds("activity-child-tooltip-task").unwrap();
                assert!(task.size.height <= px(40.), "task is clamped: {task:?}");
            } else {
                assert!(cx.debug_bounds("activity-child-tooltip-task").is_none());
            }
            for field in [
                "activity-child-model",
                "activity-child-provider",
                "activity-child-effort",
            ] {
                let row = cx.debug_bounds(field).unwrap();
                assert!(row.left() >= bounds.left() && row.right() <= bounds.right());
                assert!(
                    row.bottom() <= bounds.bottom(),
                    "metadata stays visible: {row:?}"
                );
            }
        }
    }
}

#[ev_gui::test]
fn nested_agent_tip_uses_the_owning_transcript_delegation(cx: &mut TestAppContext) {
    let view = view(cx);
    view.update(cx, |view, _| {
        let delegation = |status: &str| ev_protocol::DelegationState {
            child: "grandchild".into(),
            status: status.into(),
            ..Default::default()
        };
        view.transcript.state.delegations = vec![delegation("done")];
        let mut child = crate::subagent::Child::new("remote".into(), "child".into());
        child.transcript.state.delegations = vec![delegation("running")];
        view.children.insert((0, 0), child);
        let key = super::super::Key {
            call: Some((0, 0)),
            entry: 0,
            item: 0,
        };
        // the rendered row belongs to the remote child's transcript, not the parent.
        let tip = view.agent_tip(key, "", "grandchild", "");
        assert_eq!(tip.status, "Running");
    });
}
