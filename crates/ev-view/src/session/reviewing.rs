//! The reader's review of the session: opening a comment at an anchor,
//! keeping drafts, and sending the review. The cards are drawn in
//! anchoring.rs and what a comment quotes is found in quoting.rs.

use std::cell::Cell;
use std::rc::Rc;

use ev_protocol::Comment;
use gpui::{AppContext as _, Context, Entity, Window};

use super::SessionView;
use super::rows::{DiffLine, DiffRow, Row, TestRow};
use crate::comments;
use crate::diff::{self, Line};
use crate::editor::Editor;
use crate::review::{self, Part, Placement, RowPart, Spot};

/// A comment being written: where, and what it quotes.
#[derive(Debug, Clone)]
pub struct Composing {
    pub spot: Spot,
    /// The first line of a diff range.
    pub from: Option<usize>,
    /// The draft being edited again.
    pub editing: Option<usize>,
    pub kind: &'static str,
    pub location: String,
    pub quote: String,
    /// What the editor holds that changes its height.
    pub shape: u64,
    /// The file of a spot on a net diff.
    pub net_path: Option<String>,
}

/// The reader's review of a session.
pub struct Reviewing {
    /// The draft comments, kept beside the viewer's state.
    pub drafts: review::Drafts,
    /// Counts changes of the drafts.
    pub drafts_version: u64,
    /// The comments at their spots, and the reviews and drafts they were
    /// placed for.
    pub placement: Rc<Placement>,
    pub placed_for: Option<(usize, u64, bool)>,
    /// The comment being written.
    pub composing: Option<Composing>,
    pub comment_editor: Entity<Editor>,
    /// The anchor under the pointer, the only one with a comment button.
    pub hovered: Rc<Cell<Option<Spot>>>,
    _events: [gpui::Subscription; 2],
}

impl Reviewing {
    pub fn new(machine: &str, session: &str, cx: &mut Context<SessionView>) -> Self {
        let comment_editor = cx.new(|cx| Editor::new("Write a comment", cx));
        let events = SessionView::comment_events(&comment_editor, cx);
        Self {
            drafts: review::Drafts::load(machine, session),
            drafts_version: 0,
            placement: Rc::default(),
            placed_for: None,
            composing: None,
            comment_editor,
            hovered: Rc::default(),
            _events: events,
        }
    }
}

/// The row of the list that holds a spot's comments, if any can.
pub fn row_key(row: Row) -> Option<(usize, usize, RowPart)> {
    match row {
        Row::Item(e, i) | Row::Nested(e, i) | Row::Plan(e, i) => Some((e, i, RowPart::Item)),
        Row::Diff(DiffRow {
            entry,
            item,
            line: DiffLine::Line(line),
            ..
        }) => Some((entry, item, RowPart::Line(line))),
        Row::Test(TestRow {
            entry,
            item,
            file,
            case,
            ..
        }) => Some((entry, item, RowPart::Test(file, case))),
        _ => None,
    }
}

