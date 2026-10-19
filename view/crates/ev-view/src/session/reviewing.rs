//! The reader's review of the session: opening a comment at an anchor,
//! keeping drafts, drawing cards at their anchors, and sending the review.

use std::cell::Cell;
use std::rc::Rc;

use ev_protocol::{Comment, Entry, Item};
use gpui::{
    AnyElement, AppContext as _, Context, ElementId, Entity, IntoElement, ParentElement, Styled,
    Window, div,
};

use super::rows::{DiffLine, DiffRow, Row, TestRow};
use super::{Key, SessionView};
use crate::comments::{self, Actions};
use crate::diff::{self, Line};
use crate::editor::Editor;
use crate::mark::{self, Mark};
use crate::markdown::{self, Block};
use crate::review::{self, Part, Placed, Placement, RowPart, Spot, State};
use crate::theme;
use crate::tools;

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

/// The longest quote of words a comment keeps.
const QUOTE_CHARS: usize = 300;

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
                    EditorEvent::Complete | EditorEvent::Move(_) | EditorEvent::Pasted => {}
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
        self.reviewing.composing = Some(composing);
        let text = text.unwrap_or_default();
        self.reviewing
            .comment_editor
            .update(cx, |editor, cx| editor.set_text(&text, cx));
        focus(&self.reviewing.comment_editor, window, cx);
        self.relayout(false);
        cx.notify();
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
        self.reviewing.composing = Some(composing);
        let text = comments::joined(&comment);
        self.reviewing
            .comment_editor
            .update(cx, |editor, cx| editor.set_text(&text, cx));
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

    fn diff_at(&self, entry: usize, item: usize) -> Option<Rc<diff::Diff>> {
        let Some(Entry::Turn(turn)) = self.transcript.entries.get(entry) else {
            return None;
        };
        let Some(Item::Tool(tool)) = turn.items.get(item) else {
            return None;
        };
        match &self.tool_view(Key::top(entry, item), tool).body {
            tools::Body::Diff(diff) => Some(Rc::clone(diff)),
            _ => None,
        }
    }

    /// What a comment at `spot` is about, for the model: its kind, where
    /// it is, and the words or lines it quotes.
    fn describe(&self, spot: Spot, from: Option<usize>, path: Option<String>) -> Option<Composing> {
        if let (Some(path), Part::Line(end)) = (path, spot.part) {
            let diff = self.net_diff_of(&path)?;
            let (location, quote) = self.quote_lines(&diff, &path, from, end)?;
            return Some(Composing {
                spot,
                from,
                editing: None,
                kind: ev_protocol::COMMENT_DIFF,
                location,
                quote,
                shape: 0,
                net_path: Some(path),
            });
        }
        let Some(Entry::Turn(turn)) = self.transcript.entries.get(spot.entry) else {
            return None;
        };
        let n = self.turn_number(spot.entry);
        let item = turn.items.get(spot.item)?;
        let (location, quote) = match (spot.part, item) {
            (Part::Line(end), Item::Tool(tool)) => self.describe_lines(spot, tool, from, end)?,
            (Part::Block(block, list), Item::Assistant { text, .. }) => {
                let blocks = self.blocks(Key::top(spot.entry, spot.item), text);
                let text = block_text(blocks.get(block)?, list);
                (
                    format!("Your answer in turn {n}"),
                    review::short(&text, QUOTE_CHARS),
                )
            }
            (Part::Whole, Item::User { text, .. }) => (
                format!("My prompt in turn {n}"),
                review::short(text, QUOTE_CHARS),
            ),
            (Part::Whole, Item::Tool(tool)) => {
                let what = match tools::body(&tool.call, None) {
                    tools::Body::Command { command, .. } => command,
                    _ => tools::hint(&tool.call),
                };
                (
                    format!("The {} call in turn {n}", tool.call.name),
                    review::short(&what, 2000),
                )
            }
            (Part::Whole, Item::Question { question, .. }) => {
                let asked: Vec<&str> = question
                    .questions
                    .iter()
                    .map(|q| q.question.as_str())
                    .collect();
                (
                    format!("Your question in turn {n}"),
                    review::short(&asked.join("\n"), QUOTE_CHARS),
                )
            }
            (Part::Test(file, case), Item::Tool(tool)) => {
                let view = self.tool_view(Key::top(spot.entry, spot.item), tool);
                let f = view.tests.as_ref()?.files.get(file)?;
                match case.and_then(|c| f.cases.get(c)) {
                    Some(c) => (
                        format!("The test {} in {}", c.name, f.name),
                        review::short(&c.message, 1500),
                    ),
                    None => (format!("The tests of {}", f.name), f.summary.clone()),
                }
            }
            (Part::Step(step), _) => {
                let plan = turn.plan()?;
                let text = &plan.steps.get(step)?.text;
                (format!("Step {} of the plan", step + 1), text.clone())
            }
            _ => return None,
        };
        Some(Composing {
            spot,
            from,
            editing: None,
            kind: review::kind(&self.transcript, spot),
            location,
            quote,
            shape: 0,
            net_path: None,
        })
    }

    /// Diff lines `from` to `end` of a call: where they are in the file,
    /// as `path:12-14`, and the lines with their markers.
    fn describe_lines(
        &self,
        spot: Spot,
        tool: &ev_protocol::ToolCallItem,
        from: Option<usize>,
        end: usize,
    ) -> Option<(String, String)> {
        let diff = self.diff_at(spot.entry, spot.item)?;
        let path = tool
            .call
            .arguments
            .get("path")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        self.quote_lines(&diff, path, from, end)
    }

    /// Lines `from` to `end` of `diff` of the file at `path`: where they
    /// are, as `path:12-14`, and the lines with their markers.
    fn quote_lines(
        &self,
        diff: &diff::Diff,
        path: &str,
        from: Option<usize>,
        end: usize,
    ) -> Option<(String, String)> {
        let mut numbers = Vec::new();
        let mut quote = Vec::new();
        for ix in from.unwrap_or(end)..=end {
            if let Some(Line::Code(code)) = diff.lines.get(ix) {
                let marker = match code.kind {
                    diff::Kind::Added => '+',
                    diff::Kind::Removed => '-',
                    diff::Kind::Context => ' ',
                };
                quote.push(format!("{marker}{}", code.text));
                numbers.extend(match code.kind {
                    diff::Kind::Removed => code.old,
                    _ => code.new,
                });
            }
        }
        if quote.is_empty() {
            return None;
        }
        let path = relative(path, &self.transcript.state.session.cwd);
        let location = match (numbers.first(), numbers.last()) {
            (Some(a), Some(b)) if a == b => format!("{path}:{a}"),
            (Some(a), Some(b)) => format!("{path}:{}-{}", a.min(b), a.max(b)),
            _ => path,
        };
        Some((location, quote.join("\n")))
    }

    /// The cards of the comments at `spot`, and the composer when it is
    /// there.
    pub(super) fn below(&self, ix: usize, spot: Spot, view: &Entity<Self>) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = self
            .reviewing
            .placement
            .get(spot)
            .iter()
            .enumerate()
            .map(|(k, placed)| self.card(ix * 64 + k, placed, view))
            .collect();
        if let Some(c) = self.reviewing.composing.as_ref().filter(|c| c.spot == spot) {
            out.push(
                comments::Composer {
                    location: &c.location,
                    editor: &self.reviewing.comment_editor,
                    can_suggest: matches!(spot.part, Part::Line(_)),
                    view,
                }
                .render(),
            );
        }
        out
    }

    fn card(&self, id: usize, placed: &Placed, view: &Entity<Self>) -> AnyElement {
        let index = match placed.state {
            State::Draft(i) => i,
            State::Sent(_) => usize::MAX,
        };
        let (edit_view, delete_view) = (view.clone(), view.clone());
        let input = match &placed.state {
            State::Sent(id) => self.input_place(id).map(|(entry, item)| {
                let view = view.clone();
                let jump: comments::OnClick =
                    Box::new(move |_, _, cx| view.update(cx, |v, cx| v.reveal((entry, item), cx)));
                (jump, format!("sent in turn {}", self.turn_number(entry)))
            }),
            State::Draft(_) => None,
        };
        comments::card(
            id,
            placed,
            Actions {
                edit: Box::new(move |_, window, cx| {
                    edit_view.update(cx, |v, cx| v.edit_comment(index, window, cx));
                }),
                delete: Box::new(move |_, _, cx| {
                    delete_view.update(cx, |v, cx| v.delete_comment(index, cx));
                }),
                input,
            },
        )
    }

    /// The prompt row of an input, by its id.
    fn input_place(&self, input: &str) -> Option<(usize, usize)> {
        self.transcript
            .entries
            .iter()
            .enumerate()
            .find_map(|(entry, e)| match e {
                Entry::Turn(turn) => turn
                    .items
                    .iter()
                    .position(|i| matches!(i, Item::User { input: id, .. } if id == input))
                    .map(|item| (entry, item)),
                Entry::Note(_) => None,
            })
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

    /// The button that opens a comment at `spot`, for the hovered anchor.
    fn shown_comment_button(
        id: ElementId,
        spot: Spot,
        view: &Entity<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let view = view.clone();
        comments::shown_button(
            id,
            Box::new(move |e, window, cx| {
                let extend = e.modifiers().shift;
                view.update(cx, |v, cx| v.compose(spot, extend, window, cx));
            }),
        )
    }

    /// `body` as an anchor at `spot`, with its comments under it.
    pub(super) fn anchored(
        &self,
        ix: usize,
        spot: Spot,
        body: AnyElement,
        view: &Entity<Self>,
    ) -> AnyElement {
        let id = ElementId::NamedInteger("comment-at".into(), (ix * 64) as u64);
        let anchor = anchor_at(view, &self.reviewing.hovered, id, spot, body, 24.);
        with_below(anchor, self.below(ix, spot, view))
    }

    /// An answer drawn block by block, each an anchor: a paragraph, a
    /// code block, or an item of a list. Commented blocks are underlined
    /// with a hatch.
    pub(super) fn answer_blocks(
        &self,
        ix: usize,
        key: Key,
        blocks: &[Block],
        diagrams: &markdown::Diagrams,
        view: &Entity<Self>,
    ) -> AnyElement {
        // the answer's diagrams share one scale, though drawn block by block.
        let diagrams = &diagrams.grouped(&[blocks]);
        let spot = |part| Spot {
            entry: key.entry,
            item: key.item,
            part,
        };
        let mut n = 0;
        let mut anchor = |part: Part, body: AnyElement| {
            n += 1;
            self.block_anchor(ix * 64 + n, spot(part), body, view)
        };
        let column = blocks.iter().enumerate().map(|(b, block)| match block {
            Block::List { start, items } => div()
                .flex()
                .flex_col()
                .gap_1p5()
                .children(items.iter().enumerate().map(|(i, item)| {
                    let body = markdown::list_item(*start, i, markdown::render(item, diagrams));
                    anchor(Part::Block(b, Some(i)), body.into_any_element())
                }))
                .into_any_element(),
            _ => anchor(
                Part::Block(b, None),
                markdown::render_block(block, diagrams),
            ),
        });
        div()
            .flex()
            .flex_col()
            .gap(gpui::px(10.))
            .line_height(gpui::relative(1.5))
            .children(column.collect::<Vec<_>>())
            .into_any_element()
    }

    fn block_anchor(
        &self,
        id: usize,
        spot: Spot,
        body: AnyElement,
        view: &Entity<Self>,
    ) -> AnyElement {
        let placed = self.reviewing.placement.get(spot);
        let body = match placed.iter().find(|p| matches!(p.state, State::Draft(_))) {
            _ if placed.is_empty() => body,
            Some(_) => mark::underline(
                body,
                Mark::Light,
                gpui::Rgba {
                    a: 0.55,
                    ..theme::attention()
                },
            ),
            None => mark::underline(body, Mark::Strong, theme::faint()),
        };
        let element = ElementId::NamedInteger("comment-block".into(), id as u64);
        let anchor = anchor_at(view, &self.reviewing.hovered, element, spot, body, 24.);
        with_below(anchor, self.below(id, spot, view))
    }

    /// What a diff line row adds: its comment button, whether it is in a
    /// commented range or the composer's, and the cards under it.
    pub(super) fn line_extra(
        &self,
        ix: usize,
        row: DiffRow,
        line: usize,
        view: &Entity<Self>,
    ) -> diff::Extra {
        let spot = Spot {
            entry: row.entry,
            item: row.item,
            part: Part::Line(line),
        };
        let composing = self.reviewing.composing.as_ref().is_some_and(|c| {
            same_item(c.spot, spot)
                && matches!(c.spot.part, Part::Line(end) if (c.from.unwrap_or(end)..=end).contains(&line))
        });
        let hovered = &self.reviewing.hovered;
        diff::Extra {
            button: (hovered.get() == Some(spot)).then(|| {
                let id = ElementId::NamedInteger("comment-line".into(), ix as u64);
                Self::shown_comment_button(id, spot, view)
            }),
            selected: composing || self.reviewing.placement.in_range(row.entry, row.item, line),
            below: self.below(ix, spot, view),
            on_hover: Some(hover_handler(view, hovered, spot)),
        }
    }

    /// Plan steps as anchors, with their comments under them.
    pub(super) fn plan_steps(
        &self,
        ix: usize,
        key: Key,
        view: &Entity<Self>,
    ) -> impl Fn(usize, gpui::Div) -> AnyElement + use<> {
        let view = view.clone();
        let placement = Rc::clone(&self.reviewing.placement);
        let composing = self.reviewing.composing.clone();
        let editor = self.reviewing.comment_editor.clone();
        let hovered = Rc::clone(&self.reviewing.hovered);
        move |step, body| {
            let spot = Spot {
                entry: key.entry,
                item: key.item,
                part: Part::Step(step),
            };
            let id = ElementId::NamedInteger("comment-step".into(), (ix * 64 + step) as u64);
            let anchor = anchor_at(&view, &hovered, id, spot, body.into_any_element(), 34.);
            let cards = placement
                .get(spot)
                .iter()
                .enumerate()
                .map(|(k, placed)| plan_card(ix * 64 + 32 + k + step, placed, &view));
            let composer = composing.as_ref().filter(|c| c.spot == spot).map(|c| {
                comments::Composer {
                    location: &c.location,
                    editor: &editor,
                    can_suggest: false,
                    view: &view,
                }
                .render()
            });
            with_below(anchor, cards.chain(composer).collect())
        }
    }

    /// A review input's prompt: what it is and its summary, with the text
    /// the model read on request.
    pub(super) fn review_prompt(
        &self,
        ix: usize,
        key: Key,
        review: &ev_protocol::Review,
        text: &str,
        view: &Entity<Self>,
    ) -> AnyElement {
        let full = self.folds.full.contains(&key);
        comments::review_prompt(ix, key, review, text, full, view)
    }
}

