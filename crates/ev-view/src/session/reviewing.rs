//! The reader's review of the session: opening a comment at an anchor,
//! keeping drafts, and sending the review. The cards are drawn in
//! anchoring.rs and what a comment quotes is found in quoting.rs.

use std::cell::Cell;
use std::rc::Rc;

use ev_gui::{AppContext as _, Context, Entity, Window};
use ev_protocol::Comment;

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
    _events: [ev_gui::Subscription; 2],
}

impl Reviewing {
    pub fn new(machine: &str, session: &str, cx: &mut Context<SessionView>) -> Self {
        Self::with_drafts(review::Drafts::load(machine, session), cx)
    }

    pub fn with_drafts(drafts: review::Drafts, cx: &mut Context<SessionView>) -> Self {
        let comment_editor = cx.new(|cx| Editor::new("Write a comment", cx).composer());
        let events = SessionView::comment_events(&comment_editor, cx);
        Self {
            drafts,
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
    /// A comment can also use the bottom of Changes, without exposing message input.
    pub(super) fn commenting(&self) -> bool {
        self.reviewing.composing.is_some()
            && (!self.files.visible || self.presentation.managed)
            && self.draft.is_none()
            && self.feed_search.is_none()
            && self.attaching.markup.is_none()
            && self.prompt_inspector.is_none()
            && self.diagram_preview.is_none()
    }

    pub(super) fn comment_composer(
        &self,
        view: &Entity<Self>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<ev_gui::AnyElement> {
        if !self.commenting() {
            return None;
        }
        let comment = self.reviewing.composing.as_ref()?;
        Some(
            comments::Composer {
                location: &comment.location,
                editor: &self.reviewing.comment_editor,
                can_suggest: matches!(comment.spot.part, Part::Line(_)),
                editing: comment.editing.is_some(),
                message_saved: !self.editor.read(cx).text().is_empty()
                    || !self.attaching.pending.is_empty(),
                notice: self.notice.as_deref(),
                height: f32::from(self.surface_size(window).height),
                view,
            }
            .render(window, cx),
        )
    }

    /// Composer submit adds a local comment; interrupt cancels, never stops the turn.
    pub(super) fn comment_events(
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> [ev_gui::Subscription; 2] {
        [
            cx.subscribe(editor, |view, _, e: &crate::editor::EditorEvent, cx| {
                use crate::editor::EditorEvent;
                match e {
                    _ if !view.commenting() => {}
                    EditorEvent::Send | EditorEvent::Queue => view.add_comment(cx),
                    EditorEvent::Interrupt => view.cancel_comment(cx),
                    EditorEvent::Complete
                    | EditorEvent::Move(_)
                    | EditorEvent::Pasted
                    | EditorEvent::EditDraft => {}
                }
            }),
            // typing changes the box height, not the transcript's source marker.
            cx.observe(editor, |view, _, _| view.panes.box_changed()),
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
        // every row of a layout asks, and most sessions have no comments.
        if self.reviewing.composing.is_none() && self.reviewing.placement.is_empty() {
            return 0;
        }
        let Some(key) = row_key(row) else { return 0 };
        let composing = self
            .reviewing
            .composing
            .as_ref()
            .filter(|c| c.spot.row() == key)
            .map_or(0, |_| 1);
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

    /// Opens the composer at `spot`, which is on the net diff of `path`
    /// when one is given; with `extend` on a line of the diff the composer
    /// is on, its range grows to that line instead.
    pub fn compose_at(
        &mut self,
        spot: Spot,
        path: Option<String>,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.showcase.offline() {
            return;
        }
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
        // opening a comment keeps its target in view, not the search's old position.
        self.leave_feed_search(cx);
        if matches!(composing.spot.part, review::Part::Block(..)) {
            self.folds
                .full
                .insert(super::Key::top(composing.spot.entry, composing.spot.item));
        }
        self.notice = None;
        self.reviewing.composing = Some(composing);
        self.reviewing
            .comment_editor
            .update(cx, |editor, cx| editor.set_text(text, cx));
        // the box is the conversation's, which a Changes tab may cover.
        if self.presentation.managed && self.presentation.focus == super::pane::Focus::Changes {
            cx.emit(super::PresentComment);
        }
        self.focus_box(window, cx);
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
        let Some(composing) = self.reviewing.composing.clone() else {
            return;
        };
        let text = self.reviewing.comment_editor.read(cx).text().to_string();
        let (comment, suggestion) = comments::split_suggestion(&text);
        if comment.is_empty() && suggestion.is_empty() {
            self.cancel_comment(cx);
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
        let mut proposed = self.review("").unwrap_or_default();
        match composing.editing {
            Some(index) if index < proposed.comments.len() => proposed.comments[index] = draft,
            _ => proposed.comments.push(draft),
        }
        if let Err(error) = proposed.check() {
            self.notice = Some(format!(
                "Cannot save review: {error}. Shorten the comment or select a smaller range; remove drafts if the review is full."
            ));
            cx.notify();
            return;
        }
        self.notice = None;
        self.reviewing.drafts.comments = proposed.comments;
        self.save_drafts(cx);
        self.cancel_comment(cx);
    }

    pub fn cancel_comment(&mut self, cx: &mut Context<Self>) {
        if self.reviewing.composing.take().is_some() {
            self.refocus = super::naming::Refocus::Box;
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
    ev_gui::Focusable::focus_handle(editor.read(cx), cx).focus(window);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[ev_gui::test]
    fn oversized_review_quote_stays_in_the_editor_without_saving(cx: &mut ev_gui::TestAppContext) {
        let view = cx.new(|cx| {
            let mut view = crate::session::test_view("test", "test", cx);
            view.reviewing.drafts = review::Drafts::load_from(None);
            view.apply(crate::session::batch(crate::session::diff_events(3, 2)), cx);
            view
        });
        view.update(cx, |view, cx| {
            view.reviewing.composing = Some(Composing {
                spot: Spot {
                    entry: 0,
                    item: 0,
                    part: Part::Line(5),
                },
                from: None,
                editing: None,
                kind: ev_protocol::COMMENT_DIFF,
                location: "large diff".into(),
                quote: "q".repeat(8193),
                net_path: Some("file.rs".into()),
            });
            view.reviewing
                .comment_editor
                .update(cx, |editor, cx| editor.set_text("short comment", cx));
            view.add_comment(cx);
            assert!(
                view.reviewing.drafts.comments.is_empty(),
                "must not save an unsendable draft"
            );
            assert!(view.reviewing.composing.is_some());
            assert_eq!(
                view.reviewing.comment_editor.read(cx).text(),
                "short comment"
            );
            assert!(view.notice.as_deref().unwrap().contains("8192"));
            view.reviewing.composing.as_mut().unwrap().quote = "small quote".into();
            view.add_comment(cx);
            assert_eq!(view.reviewing.drafts.comments.len(), 1);
            assert!(view.reviewing.composing.is_none());
        });
    }

    #[test]
    fn a_comment_card_measures_only_its_row() {
        use ev_gui::AppContext as _;
        let mut cx = ev_gui::TestAppContext::single();
        let events = crate::session::diff_events(3, 2);
        let view = cx.new(|cx| {
            let mut view = crate::session::test_view("test", "test", cx);
            view.reviewing.drafts = review::Drafts::load_from(None);
            let batch = crate::session::batch(events);
            view.apply(batch, cx);
            let turns = view.turn_entries();
            view.folds.open.extend(turns);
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
        cx: &mut ev_gui::TestAppContext,
        paragraphs: usize,
    ) -> (Entity<SessionView>, &mut ev_gui::VisualTestContext) {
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
            let mut view = crate::session::test_view("test", "test", cx);
            view.reviewing.drafts = review::Drafts::load_from(None);
            let batch = crate::session::batch(events);
            view.apply(batch, cx);
            let turns = view.turn_entries();
            view.folds.open.extend(turns);
            view.folds.full.insert(super::super::Key::top(0, 1));
            view.relayout(true);
            view
        })
    }

    #[ev_gui::test]
    fn comment_composer_uses_the_main_box_and_preserves_the_message(
        cx: &mut ev_gui::TestAppContext,
    ) {
        cx.update(|cx| {
            crate::shortcuts::init(cx);
            let mut panes = crate::layout::Panes::of(cx);
            panes.inspector_open = false;
            cx.set_global(panes);
        });
        let (view, cx) = long_answer(cx, 4);
        cx.simulate_resize(ev_gui::size(ev_gui::px(800.), ev_gui::px(600.)));
        view.update(cx, |view, cx| {
            view.editor
                .update(cx, |editor, cx| editor.set_text("message to preserve", cx));
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.compose_at(
                    Spot {
                        entry: 0,
                        item: 0,
                        part: Part::Whole,
                    },
                    None,
                    false,
                    window,
                    cx,
                );
            });
        });
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        }
        let shell = cx
            .debug_bounds("comment-composer")
            .expect("comment mode belongs in the main composer");
        let field = cx.debug_bounds("comment-field").unwrap();
        let actions = cx.debug_bounds("comment-actions").unwrap();
        assert!(field.top() >= shell.top() && field.bottom() <= shell.bottom());
        assert!(actions.bottom() <= ev_gui::px(600.));
        let (rows, renders) = view.read_with(cx, |view, cx| {
            (view.rows.clone(), view.panes.transcript_renders(cx))
        });
        for text in ["a", "a comment"] {
            view.update(cx, |view, cx| {
                view.reviewing
                    .comment_editor
                    .update(cx, |editor, cx| editor.set_text(text, cx));
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            view.read_with(cx, |view, cx| {
                assert_eq!(view.rows, rows, "typing must not change source row shapes");
                assert_eq!(
                    view.panes.transcript_renders(cx),
                    renders,
                    "typing must not redraw the transcript"
                );
                assert_eq!(view.editor.read(cx).text(), "message to preserve");
            });
        }
        cx.simulate_keystrokes("cmd-enter");
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        view.read_with(cx, |view, cx| {
            assert!(view.reviewing.composing.is_none());
            assert_eq!(view.reviewing.drafts.comments.len(), 1);
            assert_eq!(view.reviewing.drafts.comments[0].comment, "a comment");
            assert_eq!(view.editor.read(cx).text(), "message to preserve");
            assert!(view.sending.is_empty(), "adding a comment must stay local");
        });
        cx.update(|window, cx| {
            view.read_with(cx, |view, cx| assert!(view.box_focused(window, cx)));
        });
    }

    fn open_prompt_comment(view: &Entity<SessionView>, cx: &mut ev_gui::VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.compose_at(
                    Spot {
                        entry: 0,
                        item: 0,
                        part: Part::Whole,
                    },
                    None,
                    false,
                    window,
                    cx,
                );
            });
        });
    }

    fn draw_comment(cx: &mut ev_gui::VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }

    #[ev_gui::test]
    fn comment_composer_suspends_questions_and_survives_search(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) = long_answer(cx, 4);
        view.update(cx, |view, cx| {
            view.transcript.state.question = Some(serde_json::from_value(serde_json::json!({
                "id":"q", "call_id":"ask", "questions":[{"question":"Which one?", "options":[{"title":"First"},{"title":"Second"}]}]
            })).unwrap());
            view.sync_question(cx);
            view.answer_mode(true, cx);
            view.pick_option(0, cx);
            view.asking.editor.update(cx, |editor, cx| editor.set_text("answer detail", cx));
        });
        open_prompt_comment(&view, cx);
        draw_comment(cx);
        view.update(cx, |view, cx| {
            assert!(!view.answering());
            view.question_step(1, cx);
            assert!(!view.asking.draft.as_ref().unwrap().sending);
            view.reviewing
                .comment_editor
                .update(cx, |editor, cx| editor.set_text("unfinished comment", cx));
            view.send(false, true, cx);
            assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
        });
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.find_feed(&super::super::FindFeed, window, cx);
            });
        });
        view.read_with(cx, |view, _| {
            assert!(view.feed_search.is_some());
            assert!(!view.commenting());
        });
        view.update(cx, SessionView::cancel_feed_search);
        draw_comment(cx);
        view.read_with(cx, |view, cx| {
            assert!(view.commenting());
            assert_eq!(
                view.reviewing.comment_editor.read(cx).text(),
                "unfinished comment"
            );
        });
        view.update(cx, SessionView::cancel_comment);
        draw_comment(cx);
        cx.update(|window, cx| {
            use ev_gui::Focusable as _;
            view.read_with(cx, |view, cx| {
                assert!(view.answering());
                assert_eq!(view.asking.editor.read(cx).text(), "answer detail");
                assert_eq!(view.asking.draft.as_ref().unwrap().picks[0], [0]);
                assert!(
                    view.asking
                        .editor
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
            });
        });
    }