impl SessionView {
    /// Cmd-Enter or Enter in the composer adds the comment, and Esc
    /// cancels it; its row grows with what it holds.
    pub(super) fn comment_events(
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> [gpui::Subscription; 2] {
        [
            cx.subscribe(editor, |view, _, e: &crate::editor::EditorEvent, cx| {
                use crate::editor::EditorEvent;
                match e {
                    EditorEvent::Send | EditorEvent::Queue => view.add_comment(cx),
                    EditorEvent::Interrupt => view.cancel_comment(cx),
                    EditorEvent::Complete
                    | EditorEvent::Move(_)
                    | EditorEvent::Pasted
                    | EditorEvent::EditDraft => {}
                }
            }),
            cx.observe(editor, |view, _, cx| view.comment_edited(cx)),
        ]
    }

    /// Builds where comments show again, when the drafts or the sent
    /// reviews changed since the last time.
    pub(super) fn place(&mut self) {
        // anchors on items the replay has not reached yet find them once
        // it is done.
        let key = (
            self.transcript.reviews.len(),
            self.reviewing.drafts_version,
            self.replayed,
        );
        if self.reviewing.placed_for == Some(key) {
            return;
        }
        self.reviewing.placed_for = Some(key);
        self.reviewing.placement = Rc::new(Placement::new(
            &self.transcript,
            &self.reviewing.drafts.comments,
        ));
    }

    /// What comments and the composer add to a row's shape.
    pub(super) fn comment_shape(&self, row: Row) -> u64 {
        let Some(key) = row_key(row) else { return 0 };
        let composing = self
            .reviewing
            .composing
            .as_ref()
            .filter(|c| c.spot.row() == key)
            .map_or(0, |c| c.shape.rotate_left(17) | 1);
        self.reviewing.placement.row_shape(key) ^ composing
    }

    fn save_drafts(&mut self, cx: &mut Context<Self>) {
        self.reviewing.drafts_version += 1;
        if let Some(snapshot) = self.reviewing.drafts.snapshot() {
            cx.background_executor()
                .spawn(async move { review::save(snapshot) })
                .detach();
        }
    }

    /// Opens the composer at `spot`; with `extend` on a line of the diff
    /// the composer is on, its range grows to that line instead.
    pub fn compose(
        &mut self,
        spot: Spot,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.compose_at(spot, None, extend, window, cx);
    }

    /// Opens the composer at `spot`, which is on the net diff of `path`
    /// when one is given.
    pub fn compose_at(
        &mut self,
        spot: Spot,
        path: Option<String>,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (spot, from) = match (&self.reviewing.composing, spot.part) {
            (Some(c), Part::Line(line)) if extend && same_item(c.spot, spot) => {
                let Part::Line(end) = c.spot.part else {
                    return;
                };
                let start = c.from.unwrap_or(end);
                let (a, b) = (start.min(line), end.max(line));
                (
                    Spot {
                        part: Part::Line(b),
                        ..spot
                    },
                    Some(a),
                )
            }
            _ => (spot, None),
        };
        let keep = self
            .reviewing
            .composing
            .as_ref()
            .filter(|c| c.editing.is_none());
        let text = keep.map(|_| self.reviewing.comment_editor.read(cx).text().to_string());
        let Some(composing) = self.describe(spot, from, path) else {
            return;
        };
        self.open_composer(composing, &text.unwrap_or_default(), window, cx);
    }

    /// Opens a draft in the composer again.
    pub fn edit_comment(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(comment) = self.reviewing.drafts.comments.get(index).cloned() else {
            return;
        };
        let index_of = review::Index::new(&self.transcript);
        let Some((spot, from)) = review::resolve(&index_of, &comment.anchor) else {
            return;
        };
        let path = review::net_anchor(&comment.anchor).map(|(p, _, _)| p.to_string());
        let Some(mut composing) = self.describe(spot, from, path) else {
            return;
        };
        composing.editing = Some(index);
        self.open_composer(composing, &comments::joined(&comment), window, cx);
    }

    /// Shows the composer with `text`, focused.
    fn open_composer(
        &mut self,
        composing: Composing,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(composing.spot.part, review::Part::Block(..)) {
            self.folds
                .full
                .insert(super::Key::top(composing.spot.entry, composing.spot.item));
        }
        self.reviewing.composing = Some(composing);
        self.reviewing
            .comment_editor
            .update(cx, |editor, cx| editor.set_text(text, cx));
        focus(&self.reviewing.comment_editor, window, cx);
        self.relayout(false);
        cx.notify();
    }

    pub fn delete_comment(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.reviewing.drafts.comments.len() {
            self.reviewing.drafts.comments.remove(index);
            if let Some(c) = self.reviewing.composing.as_mut() {
                c.editing = match c.editing {
                    Some(e) if e == index => None,
                    Some(e) if e > index => Some(e - 1),
                    other => other,
                };
            }
            self.save_drafts(cx);
            self.relayout(false);
            cx.notify();
        }
    }

    /// Adds what the composer holds as a draft, or saves the draft it
    /// edits.
    pub fn add_comment(&mut self, cx: &mut Context<Self>) {
        let Some(composing) = self.reviewing.composing.take() else {
            return;
        };
        let text = self.reviewing.comment_editor.read(cx).text().to_string();
        let (comment, suggestion) = comments::split_suggestion(&text);
        if comment.is_empty() && suggestion.is_empty() {
            self.relayout(false);
            cx.notify();
            return;
        }
        let anchor = match (&composing.net_path, composing.spot.part) {
            (Some(path), Part::Line(end)) => Some(format!(
                "net:{path}:{}-{end}",
                composing.from.unwrap_or(end)
            )),
            _ => review::locator(&self.transcript, composing.spot, composing.from),
        };
        let Some(anchor) = anchor else {
            return;
        };
        let draft = Comment {
            kind: composing.kind.into(),
            anchor,
            location: composing.location,
            quote: composing.quote,
            comment,
            suggestion,
        };
        match composing.editing {
            Some(index) if index < self.reviewing.drafts.comments.len() => {
                self.reviewing.drafts.comments[index] = draft;
            }
            _ => self.reviewing.drafts.comments.push(draft),
        }
        self.reviewing
            .comment_editor
            .update(cx, |editor, cx| editor.set_text("", cx));
        self.save_drafts(cx);
        self.relayout(false);
        cx.notify();
    }

    pub fn cancel_comment(&mut self, cx: &mut Context<Self>) {
        if self.reviewing.composing.take().is_some() {
            self.reviewing
                .comment_editor
                .update(cx, |editor, cx| editor.set_text("", cx));
            self.relayout(false);
            cx.notify();
        }
    }

    /// Puts the new lines of the composer's diff range in a suggestion
    /// block, for the reader to edit into what they should be.
    pub fn suggest_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &self.reviewing.composing else {
            return;
        };
        let Part::Line(end) = c.spot.part else { return };
        let Some(diff) = self.diff_at(c.spot.entry, c.spot.item) else {
            return;
        };
        let lines: Vec<&str> = (c.from.unwrap_or(end)..=end)
            .filter_map(|ix| match diff.lines.get(ix) {
                Some(Line::Code(code)) if code.kind != diff::Kind::Removed => {
                    Some(code.text.as_str())
                }
                _ => None,
            })
            .collect();
        let typed = self
            .reviewing
            .comment_editor
            .read(cx)
            .text()
            .trim_end()
            .to_string();
        let text = format!("{typed}\n```suggestion\n{}\n```", lines.join("\n"))
            .trim_start()
            .to_string();
        self.reviewing
            .comment_editor
            .update(cx, |editor, cx| editor.set_text(&text, cx));
        focus(&self.reviewing.comment_editor, window, cx);
    }