/// A plan step's card; plan steps take no edits from their row, so the
/// card only shows.
fn plan_card(id: usize, placed: &Placed, view: &Entity<SessionView>) -> AnyElement {
    let index = match placed.state {
        State::Draft(i) => i,
        State::Sent(_) => usize::MAX,
    };
    let (edit_view, delete_view) = (view.clone(), view.clone());
    comments::card(
        id,
        placed,
        Actions {
            edit: Box::new(move |_, window, cx| {
                edit_view.update(cx, |v, cx| v.edit_comment(index, window, cx));
            }),
            delete: Box::new(move |_, _, cx| {
                delete_view.update(cx, |v, cx| v.delete_comment(index, cx));
            }),
            input: None,
        },
    )
}

fn same_item(a: Spot, b: Spot) -> bool {
    a.entry == b.entry && a.item == b.item
}

fn focus(editor: &Entity<Editor>, window: &mut Window, cx: &mut Context<SessionView>) {
    gpui::Focusable::focus_handle(editor.read(cx), cx).focus(window);
}

/// `path` relative to the session's directory when it is inside it.
fn relative(path: &str, cwd: &str) -> String {
    let cwd = cwd.trim_end_matches('/');
    match path.strip_prefix(cwd).and_then(|p| p.strip_prefix('/')) {
        Some(rest) if !cwd.is_empty() => rest.to_string(),
        _ => path.to_string(),
    }
}