    #[ev_gui::test]
    fn comment_composer_replaces_a_refined_committed_search(cx: &mut ev_gui::TestAppContext) {
        let (view, cx) = long_answer(cx, 4);
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_feed_search(window, cx)));
        view.update(cx, |view, cx| {
            let editor = view.feed_search.as_ref().unwrap().editor.clone();
            editor.update(cx, |_, cx| cx.emit(crate::editor::EditorEvent::Send));
        });
        cx.run_until_parked();
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_feed_search(window, cx)));
        assert!(view.read_with(cx, |view, _| view.feed_search.as_ref().unwrap().editing));
        open_prompt_comment(&view, cx);
        draw_comment(cx);
        cx.update(|window, cx| {
            use ev_gui::Focusable as _;
            view.read_with(cx, |view, cx| {
                assert!(view.feed_search.is_none());
                assert!(view.commenting());
                assert!(
                    view.reviewing
                        .comment_editor
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
            });
        });
    }

    #[ev_gui::test]
    fn comment_composer_keeps_actions_visible_and_editing_local_in_closed_sessions(
        cx: &mut ev_gui::TestAppContext,
    ) {
        cx.update(|cx| {
            crate::shortcuts::init(cx);
            let mut panes = crate::layout::Panes::of(cx);
            panes.inspector_open = false;
            cx.set_global(panes);
        });
        let (view, cx) = long_answer(cx, 4);
        view.update(cx, |view, _| view.transcript.state.closed = true);
        open_prompt_comment(&view, cx);
        view.update(cx, |view, cx| {
            view.reviewing.composing.as_mut().unwrap().location =
                "A long comment target ".repeat(20);
            view.reviewing.comment_editor.update(cx, |editor, cx| {
                editor.set_text(&"A line of comment\n".repeat(30), cx);
            });
        });
        for width in [360., 800.] {
            cx.simulate_resize(ev_gui::size(ev_gui::px(width), ev_gui::px(400.)));
            draw_comment(cx);
            let shell = cx.debug_bounds("comment-composer").unwrap();
            for selector in ["comment-add", "comment-cancel", "comment-actions"] {
                let bounds = cx.debug_bounds(selector).unwrap();
                assert!(
                    bounds.top() >= ev_gui::px(0.) && bounds.bottom() <= ev_gui::px(400.),
                    "{selector}: {bounds:?}"
                );
                assert!(bounds.left() >= shell.left() && bounds.right() <= shell.right());
            }
        }
        view.update(cx, SessionView::add_comment);
        assert_eq!(view.read_with(cx, |view, _| view.draft_count()), 1);
        cx.update(|window, cx| view.update(cx, |view, cx| view.edit_comment(0, window, cx)));
        view.update(cx, |view, cx| {
            view.reviewing
                .comment_editor
                .update(cx, |editor, cx| editor.set_text("edited", cx));
            view.add_comment(cx);
            assert_eq!(view.draft_count(), 1);
            assert_eq!(view.reviewing.drafts.comments[0].comment, "edited");
            assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
        });
        cx.update(|window, cx| view.update(cx, |view, cx| view.edit_comment(0, window, cx)));
        view.update(cx, |view, cx| {
            view.reviewing
                .comment_editor
                .update(cx, |editor, cx| editor.set_text("discard this edit", cx));
            view.cancel_comment(cx);
            assert_eq!(view.reviewing.drafts.comments[0].comment, "edited");
        });
    }

    #[ev_gui::test]
    fn comment_composer_respects_configured_keys_and_cannot_submit_a_covered_fork(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (view, cx) = long_answer(cx, 4);
        view.update(cx, |view, cx| {
            assert!(view.open_fork_composer("fork prompt".into(), cx));
        });
        open_prompt_comment(&view, cx);
        draw_comment(cx);
        cx.update(|window, cx| {
            cx.clear_key_bindings();
            cx.bind_keys(crate::editor::bindings());
            cx.bind_keys([
                ev_gui::KeyBinding::new(
                    "ctrl-enter",
                    crate::editor::Send,
                    Some("Editor && Composer"),
                ),
                ev_gui::KeyBinding::new(
                    "ctrl-k",
                    crate::editor::Interrupt,
                    Some("Editor && Composer"),
                ),
            ]);
            view.read_with(cx, |view, cx| view.focus_box(window, cx));
        });
        view.update(cx, |view, cx| {
            view.create_composed_fork(cx);
            view.editor.update(cx, |_, cx| {
                cx.emit(crate::editor::EditorEvent::Send);
                cx.emit(crate::editor::EditorEvent::Interrupt);
            });
        });
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.fork_composer.is_some());
            assert!(!view.fork_composer_pending());
            assert_eq!(view.editor.read(cx).text(), "fork prompt");
        });
        cx.simulate_keystrokes("a enter cmd-enter escape");
        view.read_with(cx, |view, _| {
            assert!(
                view.reviewing.composing.is_some(),
                "unbound defaults must not submit or cancel"
            );
            assert_eq!(view.draft_count(), 0);
        });
        cx.simulate_keystrokes("ctrl-enter");
        view.read_with(cx, |view, _| {
            assert!(view.reviewing.composing.is_none());
            assert_eq!(view.draft_count(), 1);
            assert!(view.fork_composer.is_some());
            assert!(!view.fork_composer_pending());
        });
        open_prompt_comment(&view, cx);
        draw_comment(cx);
        cx.simulate_keystrokes("ctrl-k");
        view.read_with(cx, |view, _| {
            assert!(view.reviewing.composing.is_none());
            assert!(view.fork_composer.is_some());
        });
    }

    #[ev_gui::test]
    fn comment_composer_in_changes_preserves_line_ranges_and_suggestions(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.reviewing.drafts = review::Drafts::load_from(None);
            let batch = crate::session::diff_events(1, 1)
                .into_iter()
                .map(|event| {
                    crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(event)))
                })
                .collect();
            view.apply(batch, cx);
            view.replayed = true;
            view.open_changes(cx);
            view
        });
        let spot = Spot {
            entry: 0,
            item: 1,
            part: Part::Line(12),
        };
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.compose_at(spot, None, false, window, cx);
                view.reviewing
                    .comment_editor
                    .update(cx, |editor, cx| editor.set_text("Use a guard.", cx));
                view.compose_at(
                    Spot {
                        part: Part::Line(13),
                        ..spot
                    },
                    None,
                    true,
                    window,
                    cx,
                );
                view.suggest_edit(window, cx);
            });
        });
        draw_comment(cx);
        assert!(cx.debug_bounds("comment-composer").is_some());
        view.update(cx, |view, cx| {
            assert!(view.changing.open());
            assert_eq!(view.reviewing.composing.as_ref().unwrap().from, Some(12));
            view.add_comment(cx);
            assert_eq!(view.draft_count(), 1);
            let comment = &view.reviewing.drafts.comments[0];
            assert_eq!(comment.anchor, "diff:c0:12-13");
            assert_eq!(comment.comment, "Use a guard.");
            assert_ne!(comment.suggestion, "");
            assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
        });
        draw_comment(cx);
        cx.update(|window, cx| {
            view.read_with(cx, |view, cx| {
                assert!(view.changing.open());
                assert!(
                    view.changes_tab()
                        .unwrap()
                        .read(cx)
                        .focus
                        .is_focused(window)
                );
            });
        });
    }

    #[ev_gui::test]
    fn block_comment_expands_a_collapsed_answer_before_focusing_the_editor(
        cx: &mut ev_gui::TestAppContext,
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
        let mut cx = ev_gui::TestAppContext::single();
        let (view, cx) = long_answer(&mut cx, 40);
        let answer = view.update(cx, |v, cx| {
            cx.notify();
            v.rows
                .iter()
                .position(|(row, _)| matches!(row, super::Row::Item(_, 1)))
                .unwrap()
        });
        let at = ev_gui::ListOffset {
            item_ix: answer,
            offset_in_item: ev_gui::px(900.),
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
        use ev_gui::AppContext as _;
        let mut cx = ev_gui::TestAppContext::single();
        let mut events = crate::session::diff_events(2, 1);
        let rest = events.split_off(3);
        let follow = |e: ev_protocol::Event| {
            crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(e)))
        };
        let view = cx.new(|cx| {
            let mut view = crate::session::test_view("test", "test", cx);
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