    /// Follows what the composer holds, so its row grows with its lines.
    pub(super) fn comment_edited(&mut self, cx: &mut Context<Self>) {
        let text = self.reviewing.comment_editor.read(cx).text();
        let shape = (text.lines().count() as u64) << 32 | (text.len() / 60) as u64;
        if let Some(c) = self.reviewing.composing.as_mut()
            && c.shape != shape
        {
            c.shape = shape;
            self.relayout(false);
            cx.notify();
        }
    }

    /// The review the drafts make, with `summary`, when there are any.
    pub(super) fn review(&self, summary: &str) -> Option<ev_protocol::Review> {
        (!self.reviewing.drafts.comments.is_empty()).then(|| ev_protocol::Review {
            summary: summary.to_string(),
            comments: self.reviewing.drafts.comments.clone(),
        })
    }

    /// Drops the drafts a sent review carried.
    pub(super) fn reviewed(&mut self, sent: &ev_protocol::Review, cx: &mut Context<Self>) {
        let before = self.reviewing.drafts.comments.len();
        self.reviewing
            .drafts
            .comments
            .retain(|c| !sent.comments.contains(c));
        if self.reviewing.drafts.comments.len() != before {
            self.save_drafts(cx);
            self.relayout(false);
            cx.notify();
        }
    }

