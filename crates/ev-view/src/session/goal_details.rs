//! Read-only goal documents, separate from the pinned execution controls.

use ev_gui::{
    AnyElement, ClipboardItem, Context, Entity, FocusHandle, ScrollHandle, Window, div, point,
    prelude::*, px,
};
use ev_protocol::GOAL_CLEARED;

use super::SessionView;
use crate::{goal, markdown, selection, theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Accepted,
    Current,
    History,
}

#[derive(Default)]
pub(super) struct Details {
    pub menu: Option<(String, u64)>,
    reader: Option<Reader>,
}

struct Reader {
    goal: String,
    since: u64,
    page: Page,
    text: String,
    blocks: Vec<markdown::Block>,
    scroll: ScrollHandle,
    back: FocusHandle,
    restore: Option<FocusHandle>,
    updated: bool,
    return_latest: bool,
}

impl SessionView {
    pub(super) fn goal_reader_key(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape"
            && !self.composer_hidden()
            && self.dictation.is_none()
            && (self.goal_details.menu.is_some() || self.goal_reader_open())
        {
            if self.goal_details.menu.is_some() {
                self.goal_details.menu = None;
                cx.notify();
            } else {
                self.close_goal_reader(window, cx);
            }
            cx.stop_propagation();
        }
    }

    pub(super) fn goal_reader_open(&self) -> bool {
        self.goal_details.reader.is_some()
    }

    pub(super) fn open_goal_reader(
        &mut self,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(goal) = self
            .transcript
            .state
            .goal
            .as_ref()
            .filter(|goal| goal.status != GOAL_CLEARED)
        else {
            return;
        };
        let page = match action {
            "history" => Page::History,
            "view" if self.transcript.accepted_plan().is_some() => Page::Accepted,
            _ => Page::Current,
        };
        let text = self.goal_document(page);
        let restore = self.goal_details.reader.as_ref().map_or_else(
            || {
                if action == "view" {
                    window.focused(cx)
                } else {
                    None
                }
            },
            |reader| reader.restore.clone(),
        );
        let return_latest = self
            .goal_details
            .reader
            .as_ref()
            .map_or(self.at_tail.get(), |reader| reader.return_latest);
        let back = cx.focus_handle();
        back.focus(window);
        self.goal_details.menu = None;
        self.goal_details.reader = Some(Reader {
            goal: goal.id.clone(),
            since: goal.since,
            page,
            blocks: markdown::parse(&text),
            text,
            scroll: ScrollHandle::new(),
            back,
            restore,
            updated: false,
            return_latest,
        });
        cx.notify();
    }

    fn goal_document(&self, page: Page) -> String {
        let Some(goal) = &self.transcript.state.goal else {
            return String::new();
        };
        match page {
            Page::Accepted => self.transcript.accepted_plan().map_or_else(
                || {
                    "Accepted plan evidence is unavailable. View the current goal separately."
                        .into()
                },
                |plan| plan.content.clone(),
            ),
            Page::Current => goal.objective.clone(),
            Page::History => {
                use std::fmt::Write as _;
                let mut text = format!(
                    "# Verification history\n\nTurn {} of {}\n\n",
                    goal.used, goal.budget
                );
                if !goal.reason.is_empty() {
                    let _ = writeln!(text, "{}\n", goal.reason);
                }
                for (i, verdict) in goal.audits.iter().enumerate().rev() {
                    let _ = writeln!(
                        text,
                        "## Turn {}: {}\n\n{}\n",
                        i + 1,
                        verdict.verdict,
                        verdict.reason
                    );
                }
                if goal.audits.is_empty() {
                    text.push_str("No verification verdicts yet.");
                }
                text
            }
        }
    }