/// The words of a block, or of item `list` of a list block.
pub fn block_text(block: &Block, list: Option<usize>) -> String {
    match block {
        Block::Paragraph(inline) | Block::Heading(_, inline) => inline.text.clone(),
        Block::Code { text, .. } => text.trim_end().to_string(),
        Block::List { items, .. } => match list.and_then(|i| items.get(i)) {
            Some(item) => blocks_text(item),
            None => items
                .iter()
                .map(|i| blocks_text(i))
                .collect::<Vec<_>>()
                .join("\n"),
        },
        Block::Quote(blocks) => blocks_text(blocks),
        Block::Diagram { source, .. } => source.trim_end().to_string(),
        Block::Table { head, rows, .. } => std::iter::once(head)
            .chain(rows)
            .map(|row| {
                let cells: Vec<&str> = row.iter().map(|c| c.text.as_str()).collect();
                format!("| {} |", cells.join(" | "))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Block::Rule => String::new(),
    }
}

fn blocks_text(blocks: &[Block]) -> String {
    blocks
        .iter()
        .map(|b| block_text(b, None))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `body` as an anchor at `spot`, with a comment button while `hovered`
/// holds it.
fn anchor_at(
    view: &Entity<SessionView>,
    hovered: &Rc<Cell<Option<Spot>>>,
    id: ElementId,
    spot: Spot,
    body: AnyElement,
    inset: f32,
) -> gpui::Stateful<gpui::Div> {
    let button = (hovered.get() == Some(spot)).then(|| {
        let id = ElementId::NamedChild(Box::new(id.clone()), "comment".into());
        SessionView::shown_comment_button(id, spot, view)
    });
    comments::anchor(id, body, button, inset, hover_handler(view, hovered, spot))
}

/// Keeps `hovered` on `spot` while the pointer is over its anchor, and
/// draws again when it changes.
fn hover_handler(
    view: &Entity<SessionView>,
    hovered: &Rc<Cell<Option<Spot>>>,
    spot: Spot,
) -> comments::OnHover {
    let (view, hovered) = (view.clone(), Rc::clone(hovered));
    Box::new(move |on: &bool, _: &mut gpui::Window, cx: &mut gpui::App| {
        let was = hovered.get();
        if *on {
            hovered.set(Some(spot));
        } else if was == Some(spot) {
            hovered.set(None);
        }
        if hovered.get() != was {
            view.update(cx, |_, cx| cx.notify());
        }
    })
}

/// An anchor with the cards under it; the anchor alone when it has none.
fn with_below(anchor: gpui::Stateful<gpui::Div>, below: Vec<AnyElement>) -> AnyElement {
    if below.is_empty() {
        return anchor.into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .child(anchor)
        .children(below)
        .into_any_element()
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
            view.relayout(true);
            view
        })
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

    #[test]
    fn paths_read_from_the_session_directory() {
        assert_eq!(relative("/w/src/a.rs", "/w"), "src/a.rs");
        assert_eq!(relative("/w/src/a.rs", "/w/"), "src/a.rs");
        assert_eq!(relative("/other/a.rs", "/w"), "/other/a.rs");
        assert_eq!(relative("/wx/a.rs", "/w"), "/wx/a.rs");
    }

    #[test]
    fn blocks_quote_their_words() {
        let blocks = markdown::parse("Intro **bold**.\n\n- one\n- two `x`\n\n```\ncode\n```\n");
        assert_eq!(block_text(&blocks[0], None), "Intro bold.");
        assert_eq!(block_text(&blocks[1], Some(1)), "two x");
        assert_eq!(block_text(&blocks[2], None), "code");
    }
}