    /// Adds a draft at `anchor`, or removes the drafts when there are
    /// some, for tests and timings.
    #[cfg(any(test, feature = "perf"))]
    pub(super) fn toggle_draft(&mut self, anchor: &str) {
        let drafts = &mut self.reviewing.drafts.comments;
        if drafts.is_empty() {
            drafts.push(Comment {
                kind: ev_protocol::COMMENT_DIFF.into(),
                anchor: anchor.into(),
                comment: "Why this name?".into(),
                ..Comment::default()
            });
        } else {
            drafts.clear();
        }
        self.reviewing.drafts_version += 1;
    }

    pub(super) fn draft_count(&self) -> usize {
        self.reviewing.drafts.comments.len()
    }

    /// The review an input carried.
    pub(super) fn review_of(&self, input: &str) -> Option<&ev_protocol::Review> {
        if input.is_empty() {
            return None;
        }
        self.transcript
            .reviews
            .iter()
            .find(|(id, _)| id == input)
            .map(|(_, r)| r)
    }
}

pub(super) fn same_item(a: Spot, b: Spot) -> bool {
    a.entry == b.entry && a.item == b.item
}

fn focus(editor: &Entity<Editor>, window: &mut Window, cx: &mut Context<SessionView>) {
    gpui::Focusable::focus_handle(editor.read(cx), cx).focus(window);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_card_measures_only_its_row() {
        use gpui::AppContext as _;
        let mut cx = gpui::TestAppContext::single();
        let events = crate::session::diff_events(3, 2);
        let view = cx.new(|cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            let client = ev_client::Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "ev-view-test",
            );
            let mut view = SessionView::with_feed(
                "test".into(),
                "test".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            view.reviewing.drafts = review::Drafts::load_from(None);
            let batch = events
                .into_iter()
                .map(|e| crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(e))))
                .collect();
            view.apply(batch, cx);
            let turns = view.turn_entries();
            view.folds.open.extend(turns);
            view.folds.runs.insert(crate::session::Key::top(0, 1));
            view.relayout(true);
            view
        });
        for _ in 0..2 {
            let changed = view.update(&mut cx, |v, _| {
                let before = v.rows.clone();
                v.toggle_draft("diff:c0:5-5");
                v.relayout(false);
                before.iter().zip(&v.rows).filter(|(a, b)| a != b).count()
            });
            assert_eq!(changed, 1, "a card added or removed measures one row");
        }
    }

    /// A view in a window of a session whose one answer is `paragraphs`
    /// long paragraphs.
    fn long_answer(
        cx: &mut gpui::TestAppContext,
        paragraphs: usize,
    ) -> (Entity<SessionView>, &mut gpui::VisualTestContext) {
        let text = (0..paragraphs)
            .map(|i| format!("Paragraph {i} about rivers. {}", "Water moves. ".repeat(40)))
            .collect::<Vec<_>>()
            .join("\n\n");
        let events: Vec<ev_protocol::Event> = [
            serde_json::json!({"type": "session", "session": {"id": "s", "cwd": "/w",
                "settings": {"model": "m", "permissions": "full-access"}}}),
            serde_json::json!({"type": "input", "input": {"id": "i", "text": "Essay", "mode": "queue"}}),
            serde_json::json!({"type": "turn.start", "turn_start": {"id": "t"}}),
            serde_json::json!({"type": "message", "message": {"role": "user", "text": "Essay", "input": "i"}}),
            serde_json::json!({"type": "message", "message": {"role": "assistant", "text": text}}),
            serde_json::json!({"type": "turn.end", "turn_end": {"id": "t", "status": "done"}}),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mut v)| {
            v["seq"] = (i as u64 + 1).into();
            v["time"] = "2026-10-19T00:00:00Z".into();
            serde_json::from_value(v).unwrap()
        })
        .collect();
        cx.add_window_view(move |_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            let client = ev_client::Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "ev-view-test",
            );
            let mut view = SessionView::with_feed(
                "test".into(),
                "test".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            view.reviewing.drafts = review::Drafts::load_from(None);
            let batch = events
                .into_iter()
                .map(|e| crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(e))))
                .collect();
            view.apply(batch, cx);
            let turns = view.turn_entries();
            view.folds.open.extend(turns);
            view.folds.full.insert(super::super::Key::top(0, 1));
            view.relayout(true);
            view
        })
    }

    #[gpui::test]
    fn block_comment_expands_a_collapsed_answer_before_focusing_the_editor(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = long_answer(cx, 4);
        let key = super::super::Key::top(0, 1);
        view.update(cx, |v, cx| {
            v.folds.full.remove(&key);
            v.relayout(false);
            cx.notify();
        });
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.compose_at(
                    Spot {
                        entry: 0,
                        item: 1,
                        part: Part::Block(0, None),
                    },
                    None,
                    false,
                    window,
                    cx,
                );
            });
        });
        view.update(cx, |v, cx| v.toggle_full(key, cx));
        view.read_with(cx, |v, _| {
            assert!(v.reviewing.composing.is_some());
            assert!(
                v.folds.full.contains(&key),
                "focused comment controls must not remain inside a clipped answer"
            );
        });
    }

    /// Opening a comment in the middle of a long answer keeps the reader
    /// where they were: the answer is one row, which grows under them.
    #[test]
    fn a_comment_inside_a_long_answer_keeps_the_reader_in_place() {
        let mut cx = gpui::TestAppContext::single();
        let (view, cx) = long_answer(&mut cx, 40);
        let answer = view.update(cx, |v, cx| {
            cx.notify();
            v.rows
                .iter()
                .position(|(row, _)| matches!(row, super::Row::Item(_, 1)))
                .unwrap()
        });
        let at = gpui::ListOffset {
            item_ix: answer,
            offset_in_item: gpui::px(900.),
        };
        view.update(cx, |v, cx| {
            // programmatic scrolling skips the wheel handler that leaves the tail.
            v.at_tail.set(false);
            v.list.scroll_to(at);
            cx.notify();
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            v.toggle_draft("text:t:1:12");
            v.relayout(false);
            cx.notify();
        });
        cx.run_until_parked();
        let top = view.read_with(cx, |v, _| v.list.logical_scroll_top());
        assert_eq!(
            (top.item_ix, top.offset_in_item),
            (at.item_ix, at.offset_in_item)
        );
    }

    /// A draft whose call arrives in a later batch of the replay shows
    /// once the replay is done.
    #[test]
    fn drafts_find_their_anchors_after_the_replay() {
        use gpui::AppContext as _;
        let mut cx = gpui::TestAppContext::single();
        let mut events = crate::session::diff_events(2, 1);
        let rest = events.split_off(3);
        let follow = |e: ev_protocol::Event| {
            crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(e)))
        };
        let view = cx.new(|cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            let client = ev_client::Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "ev-view-test",
            );
            let mut view = SessionView::with_feed(
                "test".into(),
                "test".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            view.reviewing.drafts = review::Drafts::load_from(None);
            view.toggle_draft("diff:c1:2-2");
            view.apply(events.into_iter().map(follow).collect(), cx);
            view
        });
        view.update(&mut cx, |v, cx| {
            assert!(
                v.reviewing.placement.at.is_empty(),
                "the call has not arrived"
            );
            let live: ev_protocol::Event = serde_json::from_value(
                serde_json::json!({"type": "live", "time": "2026-10-19T00:00:00Z"}),
            )
            .unwrap();
            let batch = rest.into_iter().chain([live]).map(follow).collect();
            v.apply(batch, cx);
            assert_eq!(v.reviewing.placement.at.len(), 1);
        });
    }
}