    pub(super) fn close_goal_reader(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reader) = self.goal_details.reader.take() {
            if reader.return_latest {
                self.jump_to_latest();
            }
            self.panes.redraw_transcript(cx);
            if !self.composer_hidden() {
                if let Some(focus) = reader.restore {
                    focus.focus(window);
                } else {
                    self.focus_box(window, cx);
                }
            }
            cx.notify();
        }
    }

    pub(super) fn sync_goal_reader(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.goal_details.menu.as_ref().is_some_and(|(id, since)| {
            self.transcript.state.goal.as_ref().is_none_or(|goal| {
                goal.id != *id || goal.since != *since || goal.status == GOAL_CLEARED
            })
        }) {
            self.goal_details.menu = None;
        }
        let Some(reader) = &self.goal_details.reader else {
            return;
        };
        if self.transcript.state.goal.as_ref().is_none_or(|goal| {
            goal.id != reader.goal || goal.since != reader.since || goal.status == GOAL_CLEARED
        }) {
            self.close_goal_reader(window, cx);
            self.goal_details.menu = None;
            return;
        }
        let text = self.goal_document(reader.page);
        let reader = self.goal_details.reader.as_mut().unwrap();
        if reader.text != text {
            reader.blocks = markdown::parse(&text);
            reader.text = text;
            reader.scroll.set_offset(point(px(0.), px(0.)));
            reader.updated = true;
        }
    }

    pub(super) fn render_goal_reader(&self, view: &Entity<Self>) -> Option<AnyElement> {
        let reader = self.goal_details.reader.as_ref()?;
        let (title, detail) = match reader.page {
            Page::Accepted => (
                "Accepted plan",
                self.transcript.accepted_plan().map_or_else(
                    || "Evidence unavailable".into(),
                    |plan| format!("Read-only · accepted version {}", plan.version),
                ),
            ),
            Page::Current => (
                "Current goal",
                if reader.updated {
                    "Goal updated".into()
                } else {
                    "Current execution scope · read-only".into()
                },
            ),
            Page::History => ("Verification history", "Newest verdict first".into()),
        };
        let body = selection::scope_as(
            ev_gui::ElementId::Name(format!("goal-reader/{}/{}", reader.goal, title).into()),
            |selection| {
                markdown::render(
                    &reader.blocks,
                    &markdown::Diagrams::default().selectable(selection),
                )
                .into_any_element()
            },
        );
        Some(
            div()
                .debug_selector(|| "goal-reader".into())
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(reader_toolbar(reader, view))
                .child(
                    div()
                        .id("goal-reader-scroll")
                        .debug_selector(|| "goal-reader-scroll".into())
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .overflow_y_scroll()
                        .track_scroll(&reader.scroll)
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .justify_center()
                                .px(px(theme::READING_INSET))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .max_w(px(theme::READING_MEASURE))
                                        .py_3()
                                        .child(div().text_size(px(17.)).child(title))
                                        .child(
                                            div()
                                                .mb_3()
                                                .text_size(px(12.))
                                                .text_color(theme::muted())
                                                .child(detail),
                                        )
                                        .when(
                                            self.transcript.accepted_plan().is_some_and(|plan| {
                                                self.transcript.state.goal.as_ref().is_some_and(
                                                    |goal| goal.objective != plan.content,
                                                )
                                            }),
                                            |body| {
                                                body.child(
                                                    div()
                                                        .mb_3()
                                                        .flex()
                                                        .gap_2()
                                                        .child(goal::action_button(
                                                            "view",
                                                            "View accepted plan",
                                                            view,
                                                        ))
                                                        .child(goal::action_button(
                                                            "current",
                                                            "View current goal",
                                                            view,
                                                        )),
                                                )
                                            },
                                        )
                                        .child(body),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn reader_toolbar(reader: &Reader, view: &Entity<SessionView>) -> ev_gui::Div {
    let back = view.clone();
    let copy = view.clone();
    div()
        .flex_none()
        .px_4()
        .py_2()
        .flex()
        .items_center()
        .gap_2()
        .child(
            crate::cards::clickable("goal-reader-back")
                .debug_selector(|| "goal-reader-back".into())
                .track_focus(&reader.back)
                .px_2()
                .py_1()
                .rounded_md()
                .text_sm()
                .hover(|s| s.bg(theme::hover()))
                .on_click(move |_, window, cx| {
                    back.update(cx, |view, cx| view.close_goal_reader(window, cx));
                })
                .child("Back to conversation"),
        )
        .child(div().flex_1())
        .child(
            crate::cards::clickable("goal-reader-copy")
                .px_2()
                .py_1()
                .text_sm()
                .hover(|s| s.bg(theme::hover()))
                .on_click(move |_, _, cx| {
                    copy.update(cx, |view, cx| {
                        if let Some(reader) = &view.goal_details.reader {
                            cx.write_to_clipboard(ClipboardItem::new_string(reader.text.clone()));
                        }
                    });
                })
                .child("Copy"),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::{TestAppContext, VisualTestContext};
    use serde_json::json;

    fn accepted(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
        let content = format!(
            "# Accepted scope\n\n{}\n## Final section\nDo not lose this.",
            "A detailed requirement.\n\n".repeat(150)
        );
        let events = [
            json!({"type":"session","session":{"id":"s","cwd":"/synthetic"}}),
            json!({"type":"planning","planning":{"enabled":true}}),
            json!({"type":"input","input":{"id":"accepted","mode":"steer","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"implementation":{"goal":true,"version":"v1","content":content}}}),
            json!({"type":"turn.start","turn_start":{"id":"work"}}),
            json!({"type":"message","message":{"role":"user","input":"accepted","text":ev_protocol::IMPLEMENT_PLAN_TEXT}}),
            json!({"type":"message","message":{"role":"assistant","text":"Implementation progress.\n\nMore progress."}}),
        ].into_iter().enumerate().map(|(i, mut value)| {
            value["seq"] = json!(i + 1);
            value["time"] = json!("2026-10-25T12:00:00Z");
            serde_json::from_value(value).unwrap()
        }).collect();
        cx.add_window_view(|_, cx| {
            let mut view = crate::session::test_view("test", "s", cx);
            view.apply(crate::session::batch(events), cx);
            view
        })
    }

    #[ev_gui::test]
    fn accepted_reader_is_immutable_scrollable_and_escape_preserves_the_draft(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = accepted(cx);
        cx.simulate_resize(ev_gui::size(px(1000.), px(800.)));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.editor
                    .update(cx, |editor, cx| editor.set_text("Keep this draft", cx));
                view.focus_box(window, cx);
                view.open_goal_reader("view", window, cx);
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("goal-reader").is_some());
        assert!(cx.debug_bounds("session-composer").is_some());
        view.update(cx, |view, cx| {
            let reader = view.goal_details.reader.as_ref().unwrap();
            assert_eq!(reader.page, Page::Accepted);
            assert!(reader.text.ends_with("Do not lose this."));
            reader.scroll.set_offset(point(px(0.), px(-10000.)));
            view.transcript.state.goal.as_mut().unwrap().objective = "# Revised goal".into();
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let reader = view.goal_details.reader.as_ref().unwrap();
            assert!(reader.text.starts_with("# Accepted scope"));
            assert!(reader.scroll.offset().y < px(0.));
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(!view.goal_reader_open());
            assert!(
                view.steering.stopping.is_none(),
                "Escape must not stop the running turn"
            );
            assert_eq!(view.editor.read(cx).text(), "Keep this draft");
        });
        assert!(cx.debug_bounds("transcript-column").is_some());
    }

    #[ev_gui::test]
    fn current_reader_refreshes_and_goal_replacement_closes_it(cx: &mut TestAppContext) {
        let (view, cx) = accepted(cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_goal_reader("current", window, cx));
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.transcript.state.goal.as_mut().unwrap().objective = "# Revised scope".into();
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let reader = view.goal_details.reader.as_ref().unwrap();
            assert_eq!(reader.text, "# Revised scope");
            assert!(reader.updated);
            assert_eq!(view.transcript.accepted_plan().unwrap().version, "v1");
        });
        view.update(cx, |view, cx| {
            view.transcript.state.goal.as_mut().unwrap().id = "replacement".into();
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(!view.goal_reader_open()));
    }

    #[ev_gui::test]
    fn escape_yields_to_a_foreground_changes_surface(cx: &mut TestAppContext) {
        let (view, cx) = accepted(cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_goal_reader("view", window, cx);
                view.changing.open = true;
                view.focus_box(window, cx);
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.changing.open);
            assert!(view.goal_reader_open());
            assert!(view.steering.stopping.is_none());
        });
    }

    #[ev_gui::test]
    fn menu_dismisses_when_goal_identity_changes_or_clears(cx: &mut TestAppContext) {
        let (view, cx) = accepted(cx);
        for cleared in [false, true] {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| view.goal_action("menu", window, cx));
            });
            view.update(cx, |view, cx| {
                assert!(view.goal_details.menu.is_some());
                let goal = view.transcript.state.goal.as_mut().unwrap();
                if cleared {
                    goal.status = GOAL_CLEARED.into();
                } else {
                    goal.since += 1;
                }
                cx.notify();
            });
            cx.run_until_parked();
            view.read_with(cx, |view, _| assert!(view.goal_details.menu.is_none()));
        }
    }

    #[ev_gui::test]
    fn reading_preserves_latest_intent_or_a_scrolled_up_anchor(cx: &mut TestAppContext) {
        let (view, cx) = accepted(cx);
        cx.simulate_resize(ev_gui::size(px(1000.), px(800.)));
        for latest in [false, true] {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    if latest {
                        view.jump_to_latest();
                    } else {
                        view.list.scroll_to(ev_gui::ListOffset {
                            item_ix: 0,
                            offset_in_item: px(0.),
                        });
                        view.reader_acted(cx);
                    }
                    view.open_goal_reader("view", window, cx);
                });
            });
            let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
            view.update(cx, |view, cx| {
                let event = serde_json::from_value(json!({"seq":view.transcript.state.last_seq+1,"time":"2026-10-25T12:00:00Z","type":"message","message":{"role":"assistant","text":"New implementation progress.\n\n".repeat(100)}})).unwrap();
                view.apply(crate::session::batch(vec![event]), cx);
            });
            cx.run_until_parked();
            cx.update(|window, cx| view.update(cx, |view, cx| view.close_goal_reader(window, cx)));
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                if latest {
                    let last = view.list.bounds_for_item(view.rows.len() - 1).unwrap();
                    assert!(
                        last.bottom() + px(super::super::TRANSCRIPT_BOTTOM_PADDING)
                            <= view.list.viewport_bounds().bottom() + px(0.5)
                    );
                } else {
                    let after = view.list.logical_scroll_top();
                    assert_eq!(
                        (after.item_ix, after.offset_in_item),
                        (before.item_ix, before.offset_in_item)
                    );
                }
            });
        }
    }

    #[test]
    fn prefold_retains_the_same_accepted_document() {
        let mut cx = TestAppContext::single();
        let events: Vec<_> = [
            json!({"type":"session","session":{"id":"s","cwd":"/synthetic"}}),
            json!({"type":"planning","planning":{"enabled":true}}),
            json!({"type":"input","input":{"id":"accepted","mode":"steer","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"implementation":{"goal":true,"version":"v1","content":"# Accepted"}}}),
        ].into_iter().enumerate().map(|(i, mut value)| {
            value["seq"] = json!(i + 1);
            value["time"] = json!("2026-10-25T12:00:00Z");
            serde_json::from_value(value).unwrap()
        }).collect();
        let expected = ev_protocol::Transcript::from_events(&events);
        let folded = super::super::following::prefold(crate::session::batch(events));
        let view = cx.new(|cx| {
            let mut view = crate::session::test_view("test", "s", cx);
            view.apply_prefolded(folded, cx);
            view
        });
        view.read_with(&cx, |view, _| {
            assert_eq!(view.transcript.accepted_plan(), expected.accepted_plan());
        });
    }
}
