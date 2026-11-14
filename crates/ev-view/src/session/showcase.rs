//! Synthetic transcript initialization without live refresh or persistence.

use super::SessionView;
use ev_gui::{AnyElement, Context};
use ev_protocol::{Entry, Event, Item, Transcript};

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Live,
    Showcase,
}
impl Mode {
    pub(super) fn offline(self) -> bool {
        matches!(self, Self::Showcase)
    }
}

impl SessionView {
    pub(crate) fn showcase(events: &[Event], cx: &mut Context<Self>) -> Self {
        let mut view = Self::with_follow(
            "showcase".into(),
            "synthetic-feed".into(),
            ev_client::Client::new(
                ev_client::Endpoint::Socket(std::path::PathBuf::new()),
                "showcase",
            ),
            crate::subagent::Clients::default(),
            ev_gui::Task::ready(()),
            Mode::Showcase,
            cx,
        );
        view.transcript = Transcript::from_events(events);
        view.replayed = true;
        view.opening = super::listing::Opening::Applied;
        view.folds.open.extend(view.turn_entries());
        view.showcase_expand(false, cx);
        view
    }

    pub(crate) fn showcase_surface(&self) -> AnyElement {
        self.panes.transcript()
    }

    pub(crate) fn showcase_refresh(&mut self, cx: &mut Context<Self>) {
        // cached row views must pick up color changes without changing their folds.
        let top = self.list.logical_scroll_top();
        self.terminal_surfaces.showcase_refresh(cx);
        self.relayout(true);
        self.list.scroll_to(top);
        cx.notify();
    }

