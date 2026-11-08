use super::*;
use ev_gui::{AppContext as _, Context, Render, TestAppContext};
use std::cell::RefCell;

struct Provenance {
    session: Entity<SessionView>,
    note: ev_protocol::Note,
}

impl Render for Provenance {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(360.))
            .p_2()
            .child(
                self.session
                    .read(cx)
                    .note_card(Key::top(0, 0), &self.note, &self.session),
            )
    }
}

struct VerdictRow(Entity<SessionView>);

impl Render for VerdictRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.0.read(cx);
        let Entry::Turn(turn) = &session.transcript.entries[0] else {
            panic!("turn");
        };
        session.turn_end(0, turn, &self.0)
    }
}

fn finished_session(cx: &mut TestAppContext) -> Entity<SessionView> {
    cx.new(|cx| {
        let mut view = crate::session::closed_view("test", "s", cx);
        view.apply(
            crate::session::batch(crate::session::fixture::answer_session(1, "An answer")),
            cx,
        );
        view.folds.open.insert(0);
        view.relayout(true);
        view
    })
}

fn apply_goal(view: &mut SessionView, action: &str, verdict: &str, cx: &mut Context<SessionView>) {
    let value = serde_json::json!({
        "seq":view.transcript.state.last_seq + 1,"time":"2026-11-08T12:00:00Z","type":"goal",
        "goal":{"id":"g","action":action,"objective":"Scope","verdict":{"turn":"t0","verdict":verdict,"reason":"More evidence needed"}}
    });
    view.apply(
        crate::session::batch(vec![serde_json::from_value(value).unwrap()]),
        cx,
    );
}

#[ev_gui::test]
fn continue_survives_trailing_mode_notes(cx: &mut TestAppContext) {
    let session = finished_session(cx);
    session.update(cx, |view, cx| {
        view.set_notification(
            Some((
                Some(ev_client::Verdict {
                    turn: "t0".into(),
                    verdict: "not_done".into(),
                    ..Default::default()
                }),
                true,
            )),
            cx,
        );
        apply_goal(view, "set", "", cx);
        apply_goal(view, "pause", "", cx);
        assert_eq!(
            view.verdict_shape(Row::TurnEnd(0)),
            view.jev.shape("t0", true)
        );
    });
    let (_, cx) = cx.add_window_view(|_, _| VerdictRow(session));
    cx.run_until_parked();
    assert!(cx.debug_bounds("jev-continue").is_some());
}

#[ev_gui::test]
fn audits_after_trailing_mode_notes_refresh_cached_verdict_shapes(cx: &mut TestAppContext) {
    let session = finished_session(cx);
    session.update(cx, |view, cx| {
        apply_goal(view, "set", "", cx);
        for verdict in ["uncertain", "not_done", "verified"] {
            apply_goal(view, "audit", verdict, cx);
            assert!(view.rows.iter().any(|(row, _)| *row == Row::TurnEnd(0)));
            let incremental = view.rows.clone();
            view.relayout(false);
            assert_eq!(
                incremental, view.rows,
                "audit {verdict} left a stale cached row"
            );
        }
    });
}

struct ModeSeparator {
    transition: ev_protocol::ModeTransition,
    width: f32,
}

impl Render for ModeSeparator {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(self.width)).p_2().child(cards::note(
            &ev_protocol::Note::ModeTransition {
                time: ev_protocol::Time::default(),
                transition: self.transition,
            },
            "/synthetic",
        ))
    }
}

#[ev_gui::test]
fn mode_separators_are_bounded_in_narrow_and_wide_columns(cx: &mut TestAppContext) {
    use ev_protocol::ModeTransition::{
        GoalCleared, GoalPaused, GoalReplaced, GoalResumed, GoalStarted, GoalVerified, PlanEntered,
        PlanExited, PlanImplemented,
    };
    let (view, cx) = cx.add_window_view(|_, _| ModeSeparator {
        transition: PlanEntered,
        width: 360.,
    });
    for width in [180., 360., 780.] {
        for transition in [
            PlanEntered,
            PlanExited,
            PlanImplemented { goal: true },
            PlanImplemented { goal: false },
            GoalStarted,
            GoalReplaced,
            GoalPaused,
            GoalResumed,
            GoalVerified,
            GoalCleared,
        ] {
            view.update(cx, |view, cx| {
                view.transition = transition;
                view.width = width;
                cx.notify();
            });
            cx.run_until_parked();
            let bounds = cx.debug_bounds("mode-transition-separator").unwrap();
            assert!(bounds.size.width <= px(width - 16.), "{bounds:?}");
            assert!(bounds.size.height <= px(48.), "{bounds:?}");
            assert!(cx.debug_bounds("fork-provenance-link").is_none());
        }
    }
}

#[ev_gui::test]
fn provenance_link_is_bounded_and_opens_the_exact_origin_on_click_and_key_release(
    cx: &mut TestAppContext,
) {
    let session = cx.new(|cx| crate::session::closed_view("mac", "fork", cx));
    let opened = Rc::new(RefCell::new(Vec::new()));
    let received = opened.clone();
    session.update(cx, |_, cx| {
        cx.subscribe(&session, move |_, _, event: &crate::session::OpenAt, _| {
            received.borrow_mut().push((
                event.session.machine.clone(),
                event.session.session.clone(),
                event.seq,
            ));
        })
        .detach();
    });
    let (_, cx) = cx.add_window_view(|_, _| Provenance {
        session,
        note: ev_protocol::Note::ForkOrigin {
            time: ev_protocol::Time::default(),
            origin: ev_protocol::ForkOrigin {
                session: "origin".into(),
                seq: 123,
                title: "Long origin title ".repeat(30),
                fork_title: "Fork".into(),
            },
        },
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("fork-provenance-link").unwrap();
    assert!(bounds.size.width <= px(344.));
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    assert_eq!(&*opened.borrow(), &[("mac".into(), "origin".into(), 123)]);
    cx.simulate_keystrokes("enter");
    assert_eq!(opened.borrow().len(), 1);
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse("enter").unwrap(),
    });
    assert_eq!(opened.borrow().len(), 2);
    cx.simulate_keystrokes("space");
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse("space").unwrap(),
    });
    assert_eq!(opened.borrow().len(), 3);
}