    pub(crate) fn showcase_expand(&mut self, expanded: bool, cx: &mut Context<Self>) {
        let mut top = self.list.logical_scroll_top();
        let anchor = self.rows.get(top.item_ix).map(|(row, _)| *row);
        self.terminal_surfaces.showcase_expand(expanded, cx);
        self.folds.calls.clear();
        // the details show in open groups, whatever compact mode says.
        let open = if self.folds.compact {
            self.activity_keys()
        } else {
            Vec::new()
        };
        self.folds.activities.clear();
        self.folds.activities.extend(open);
        for (entry, value) in self.transcript.entries.iter().enumerate() {
            let Entry::Turn(turn) = value else {
                continue;
            };
            for (item, value) in turn.items.iter().enumerate() {
                let key = super::Key::top(entry, item);
                let default_open = matches!(value, Item::Tool(tool)
                    if (crate::tools::has_diff(&tool.call, tool.result.as_ref())
                        && super::rows::Folds::diff_default(&self.transcript.state.session.cwd, tool))
                        || tool.result.as_ref().and_then(|r| r.facts.as_ref()).and_then(|f| f.tests.as_ref()).is_some_and(|tests| tests.totals.failed > 0));
                if matches!(value, Item::Tool(_) | Item::Thinking { .. })
                    && expanded != default_open
                {
                    self.folds.calls.insert(key);
                }
            }
        }
        self.relayout(true);
        let exact = anchor.and_then(|anchor| self.rows.iter().position(|(row, _)| *row == anchor));
        let restored = exact.or_else(|| {
            use super::rows::Row;
            let owner = match anchor? {
                Row::Diff(row) => (row.entry, row.item),
                Row::Test(row) => (row.entry, row.item),
                _ => return None,
            };
            // detail rows disappear on collapse; their tool remains a stable anchor.
            top.offset_in_item = ev_gui::px(0.);
            self.rows.iter().position(|(row, _)| {
                matches!(row,
                Row::Item(entry, item) | Row::Nested(entry, item) if (*entry, *item) == owner)
            })
        });
        if let Some(index) = restored {
            top.item_ix = index;
            self.list.scroll_to(top);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::{AppContext as _, TestAppContext};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[ev_gui::test]
    fn showcase_blocks_transport_and_persistence_but_keeps_disclosures(cx: &mut TestAppContext) {
        cx.set_global(crate::layout::Panes::default());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "showcase-test",
        );
        let executed = Arc::new(AtomicBool::new(false));
        let job_executed = executed.clone();
        let events = super::super::fixture::diff_session(1, 1);
        let view = cx.new(|cx| {
            let mut view = SessionView::with_follow(
                "showcase".into(),
                "synthetic-feed".into(),
                client,
                crate::subagent::Clients::default(),
                ev_gui::Task::ready(()),
                Mode::Showcase,
                cx,
            );
            view.transcript = Transcript::from_events(&events);
            view.replayed = true;
            view.folds.open.extend(view.turn_entries());
            view.relayout(true);
            view
        });
        view.update(cx, |view, cx| {
            let key = view
                .transcript
                .entries
                .iter()
                .enumerate()
                .find_map(|(entry, value)| {
                    let Entry::Turn(turn) = value else {
                        return None;
                    };
                    turn.items
                        .iter()
                        .position(|item| matches!(item, Item::Tool(_)))
                        .map(|item| super::super::Key::top(entry, item))
                })
                .unwrap();
            let before = view.rows.len();
            view.toggle(key, cx);
            assert!(
                view.rows.len() != before,
                "real diff disclosure changes production rows"
            );
            view.showcase_refresh(cx);
            assert!(
                view.folds.calls.contains(&key),
                "appearance refresh preserves the disclosure"
            );
            view.showcase_refresh(cx);
            assert!(view.folds.calls.contains(&key));
            view.open_card_file(key, "/synthetic/project/main.rs", 1, cx);
            view.decide("synthetic-approval".into(), true, cx);
            view.fork_from(4, cx);
            view.run(
                false,
                move |_, _| {
                    job_executed.store(true, Ordering::SeqCst);
                    Ok(())
                },
                |_, _, _| {},
            );
            assert!(!view.sync_children(cx));
            assert!(view.children.is_empty());
            assert!(view.reviewing.drafts.snapshot().is_none());
            assert!(view.steering.deciding.is_none());
            assert!(!view.has_fork_work());
            assert!(!view.files.visible);
        });
        cx.run_until_parked();
        assert!(!executed.load(Ordering::SeqCst));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "constructor and prohibited actions never connect"
        );
    }
    #[ev_gui::test]
    fn collapsing_details_keeps_the_owning_tool_in_view(cx: &mut TestAppContext) {
        use super::super::rows::Row;
        use ev_gui::{ListOffset, px};

        cx.set_global(crate::layout::Panes::default());
        for (events, tests) in [
            (super::super::fixture::diff_session(1, 1), false),
            (super::super::fixture::headers(false, true), true),
        ] {
            let view = cx.new(|cx| SessionView::showcase(&events, cx));
            view.update(cx, |view, cx| {
                view.showcase_expand(true, cx);
                let (index, owner) = view
                    .rows
                    .iter()
                    .enumerate()
                    .find_map(|(index, (row, _))| match row {
                        Row::Diff(row) if !tests => Some((index, (row.entry, row.item))),
                        Row::Test(row) if tests && row.case.is_some() => {
                            Some((index, (row.entry, row.item)))
                        }
                        _ => None,
                    })
                    .expect("expanded fixture has detail rows");
                view.list.scroll_to(ListOffset {
                    item_ix: index,
                    offset_in_item: px(8.),
                });
                view.showcase_expand(false, cx);
                let top = view.list.logical_scroll_top();
                assert!(
                    matches!(view.rows[top.item_ix].0,
                    Row::Item(entry, item) | Row::Nested(entry, item) if (entry, item) == owner),
                    "collapse restores the owning tool, not the start of the feed"
                );
                assert_eq!(top.offset_in_item, px(0.));
                let tool = view.rows[top.item_ix].0;
                view.list.scroll_to(ListOffset {
                    offset_in_item: px(8.),
                    ..top
                });
                view.showcase_expand(true, cx);
                let top = view.list.logical_scroll_top();
                assert_eq!(view.rows[top.item_ix].0, tool);
                assert_eq!(
                    top.offset_in_item,
                    px(8.),
                    "surviving anchors keep their offset"
                );
            });
        }
    }

    #[ev_gui::test]
    fn showcase_does_not_follow_children_or_fetch_image_resources(cx: &mut TestAppContext) {
        cx.set_global(crate::layout::Panes::default());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "showcase-test",
        );
        let events = super::super::fixture::headers(false, true);
        let (view, cx) = cx.add_window_view(|_, cx| SessionView::showcase(&events, cx));
        let attachment = ev_protocol::Attachment {
            reference: "a".repeat(64),
            name: "Synthetic image".into(),
            mime: "image/png".into(),
            width: 40,
            height: 40,
            size: 100,
        };
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.client = client;
                view.showcase_expand(true, cx);
                assert!(
                    !super::super::rows::wanted_children(
                        &view.transcript,
                        &view.folds,
                        true,
                        false,
                        false
                    )
                    .is_empty(),
                    "fixture must actually want a child"
                );
                assert!(!view.sync_children(cx));
                assert!(view.children.is_empty());
                view.attaching.want([&attachment]);
                view.load_thumbs(cx);
                let key = super::super::Key::top(0, 0);
                view.preview_transcript_attachment(&attachment, key, window, cx);
                assert!(view.attaching.preview.is_none());
            });
        });
        cx.run_until_parked();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
