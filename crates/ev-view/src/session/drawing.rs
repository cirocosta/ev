//! Drawing the rows of the transcript list.

use std::borrow::Cow;
use std::rc::Rc;

use ev_gui::{
    AnyElement, App, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Pixels,
    StatefulInteractiveElement, Styled, Window, div, list, prelude::FluentBuilder, px,
};
use ev_protocol::{Entry, Item, Turn};

use super::rows::{
    DiffLine, DiffRow, PREVIEW_BLOCKS, Row, Step, TestRow, ToolView, row_entry, step_quiet,
    stream_key, tool_view,
};
use super::{Key, SessionView};
use crate::border;
use crate::cards;
use crate::diff;
use crate::markdown::{self, Block};
use crate::question;
use crate::refs;
use crate::review;
use crate::subagent::Child;
use crate::theme;
use crate::tools;

struct ForkTip(String);

impl ev_gui::Render for ForkTip {
    fn render(&mut self, _: &mut Window, _: &mut ev_gui::Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(480.))
            .p_2()
            .bg(theme::selected())
            .text_xs()
            .child(self.0.clone())
    }
}

impl SessionView {
    /// The transcript's rows. The list lays them out apart from the rest
    /// of the tree, so they inherit no text style: each row sets the
    /// transcript's size itself.
    pub(super) fn transcript_list(&self, view: &Entity<Self>, cx: &ev_gui::App) -> ev_gui::List {
        // SVG completion can reflow a cached pane without a session event.
        let revision = crate::svg::revision(cx);
        if self.svg_revision.replace(revision) != revision {
            self.mark_latest_unseen();
        }
        let rows_view = view.clone();
        list(self.list.clone(), move |ix, _window, cx| {
            rows_view.update(cx, |session, cx| session.render_row(ix, &rows_view, cx))
        })
        .flex_1()
        .pb(px(super::TRANSCRIPT_BOTTOM_PADDING))
    }

    fn activity_card(&self, ix: usize, turn: &Turn, key: Key, view: &Entity<Self>) -> AnyElement {
        let summary = super::rows::activity_summary(
            turn,
            self.activity_context(self.transcript_of(key).expect("activity transcript"), key),
            &self.tool_views,
        );
        cards::activity(
            ix,
            key,
            &summary.calls,
            self.cwd_for(key),
            self.feed_search.is_some() || !self.folds.activities.contains(&key),
            (summary.live, summary.failed),
            summary.thinking,
            view,
        )
    }

    fn render_row(&self, ix: usize, view: &Entity<Self>, cx: &mut App) -> AnyElement {
        let _colors = cards::colors::scope(self.showcase.semantic());
        let _trace = crate::perf::span(c"row");
        let empty = || div().into_any_element();
        let Some((row, _)) = self.rows.get(ix).copied() else {
            return empty();
        };
        let entries = &self.transcript.entries;
        let previous = ix
            .checked_sub(1)
            .and_then(|i| self.rows.get(i))
            .map(|r| r.0);
        let Some(Entry::Turn(turn)) = entries.get(row_entry(row)) else {
            return match (row, entries.get(row_entry(row))) {
                (Row::Setup(entry), Some(Entry::Setup(setup))) => pad(
                    cards::setup(ix, entry, setup, self.folds.setup.contains(&entry), view),
                    14.,
                ),
                (Row::SetupDetails(_), Some(Entry::Setup(setup))) => pad(
                    nest(
                        cards::setup_details(setup, &self.transcript.state.session.cwd, view),
                        2.,
                    ),
                    0.,
                ),
                (Row::Note(_), Some(Entry::Note(note))) => {
                    let top = if self.spoken_row(previous) && spoken(note) {
                        6.
                    } else {
                        16.
                    };
                    pad(self.note_card(Key::top(row_entry(row), 0), note, view), top)
                }
                (Row::Voice(_, line), _) => self.voice_line_row(line, previous),
                _ => empty(),
            };
        };
        let body = match row {
            Row::Turn(entry) => {
                let collapsed = (!self.folds.open.contains(&entry)).then(|| {
                    let text = prompt(turn);
                    if text.starts_with(crate::jev::RESUME) {
                        return Cow::Borrowed("Resumed the goal");
                    }
                    match crate::jev::continuation(text) {
                        Some(reason) => Cow::Owned(format!(
                            "Continued after Jev \u{b7} {}",
                            crate::cards::capitalize(reason)
                        )),
                        None => Cow::Borrowed(text),
                    }
                });
                let header = cards::turn_header(
                    turn,
                    self.turn_number(entry),
                    entry,
                    collapsed.as_deref(),
                    self.transcript.state.authors().len() > 1,
                    view,
                );
                let top = match previous {
                    None => 14.,
                    Some(Row::Turn(e)) if !self.folds.open.contains(&e) => 6.,
                    Some(_) => 22.,
                };
                return pad(header, top);
            }
            Row::TurnEnd(entry) => return pad(self.turn_end(entry, turn, view), 10.),
            Row::Child(call, step) => return self.render_step(ix, call, step, previous, view, cx),
            Row::Test(test) => return self.test_row(ix, turn, test, view),
            Row::Diff(row) => return self.diff_row(ix, turn, row, view),
            Row::Activity(entry, start) => {
                self.activity_card(ix, turn, Key::top(entry, start), view)
            }
            Row::Plan(entry, item) => self.plan_card(ix, turn, Key::top(entry, item), view),
            Row::Item(entry, item) | Row::Nested(entry, item) => {
                self.item_card(ix, Key::top(entry, item), turn.items.get(item), view, cx)
            }
            Row::Stream(_, part) => self.stream_card(ix, part, view),
            Row::Compacting(_) => self.compaction_card(),
            Row::Setup(_) | Row::SetupDetails(_) | Row::Note(_) | Row::Voice(..) => empty(),
        };
        let top = self.spacing(row, previous);
        let framed = match row {
            Row::Item(_, item) | Row::Nested(_, item) => matches!(
                turn.items.get(item),
                Some(Item::Tool(tool)) if tools::has_diff(&tool.call, tool.result.as_ref())
            ),
            _ => false,
        };
        if let Row::Nested(..) = row {
            return pad_activity(nest(body, 0.), top, framed);
        }
        if self.activity_row(row) {
            pad_activity(body, top, framed)
        } else {
            pad(body, top)
        }
    }

    /// A file or a case of a test run, hung from a rule under its call's
    /// mark.
    fn test_row(&self, ix: usize, turn: &Turn, row: TestRow, view: &Entity<Self>) -> AnyElement {
        let Some(Item::Tool(tool)) = turn.items.get(row.item) else {
            return div().into_any_element();
        };
        let shown = self.tool_view(row.key(), tool);
        let Some(file) = shown.tests.as_ref().and_then(|t| t.files.get(row.file)) else {
            return div().into_any_element();
        };
        let toggle = {
            let view = view.clone();
            move |_: &ev_gui::ClickEvent, _: &mut Window, cx: &mut ev_gui::App| {
                view.update(cx, |v, cx| v.toggle_test(row, cx));
            }
        };
        let body = match row.case.and_then(|c| file.cases.get(c)) {
            None => {
                let open = self.folds.test_open(row, file.failed);
                cards::test_file(ix, file, &self.transcript.state.session.cwd, open, toggle)
            }
            Some(case) => {
                let failed = case.status == tools::CaseStatus::Fail;
                let open = case.opens() && self.folds.test_open(row, failed);
                cards::test_case(ix, case, open, toggle)
            }
        };
        let spot = review::Spot {
            entry: row.entry,
            item: row.item,
            part: review::Part::Test(row.file, row.case),
        };
        let body = cards::hang(self.anchored(ix, spot, body, view));
        pad_activity(if row.nested { nest(body, 2.) } else { body }, 0., false)
    }

    /// A line of a call's diff, in the diff's box under the call.
    fn diff_row(&self, ix: usize, turn: &Turn, row: DiffRow, view: &Entity<Self>) -> AnyElement {
        let Some(Item::Tool(tool)) = turn.items.get(row.item) else {
            return div().into_any_element();
        };
        let shown = self.tool_view(Key::top(row.entry, row.item), tool);
        let tools::Body::Diff(diff) = &shown.body else {
            return div().into_any_element();
        };
        let id = ElementId::NamedInteger("diff".into(), ix as u64);
        let edge = row.edge;
        let body = match row.line {
            DiffLine::Line(line) => {
                let extra = self.line_extra(ix, row, line, view);
                // one layer per line: its fills and frame skip the bounds tree.
                cards::layer(diff::row(diff, id, line, edge, extra)).into_any_element()
            }
            DiffLine::ShowAll(hidden) => {
                let view = view.clone();
                let key = Key::top(row.entry, row.item);
                diff::show_all(diff, id, hidden, edge, move |_, cx| {
                    view.update(cx, |v, cx| v.toggle_full(key, cx));
                })
            }
        };
        pad_activity(
            if row.nested { nest(body, 0.) } else { body },
            0.,
            edge.first || edge.last,
        )
    }

    /// The plan of a turn, at its first plan call `key`.
    fn plan_card(&self, ix: usize, turn: &Turn, key: Key, view: &Entity<Self>) -> AnyElement {
        if let Some(Item::Tool(tool)) = turn.items.get(key.item)
            && let Some(card) = self.search_tool_card(ix, key, tool, view)
        {
            return card;
        }
        match turn.plan() {
            Some(plan) => {
                let steps = self.plan_steps(ix, key, view);
                cards::plan(ix, key, plan, self.folds.plan_open(turn, key), &steps, view)
            }
            None => div().into_any_element(),
        }
    }

    /// One item, of this session or of a child; a child's messages are
    /// muted and its approvals cannot be answered from here.
    #[allow(clippy::too_many_lines)] // one match over every kind of item.
    fn item_card(
        &self,
        ix: usize,
        key: Key,
        item: Option<&Item>,
        view: &Entity<Self>,
        cx: &mut App,
    ) -> AnyElement {
        let whole = review::Spot {
            entry: key.entry,
            item: key.item,
            part: review::Part::Whole,
        };
        let top = key.call.is_none();
        match item {
            Some(Item::User {
                text,
                author,
                input,
                attachments,
                ..
            }) => self.user_item(ix, key, (text, author.as_ref(), input, attachments), view),
            Some(Item::Assistant {
                text,
                interrupted,
                marks,
                ..
            }) => {
                let blocks = self.blocks(key, text);
                let mut diagrams = self.diagrams(key, view);
                if !marks.is_empty() {
                    diagrams.refs = self.refs(key, text, marks, view);
                }
                let markdown = if top {
                    self.answer_blocks(ix, key, &blocks, &diagrams, view)
                } else {
                    self.child_markdown(key, &blocks, &diagrams)
                };
                let markdown = if self.folds.latest == Some(key) {
                    div()
                        .w_full()
                        .debug_selector(|| "answer-clip".into())
                        .child(markdown)
                        .into_any_element()
                } else {
                    cards::disclosure::markdown(key, self.folds.text_full(key), markdown, view)
                        .into_any_element()
                };
                let fork = self.fork_button(ix, key, view);
                let card = cards::assistant(
                    ix,
                    view,
                    move |v, cx| v.copy_message(key, cx),
                    markdown,
                    *interrupted,
                    fork,
                );
                if key.call.is_none() {
                    return card;
                }
                child_answer(card)
            }
            Some(Item::Tool(tool)) if tool.call.name == "session_send" => {
                let details = self.folds.full.contains(&key);
                let machine = self.machine_for(key);
                let shown = self.tool_view(key, tool);
                let summary = shown.coordination.as_deref().unwrap_or_default();
                let card = cards::peer_sent(key, tool, summary, machine, details, view);
                if top {
                    self.anchored(ix, whole, card, view)
                } else {
                    card
                }
            }
            Some(Item::Tool(tool)) if top => {
                let card = self.tool_card(ix, key, tool, view, cx);
                self.anchored(ix, whole, card, view)
            }
            Some(Item::Tool(tool)) => self.tool_card(ix, key, tool, view, cx),
            Some(Item::Approval {
                approval, decision, ..
            }) => {
                let answer = match key.call {
                    None => self.answer(approval),
                    Some(_) => cards::Answer {
                        open: false,
                        busy: false,
                    },
                };
                let full = self.folds.full.contains(&key);
                let label = self.approval_label(key, approval);
                cards::approval(
                    (ix, key, full),
                    approval,
                    label.as_deref(),
                    decision.as_ref(),
                    answer,
                    self.several(key),
                    view,
                )
            }
            Some(Item::Question {
                question, answer, ..
            }) => {
                let card = match answer {
                    Some(answer) => question::answered(
                        ix,
                        key,
                        question,
                        answer,
                        (self.folds.calls.contains(&key), self.several(key)),
                        view,
                    ),
                    None => question::waiting(
                        question,
                        self.question_form(key, question).is_some(),
                        view,
                    ),
                };
                if top {
                    return self.anchored(ix, whole, card, view);
                }
                card
            }
            Some(Item::Thinking {
                text,
                duration_ms,
                ended,
                truncated,
                interrupted,
                ..
            }) => {
                let toggle = view.clone();
                cards::thinking(
                    ix,
                    text,
                    *duration_ms,
                    *ended,
                    *truncated,
                    *interrupted,
                    self.folds.calls.contains(&key),
                    move |cx| {
                        toggle.update(cx, |v, cx| v.toggle(key, cx));
                    },
                )
            }
            Some(Item::Memory { recall, .. }) => {
                let toggle = view.clone();
                cards::recalled(ix, recall, self.folds.calls.contains(&key), move |cx| {
                    toggle.update(cx, |v, cx| v.toggle(key, cx));
                })
            }
            Some(Item::Note(note)) => self.note_card(key, note, view),
            None => div().into_any_element(),
        }
    }

    fn note_card(&self, key: Key, note: &ev_protocol::Note, view: &Entity<Self>) -> AnyElement {
        let link = match note {
            ev_protocol::Note::PeerMail {
                mail, delivered, ..
            } => {
                let machine = if mail.from.machine.is_empty() {
                    self.machine_for(key).to_owned()
                } else {
                    mail.from.machine.clone()
                };
                return cards::peer_mail(
                    key,
                    mail,
                    *delivered,
                    machine,
                    self.folds.full.contains(&key),
                    view,
                );
            }
            ev_protocol::Note::PeerMailHistory { text, .. } => {
                return cards::peer_history(key, text, self.folds.full.contains(&key), view);
            }
            ev_protocol::Note::ForkCreated { fork, .. } => {
                Some(("Created fork: ", &fork.title, &fork.session, None))
            }
            ev_protocol::Note::ForkOrigin { origin, .. } => Some((
                "Forked from ",
                &origin.title,
                &origin.session,
                Some(origin.seq),
            )),
            _ => None,
        };
        if let Some((prefix, title, session, seq)) = link {
            let text = format!("{prefix}{title}");
            let tip = text.clone();
            let request = super::OpenSession {
                machine: self.machine_for(key).to_owned(),
                session: session.clone(),
            };
            let view = view.clone();
            let link = div()
                .id(cards::hashed("fork-link", key))
                .debug_selector(|| "fork-provenance-link".into())
                .min_w_0()
                .truncate()
                .cursor_pointer()
                .rounded_sm()
                .focusable()
                .tab_index(0)
                .on_key_down(ev_view_ui::controls::tab_navigation)
                .hover(|link| link.text_color(theme::link()))
                .focus(|link| link.bg(theme::selected()))
                .tooltip(move |_, cx| ev_gui::AppContext::new(cx, |_| ForkTip(tip.clone())).into())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view.update(cx, |_, cx| match seq {
                        Some(seq) => cx.emit(super::OpenAt {
                            session: request.clone(),
                            seq,
                        }),
                        None => cx.emit(request.clone()),
                    });
                })
                .child(text);
            return cards::rule_note_content(link).into_any_element();
        }
        match self.shown_transcript(key).entries.get(key.entry) {
            Some(Entry::Turn(turn)) => cards::turn_note(note, self.cwd_for(key), turn),
            _ => cards::note(note, self.cwd_for(key)),
        }
    }

    pub(super) fn machine_for(&self, key: Key) -> &str {
        key.call
            .and_then(|call| self.children.get(&call))
            .map_or(&self.machine, |child| &child.machine)
    }

    /// Whether the session shows names: it has inputs from several people.
    fn several(&self, key: Key) -> bool {
        self.shown_transcript(key).state.authors().len() > 1
    }

    fn cwd_for(&self, key: Key) -> &str {
        self.shown_transcript(key).state.session.cwd.as_str()
    }

    fn approval_label(&self, key: Key, approval: &ev_protocol::Approval) -> Option<String> {
        match self.shown_transcript(key).entries.get(key.entry) {
            Some(Entry::Turn(turn)) => cards::approval_label(turn, approval),
            _ => None,
        }
    }

    /// A prompt of this session or of a child: a review reads as its
    /// comments, and a voice delegation carries its mark.
    fn user_item(
        &self,
        ix: usize,
        key: Key,
        (text, author, input, attachments): (
            &str,
            Option<&ev_protocol::Author>,
            &str,
            &[ev_protocol::Attachment],
        ),
        view: &Entity<Self>,
    ) -> AnyElement {
        let mut card = if let Some(review) = self.review_of(input) {
            self.review_prompt(ix, key, review, text, view)
        } else {
            self.user_card(ix, key, text, attachments, view)
        };
        if let Some(author) = author.filter(|_| self.several(key)) {
            card = cards::authored(author, card);
        }
        if key.call.is_some() {
            return card;
        }
        if let Some(status) = self.delegation(input) {
            card = div()
                .flex()
                .flex_col()
                .child(card)
                .child(crate::voice::delegation(status))
                .into_any_element();
        }
        let whole = review::Spot {
            entry: key.entry,
            item: key.item,
            part: review::Part::Whole,
        };
        self.anchored(ix, whole, card, view)
    }

    fn child_markdown(
        &self,
        key: Key,
        blocks: &[Block],
        diagrams: &markdown::Diagrams,
    ) -> AnyElement {
        let id = cards::hashed("answer-selection", key);
        crate::selection::scope_as(id, |selection| {
            markdown::render(blocks, &diagrams.selectable(selection))
        })
        .clip_height((!self.folds.text_full(key)).then(|| px(cards::disclosure::CAP)))
        .into_any_element()
    }

    /// A line being spoken, after every entry.
    fn voice_line_row(&self, line: usize, previous: Option<Row>) -> AnyElement {
        let Some(line) = self.voice_lines.get(line) else {
            return div().into_any_element();
        };
        let top = if self.spoken_row(previous) { 6. } else { 16. };
        pad(crate::voice::spoken(&line.role, &line.text, true), top)
    }

    /// Whether a row is a line of the voice, so the next one sits close.
    fn spoken_row(&self, row: Option<Row>) -> bool {
        match row {
            Some(Row::Voice(..)) => true,
            Some(Row::Note(e)) => {
                matches!(self.transcript.entries.get(e), Some(Entry::Note(note)) if spoken(note))
            }
            _ => false,
        }
    }

    /// A part of the streaming text, drawn as its message will be: a
    /// final block, or the blocks that may still change. The first part
    /// carries the message's copy button.
    fn stream_card(&self, ix: usize, part: usize, view: &Entity<Self>) -> AnyElement {
        let _trace = crate::perf::span(c"stream");
        let [kept, tail] = self.stream_markdown.parts();
        if part == usize::MAX {
            let Some(key) = stream_key(&self.transcript) else {
                return div().into_any_element();
            };
            let diagrams = self.diagrams(key, view).grouped(&[kept, tail]);
            let blocks = kept.iter().chain(tail).take(PREVIEW_BLOCKS).cloned();
            let blocks = Rc::new(blocks.collect::<Vec<_>>());
            let clip = crate::selection::ClipBounds::default();
            let markdown = collapsed_stream_column(
                clip.clone(),
                key,
                blocks,
                diagrams,
                self.list_width.get().map_or(px(640.), column_width),
                self.rows[ix].1,
            );
            let markdown = cards::disclosure::markdown(key, false, markdown, view)
                .clip_bounds(clip)
                .into_any_element();
            return cards::assistant(ix, view, Self::copy_stream, markdown, false, None);
        }
        let growing = kept.get(part..=part).is_none();
        let blocks = kept.get(part..=part).unwrap_or(tail);
        // the message's diagrams share one scale and a source switch, keyed
        // by the item the message will land as.
        let mut diagrams = stream_key(&self.transcript)
            .map(|key| self.diagrams(key, view))
            .unwrap_or_default()
            .grouped(&[kept, tail]);
        // the paragraph that grows fades in its new words.
        if growing && let Some(markdown::Block::Paragraph(inline)) = blocks.last() {
            diagrams.reveal = self.stream_reveal.borrow_mut().update(
                (kept.len(), tail.len()),
                inline.text.len(),
                ev_gui::animation_clock(),
            );
        }
        let search = stream_key(&self.transcript)
            .and_then(|key| self.stream_search_decoration(key, part, kept, tail));
        let markdown = stream_part(
            stream_key(&self.transcript),
            part,
            blocks,
            &diagrams,
            search,
        );
        if part > 0 {
            markdown
        } else {
            cards::assistant(ix, view, Self::copy_stream, markdown, false, None)
        }
    }

    fn tool_card(
        &self,
        ix: usize,
        key: Key,
        tool: &ev_protocol::ToolCallItem,
        view: &Entity<Self>,
        cx: &mut App,
    ) -> AnyElement {
        if let Some(terminal) = self.terminal_card(key, view, cx) {
            let metadata = tool.call.name == "experiment"
                || tool.result.as_ref().is_some_and(|r| {
                    r.failed
                        || r.interrupted
                        || r.skipped
                        || r.attachments.as_ref().is_some_and(|a| !a.is_empty())
                        || r.facts.as_ref().is_some_and(|f| f.tests.is_some())
                });
            return if metadata {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(terminal)
                    .child(self.original_tool_card(ix, key, tool, view))
                    .into_any_element()
            } else {
                terminal
            };
        }
        let card = self.original_tool_card(ix, key, tool, view);
        self.original_shell_header(key, card, view)
    }

    fn original_tool_card(
        &self,
        ix: usize,
        key: Key,
        tool: &ev_protocol::ToolCallItem,
        view: &Entity<Self>,
    ) -> AnyElement {
        if let Some(card) = self.search_tool_card(ix, key, tool, view) {
            return card;
        }
        let shown = self.tool_view(key, tool);
        let (status, body) = (&shown.status, &shown.body);
        let raw = self.folds.raw.contains(&key);
        let listing = if let Some(preview) = shown.mcp.as_ref() {
            Some(cards::Listing::Mcp {
                preview,
                sections: [0_u8, 1, 2].map(|i| self.folds.mcp_sections.contains(&(key, i))),
            })
        } else {
            tool_listing(&shown, raw, tool)
        };
        if let Some(tests) = &shown.tests {
            // only this session's tests list their files, in the rows under
            // the call.
            let open = key.call.is_none() && self.folds.tests_open(key, tests.failed > 0);
            return cards::tests(ix, key, tool, tests, open, view);
        }
        // this session's diffs show in the rows under the call.
        let rows = key.call.is_none() && matches!(body, tools::Body::Diff(_));
        let expanded = if rows {
            self.folds.diff_open(key, self.cwd_for(key), tool)
        } else {
            self.folds.calls.contains(&key)
        };
        // only this session's calls show their children in place.
        let child = match key.call {
            None => self.children.get(&(key.entry, key.item)),
            Some(_) => None,
        };
        let delegation =
            tools::agent_delegation(tool, &self.shown_transcript(key).state.delegations);
        let durable = key.call.is_none() && delegation.is_some_and(|d| d.call == tool.call.id);
        let shown = cards::Shown {
            expanded,
            full: self.folds.full.contains(&key),
            inline: expanded && ((!durable && child.is_some()) || rows),
            live: child
                .filter(|_| !expanded && !durable)
                .and_then(Child::live),
        };
        let machine = self.machine_for(key);
        let card = cards::tool(
            ix,
            key,
            tool,
            (status, body, listing, shown),
            (machine, self.cwd_for(key), delegation),
            view,
        );
        let attachments = tool.result.as_ref().and_then(|r| r.attachments.as_deref());
        if !expanded || attachments.is_none() {
            return self.search_tool_badge(key, card);
        }
        div()
            .flex()
            .flex_col()
            .child(card)
            .child(
                div()
                    .ml(px(cards::DISCLOSURE_WIDTH + cards::MARK_WIDTH))
                    .mt(px(-4.))
                    .pt_1()
                    .pb_1()
                    .mb_1()
                    .flex()
                    .flex_wrap()
                    .gap_1p5()
                    .children(
                        attachments
                            .into_iter()
                            .flatten()
                            .enumerate()
                            .map(|(index, a)| {
                                let shot = (
                                    a,
                                    self.attaching.thumb(&a.reference).map(|t| t.image.clone()),
                                );
                                cards::thumbnail(ix, index, key, &shot, view)
                            }),
                    ),
            )
            .into_any_element()
    }

    /// A step of a child, hung from a rule under its subagent call's mark.
    fn render_step(
        &self,
        ix: usize,
        call: (usize, usize),
        step: Step,
        previous: Option<Row>,
        view: &Entity<Self>,
        cx: &mut App,
    ) -> AnyElement {
        let Some(child) = self.children.get(&call) else {
            return div().into_any_element();
        };
        let turn = |entry: usize| match child.transcript.entries.get(entry) {
            Some(Entry::Turn(turn)) => Some(turn),
            _ => None,
        };
        let empty = || div().into_any_element();
        let body = match step {
            Step::Activity(entry, start) => turn(entry).map_or_else(empty, |t| {
                self.activity_card(ix, t, Key::child(call, entry, start), view)
            }),
            Step::Empty => cards::child_status(child.status()),
            Step::Note(entry) => match child.transcript.entries.get(entry) {
                Some(Entry::Note(note)) => self.note_card(Key::child(call, entry, 0), note, view),
                _ => empty(),
            },
            Step::Item(entry, item) => turn(entry).map_or_else(empty, |t| {
                self.item_card(
                    ix,
                    Key::child(call, entry, item),
                    t.items.get(item),
                    view,
                    cx,
                )
            }),
            Step::Nested(entry, item) => turn(entry).map_or_else(empty, |t| {
                nest(
                    self.item_card(
                        ix,
                        Key::child(call, entry, item),
                        t.items.get(item),
                        view,
                        cx,
                    ),
                    0.,
                )
            }),
            Step::Plan(entry, item) => turn(entry).map_or_else(empty, |t| {
                self.plan_card(ix, t, Key::child(call, entry, item), view)
            }),
        };
        let quiet = |r: Option<Row>| match r {
            Some(Row::Child(c, s)) => step_quiet(&child.transcript, s) || c != call,
            _ => true,
        };
        let top = if quiet(Some(Row::Child(call, step))) && quiet(previous) {
            0.
        } else {
            6.
        };
        let hung = border::single(
            div()
                .debug_selector(|| "child-activity".into())
                .ml(px(cards::DISCLOSURE_WIDTH + cards::MARK_CENTER))
                .pl(px(cards::MARK_WIDTH - cards::MARK_CENTER + 4.))
                .border_l_1()
                .border_color(theme::border())
                .pt(px(top))
                .child(body),
        )
        .into_any_element();
        pad_activity(hung, 0., true)
    }

    /// activity stays on its own rail, including the rows opened beneath it.
    /// pending decisions stay on the prose edge so they do not recede.
    pub(super) fn activity_row(&self, row: Row) -> bool {
        match row {
            Row::Activity(..)
            | Row::Nested(..)
            | Row::Child(..)
            | Row::Test(_)
            | Row::Diff(_)
            | Row::Plan(..) => true,
            Row::Item(e, i) => matches!(
                self.transcript.item(e, i),
                Some(
                    Item::Tool(_)
                        | Item::Thinking { .. }
                        | Item::Memory { .. }
                        | Item::Approval {
                            decision: Some(_),
                            ..
                        }
                        | Item::Question {
                            answer: Some(_),
                            ..
                        }
                )
            ),
            _ => false,
        }
    }

    /// tight within activity, with a pause before returning to the narrative.
    pub(super) fn spacing(&self, row: Row, previous: Option<Row>) -> f32 {
        row_spacing(
            row,
            self.activity_row(row),
            previous.is_some_and(|r| self.activity_row(r)),
        )
    }

    fn answer(&self, approval: &ev_protocol::Approval) -> cards::Answer {
        let state = &self.transcript.state;
        cards::Answer {
            open: !state.closed && state.approval.as_ref() == Some(approval),
            busy: self.steering.deciding.as_ref() == Some(&approval.id),
        }
    }

    /// What the inspector's lists read as they prepaint.
    pub(crate) fn inspected_transcript(&self) -> &ev_protocol::Transcript {
        &self.transcript
    }

    pub(super) fn tool_view(&self, key: Key, tool: &ev_protocol::ToolCallItem) -> Rc<ToolView> {
        tool_view(&self.tool_views, key, tool, self.folds.calls.contains(&key))
    }

    pub(super) fn blocks(&self, key: Key, text: &str) -> Rc<Vec<Block>> {
        self.markdown
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| Rc::new(markdown::parse(text)))
            .clone()
    }

    /// What the reader may do with the diagrams of the message at `key`.
    fn diagrams(&self, key: Key, view: &Entity<Self>) -> markdown::Diagrams {
        let sources = self
            .folds
            .sources
            .iter()
            .filter(|(k, _)| *k == key)
            .map(|&(_, hash)| hash)
            .collect();
        let expand_view = view.downgrade();
        let expand: markdown::Toggle = Rc::new(move |hash, window, cx| {
            let _ = expand_view.update(cx, |view, cx| view.open_diagram(key, hash, window, cx));
        });
        let view = view.clone();
        let mut diagrams = markdown::Diagrams::new(
            Rc::new(sources),
            Some(Rc::new(move |hash, _, cx| {
                view.update(cx, |v, cx| v.toggle_source(key, hash, cx));
            })),
        );
        diagrams.expand = Some(expand.clone());
        diagrams.expand_svg = Some(expand);
        diagrams
    }

    /// The refs of this session's answer at `key`: what each names, and
    /// a click that opens its latest call, the run or a later poll, in
    /// the transcript.
    fn refs(
        &self,
        key: Key,
        text: &str,
        marks: &[ev_protocol::Mark],
        view: &Entity<Self>,
    ) -> Option<Rc<markdown::Refs>> {
        self.refs
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                let mut tips = refs::tips(self.shown_transcript(key), text, marks);
                let files: std::collections::HashMap<_, _> = marks
                    .iter()
                    .filter(|m| {
                        m.kind == ev_protocol::MARK_FILE
                            && m.invalid.is_empty()
                            && !m.path.is_empty()
                    })
                    .map(|m| (m.src[0], (m.path.clone(), m.line)))
                    .collect();
                for (at, (path, _)) in &files {
                    tips.insert(
                        *at,
                        markdown::RefTip {
                            command: crate::inspector::workspace_path(path, self.cwd_for(key))
                                .into(),
                            status: "Open file in workspace".into(),
                            excerpt: Vec::new(),
                        },
                    );
                }
                if tips.is_empty() {
                    return None;
                }
                let calls = refs::targets(text, marks);
                let view = view.clone();
                Some(Rc::new(markdown::Refs {
                    tips,
                    open: Rc::new(move |at, _, cx| {
                        if let Some((path, line)) = files.get(&at) {
                            view.update(cx, |v, cx| v.open_file_link(key, path, *line, cx));
                            return;
                        }
                        let Some(call) = calls.get(&at) else {
                            return;
                        };
                        view.update(cx, |v, cx| {
                            if let Some((entry, item, _)) = refs::find_call(&v.transcript, call) {
                                v.jump((entry, item), cx);
                            }
                        });
                    }),
                }))
            })
            .clone()
    }

    pub(super) fn turn_number(&self, entry: usize) -> usize {
        self.transcript.turn_number(entry)
    }
}

fn tool_listing<'a>(
    shown: &'a ToolView,
    raw: bool,
    tool: &ev_protocol::ToolCallItem,
) -> Option<cards::Listing<'a>> {
    if matches!(shown.body, tools::Body::Program(_)) {
        return Some(cards::Listing::Program { source: raw });
    }
    if let Some(summary) = &shown.coordination {
        return Some(cards::Listing::Coordination { summary });
    }
    shown
        .machines
        .as_deref()
        .map(|rows| cards::Listing::Machines { rows, raw })
        .or_else(|| {
            shown
                .browser
                .as_ref()
                .map(|snapshot| cards::Listing::Browser { snapshot, raw })
        })
        .or_else(|| {
            shown
                .sessions
                .as_ref()
                .map(|result| cards::Listing::Sessions { result, raw })
        })
        .or_else(|| {
            (tool.call.name == "memory"
                && matches!(
                    tool.call
                        .arguments
                        .get("action")
                        .and_then(serde_json::Value::as_str),
                    Some("add" | "update" | "forget")
                )
                && tool
                    .result
                    .as_ref()
                    .is_some_and(|r| !r.failed && !r.interrupted && !r.skipped))
            .then_some(cards::Listing::Memory { raw })
        })
}

/// row grouping, shared by drawing and cached list-height invalidation.
pub(super) fn row_spacing(row: Row, activity: bool, previous_activity: bool) -> f32 {
    if matches!(
        row,
        Row::Nested(..) | Row::Child(..) | Row::Test(_) | Row::Diff(_)
    ) {
        return 0.;
    }
    // streaming parts use the same gap as committed Markdown blocks.
    if matches!(row, Row::Stream(_, part) if part > 0 && part != usize::MAX) {
        return 10.;
    }
    match (activity, previous_activity) {
        (true, true) => 0.,
        (true, false) => 18.,
        (false, true) => 24.,
        (false, false) => 16.,
    }
}

/// How wide `pad` makes the reading column in a list `list` wide.
pub(super) fn column_width(list: Pixels) -> Pixels {
    (list - px(2. * theme::READING_INSET)).clamp(px(0.), px(theme::READING_MEASURE))
}

/// A row in the reading column, `top` pixels under the one before, in
/// the transcript's text size. Blocks center by auto margins, which
/// layout does cheaper than a flex row.
fn pad(body: AnyElement, top: f32) -> AnyElement {
    column(body, top, false, false)
}

fn pad_activity(body: AnyElement, top: f32, framed: bool) -> AnyElement {
    column(body, top, true, framed)
}

fn column(body: AnyElement, top: f32, activity: bool, framed: bool) -> AnyElement {
    let column = div()
        .debug_selector(|| "transcript-column".into())
        .w_full()
        .max_w(px(theme::READING_MEASURE))
        .mx_auto()
        .when(activity, |column| {
            column
                .debug_selector(|| "activity-gutter".into())
                .mt(px(top))
                .border_l_1()
                .border_color(theme::border())
                .pl(px(19.))
        })
        // only framed cards need margin containment; plain rows stay cheap blocks.
        .when(framed, |column| column.flex().flex_col())
        .when(!activity, |column| column.pt(px(top)))
        .child(body);
    let column = if activity {
        border::single(column).into_any_element()
    } else {
        column.into_any_element()
    };
    div()
        .text_size(px(theme::TEXT))
        .w_full()
        .px(px(theme::READING_INSET))
        .child(column)
        .into_any_element()
}

/// Whether a note is a line spoken in the voice.
fn spoken(note: &ev_protocol::Note) -> bool {
    matches!(note, ev_protocol::Note::Voice { voice, .. } if voice.action == ev_protocol::VOICE_UTTERANCE)
}

/// What the reader asked in a turn, shown when it is folded.
fn prompt(turn: &Turn) -> &str {
    turn.items
        .iter()
        .find_map(|item| match item {
            Item::User { text, .. } => Some(text.trim()),
            _ => None,
        })
        .unwrap_or_default()
}

// a child's words read quieter and smaller than the parent's.
fn child_answer(card: AnyElement) -> AnyElement {
    div()
        .text_size(px(theme::SMALL))
        .text_color(theme::muted())
        .child(card)
        .into_any_element()
}

/// one indentation level is enough beneath the shared activity guide.
fn nest(body: AnyElement, top: f32) -> AnyElement {
    div()
        .pl(px(cards::MARK_WIDTH))
        .pt(px(top))
        .child(body)
        .into_any_element()
}

/// What the streamed answer's growing paragraph showed of itself, and when
/// its parts appeared.
#[derive(Default)]
pub(super) struct TailReveal {
    at: Tail,
    len: usize,
    reveal: Rc<ev_gui::Reveal>,
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Tail {
    /// Not drawn yet: an answer streaming as the view opens shows whole.
    #[default]
    Unseen,
    /// The next answer streams in while the view shows it: its first
    /// paragraph fades in.
    Fresh,
    /// The paragraph after this many final blocks, the last of this many
    /// that may change.
    Block(usize, usize),
}

impl TailReveal {
    pub(super) fn fresh(&mut self) {
        *self = TailReveal {
            at: Tail::Fresh,
            ..TailReveal::default()
        };
    }

    /// Notes the growing paragraph `at` as `len` bytes drawn `now`, and
    /// returns what its glyphs fade in by while any still do.
    fn update(&mut self, at: (usize, usize), len: usize, now: u32) -> Option<Rc<ev_gui::Reveal>> {
        let block = Tail::Block(at.0, at.1);
        match self.at {
            Tail::Unseen => self.len = len,
            current if current == block => {
                if len < self.len {
                    // parsed again shorter: what remains shows whole.
                    self.reveal = Rc::default();
                } else {
                    Rc::make_mut(&mut self.reveal).grew(self.len, len, now);
                }
                self.len = len;
            }
            // a new paragraph, or the answer's first: it fades in whole.
            _ => {
                let mut reveal = ev_gui::Reveal::default();
                reveal.grew(0, len, now);
                self.reveal = Rc::new(reveal);
                self.len = len;
            }
        }
        self.at = block;
        self.reveal.fading(now).then(|| self.reveal.clone())
    }
}

/// A part of the streaming text with a selection of its own, kept apart
/// from the other parts' even when list rows move.
fn stream_part(
    key: Option<Key>,
    part: usize,
    blocks: &[markdown::Block],
    diagrams: &markdown::Diagrams,
    search: Option<crate::selection::Search>,
) -> AnyElement {
    let id = cards::hashed("stream-selection", (key, part));
    crate::selection::scope_as_search(id, search, |selection| {
        markdown::render_parts(&[blocks], &diagrams.selectable(selection))
    })
    .into_any_element()
}

#[cfg(test)]
thread_local! { static STREAM_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

fn collapsed_stream_column(
    clip: crate::selection::ClipBounds,
    key: Key,
    blocks: Rc<Vec<Block>>,
    diagrams: markdown::Diagrams,
    width: Pixels,
    stamp: u64,
) -> AnyElement {
    let estimates = blocks.clone();
    let count = blocks.len();
    let mut column = markdown::column::Column::new(
        cards::hashed("collapsed-stream", key),
        Some((stamp, width)),
        None,
        None,
    )
    .guessed(
        move |b, width| markdown::estimate(&estimates[b], width),
        markdown::column::Lean::Head,
        None,
    );
    let build: markdown::column::Build = Rc::new(move |b| {
        #[cfg(test)]
        STREAM_BUILDS.with(|n| n.set(n.get() + 1));
        crate::selection::scope_as(
            cards::hashed("collapsed-stream-selection", (key, b)),
            |selection| markdown::render(&blocks[b..=b], &diagrams.selectable(selection)),
        )
        .clip_bounds(clip.clone())
        .into_any_element()
    });
    for _ in 0..count {
        column.later(&build, 0..0);
    }
    column.into_any_element()
}

#[cfg(test)]
mod selection_identity_tests {
    use super::*;
    use ev_gui::{
        AppContext as _, Context, InteractiveElement, MouseButton, Render, TestAppContext,
    };

    struct VirtualStream {
        tail: usize,
    }
    impl Render for VirtualStream {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = format!(
                "{}tail {}",
                "Settled paragraph.\n\n".repeat(1000),
                self.tail
            );
            div()
                .w(px(640.))
                .max_h(px(240.))
                .overflow_hidden()
                .child(collapsed_stream_column(
                    crate::selection::ClipBounds::default(),
                    Key::top(0, 0),
                    Rc::new(markdown::parse(&text)),
                    markdown::Diagrams::default(),
                    px(640.),
                    self.tail as u64,
                ))
        }
    }
    #[ev_gui::test]
    fn collapsed_stream_tail_update_does_not_build_the_whole_settled_prefix(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, _| VirtualStream { tail: 0 });
        cx.simulate_resize(ev_gui::size(px(700.), px(600.)));
        cx.update(|window, cx| window.draw(cx).clear());
        STREAM_BUILDS.with(|n| n.set(0));
        view.update(cx, |view, cx| {
            view.tail += 1;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let built = STREAM_BUILDS.with(std::cell::Cell::get);
        assert!(
            built > 0 && built < 500,
            "built {built} of 1001 blocks for a small tail update"
        );
    }

    /// The fewest pixels a block can take: past the fold they still
    /// overflow it, and text landing there asks for no more frames.
    #[ev_gui::test]
    fn collapsed_stream_below_its_fold_builds_only_what_reaches_it(cx: &mut TestAppContext) {
        let events = crate::session::fixture::answer_session(1, "");
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = crate::session::test_view("test", "test", cx);
            view.apply(crate::session::batch(events[..4].to_vec()), cx);
            view.folds.open.extend(view.turn_entries());
            view.folds.latest = None;
            view.streamed.text = "---\n\n".repeat(100);
            view.relayout(true);
            view
        });
        cx.update(|window, cx| window.draw(cx).clear());
        for _ in 0..20 {
            if !markdown::column::asked() {
                break;
            }
            view.update(cx, |view, cx| view.panes.redraw_transcript(cx));
            cx.update(|window, cx| window.draw(cx).clear());
            cx.run_until_parked();
        }
        assert_eq!(
            cx.debug_bounds("answer-clip").unwrap().size.height,
            px(cards::disclosure::CAP)
        );
        assert!(cx.debug_bounds("answer-more").is_some());
        let shape = view.read_with(cx, |view, _| view.rows.last().unwrap().1);
        STREAM_BUILDS.with(|n| n.set(0));
        view.update(cx, |view, cx| {
            view.streamed.text.push_str("---\n\nmore");
            view.restream();
            view.panes.redraw_transcript(cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(
            view.read_with(cx, |view, _| view.rows.last().unwrap().1),
            shape
        );
        let built = STREAM_BUILDS.with(std::cell::Cell::get);
        assert!(built > 0 && built <= PREVIEW_BLOCKS, "built {built}");
        assert!(!markdown::column::asked(), "a frame below the fold");
    }

    struct FoldedStream {
        view: Entity<SessionView>,
        offset: f32,
        tail: usize,
        width: f32,
        height: f32,
    }
    impl Render for FoldedStream {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use std::fmt::Write as _;
            let lines = (0..30).fold(String::new(), |mut text, i| {
                writeln!(text, "line {i:02}").unwrap();
                text
            });
            let text = format!("Intro.\n\n```text\n{lines}\n```\n\nTail {}", self.tail);
            let clip = crate::selection::ClipBounds::default();
            let column = collapsed_stream_column(
                clip.clone(),
                Key::top(0, 0),
                Rc::new(markdown::parse(&text)),
                markdown::Diagrams::default(),
                px(self.width),
                self.tail as u64,
            );
            div()
                .w(px(self.width))
                .h(px(self.height))
                .overflow_hidden()
                .child(
                    div().relative().top(px(-self.offset)).child(
                        cards::disclosure::markdown(Key::top(0, 0), false, column, &self.view)
                            .clip_bounds(clip),
                    ),
                )
        }
    }
    #[ev_gui::test]
    fn collapsed_stream_selection_obeys_outer_fold_and_survives_scroll_and_tail(
        cx: &mut TestAppContext,
    ) {
        let view = cx.new(|cx| crate::session::closed_view("test", "test", cx));
        let (stream, cx) = cx.add_window_view(|_, _| FoldedStream {
            view,
            offset: 0.,
            tail: 0,
            width: 640.,
            height: 180.,
        });
        for _ in 0..3 {
            cx.update(|window, cx| window.draw(cx).clear());
            cx.run_until_parked();
        }
        let bounds = cx.debug_bounds("answer-clip").unwrap();
        assert_eq!(bounds.size.height, px(cards::disclosure::CAP));
        let from = bounds.origin + ev_gui::point(px(16.), px(60.));
        let to = bounds.origin + ev_gui::point(px(400.), px(500.));
        cx.simulate_mouse_down(from, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), ev_gui::Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_keystrokes("cmd-c");
        let before = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("selected code");
        assert!(before.contains("line 02"), "{before:?}");
        assert!(
            !before.contains("line 12"),
            "cannot select below visible viewport: {before:?}"
        );
        for tail in [0, 1] {
            stream.update(cx, |v, cx| {
                v.offset = 60.;
                v.tail = tail;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            cx.simulate_keystrokes("cmd-c");
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(before.clone()),
                "selection survives offset-only redraw and a changed tail"
            );
        }
        // a larger viewport still cannot select below the shared 240px fold.
        stream.update(cx, |v, cx| {
            v.offset = 0.;
            v.width = 600.;
            v.height = 900.;
            cx.notify();
        });
        cx.simulate_resize(ev_gui::size(px(700.), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let bounds = cx.debug_bounds("answer-clip").unwrap();
        cx.simulate_mouse_down(
            bounds.origin + ev_gui::point(px(16.), px(60.)),
            MouseButton::Left,
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_move(
            bounds.origin + ev_gui::point(px(400.), px(500.)),
            Some(MouseButton::Left),
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            bounds.origin + ev_gui::point(px(400.), px(500.)),
            MouseButton::Left,
            ev_gui::Modifiers::default(),
        );
        cx.simulate_keystrokes("cmd-c");
        let copy = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap();
        assert!(
            !copy.contains("line 15"),
            "outer fold bounds every block: {copy:?}"
        );
    }

    struct AnswerFold {
        view: Entity<SessionView>,
        key: Key,
    }
    impl Render for AnswerFold {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let full = self.view.read(cx).folds.full.contains(&self.key);
            let blocks = markdown::parse(&"paragraph\n\n".repeat(40));
            div().w(px(320.)).child(cards::disclosure::markdown(
                self.key,
                full,
                markdown::render(&blocks, &markdown::Diagrams::default()),
                &self.view,
            ))
        }
    }
    #[ev_gui::test]
    fn parent_and_child_disclosures_toggle_by_keyboard_and_keep_independent_full_keys(
        cx: &mut TestAppContext,
    ) {
        let view = cx.new(|cx| crate::session::closed_view("test", "test", cx));
        let parent = Key::top(0, 0);
        let child = Key::child((0, 1), 0, 0);
        for key in [parent, child] {
            let (_, cx) = cx.add_window_view(|_, cx| {
                cx.observe(&view, |_, _, cx| cx.notify()).detach();
                AnswerFold {
                    view: view.clone(),
                    key,
                }
            });
            cx.simulate_resize(ev_gui::size(px(640.), px(1800.)));
            for _ in 0..3 {
                cx.update(|window, cx| window.draw(cx).clear());
                cx.run_until_parked();
            }
            assert_eq!(
                cx.debug_bounds("answer-clip").unwrap().size.height,
                px(cards::disclosure::CAP)
            );
            assert!(
                cx.debug_bounds("answer-body").unwrap().size.height > px(cards::disclosure::CAP),
                "footer learned for {key:?}"
            );
            cx.update(|window, _| {
                window.blur();
                window.focus_next();
            });
            crate::cards::press(cx, "enter");
            cx.update(|window, cx| window.draw(cx).clear());
            assert!(view.read_with(cx, |v, _| v.folds.full.contains(&key)));
            assert!(
                cx.debug_bounds("answer-clip").unwrap().size.height > px(cards::disclosure::CAP)
            );
            crate::cards::press(cx, "space");
            cx.update(|window, cx| window.draw(cx).clear());
            assert!(!view.read_with(cx, |v, _| v.folds.full.contains(&key)));
            assert_eq!(
                cx.debug_bounds("answer-clip").unwrap().size.height,
                px(cards::disclosure::CAP)
            );
        }
    }

    struct StreamParts;

    impl Render for StreamParts {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().flex_col().children((0..3).map(|part| {
                div()
                    .debug_selector(move || format!("stream-part-{part}"))
                    .child(stream_part(
                        Some(Key::top(0, 1)),
                        part,
                        &markdown::parse(&format!("stream part {part}")),
                        &markdown::Diagrams::default(),
                        None,
                    ))
            }))
        }
    }

    #[ev_gui::test]
    fn streaming_parts_have_independent_selection_state(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| StreamParts);
        cx.update(|window, cx| window.draw(cx).clear());
        for part in 0..3 {
            let bounds = cx
                .debug_bounds(match part {
                    0 => "stream-part-0",
                    1 => "stream-part-1",
                    _ => "stream-part-2",
                })
                .unwrap();
            let from = bounds.origin + ev_gui::point(px(1.), px(8.));
            let to = from + ev_gui::point(px(200.), px(0.));
            cx.simulate_mouse_down(from, MouseButton::Left, ev_gui::Modifiers::default());
            cx.simulate_mouse_move(to, Some(MouseButton::Left), ev_gui::Modifiers::default());
            cx.simulate_mouse_up(to, MouseButton::Left, ev_gui::Modifiers::default());
            cx.simulate_keystrokes("cmd-c");
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(format!("stream part {part}")),
            );
        }
    }
}

#[cfg(test)]
mod diff_preview_tests {
    use super::*;
    use ev_gui::{AppContext as _, Context, Render, TestAppContext, prelude::FluentBuilder};

    struct DiffPreview(Entity<SessionView>);

    impl Render for DiffPreview {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0.update(cx, |view, cx| {
                div().w_full().min_w_0().flex().flex_col().children(
                    view.rows
                        .iter()
                        .enumerate()
                        .filter(|(_, (row, _))| {
                            matches!(
                                row,
                                Row::Item(_, 1)
                                    | Row::Nested(_, 1)
                                    | Row::Diff(DiffRow { item: 1, .. })
                            )
                        })
                        .map(|(ix, (row, _))| {
                            div()
                                .when(
                                    matches!(
                                        row,
                                        Row::Diff(DiffRow {
                                            line: DiffLine::Line(1),
                                            ..
                                        })
                                    ),
                                    |line| line.debug_selector(|| "diff-preview-code".into()),
                                )
                                .child(view.render_row(ix, &self.0, cx))
                        }),
                )
            })
        }
    }

    #[ev_gui::test]
    fn nested_diff_lines_keep_the_standalone_line_height(cx: &mut TestAppContext) {
        let mut heights = Vec::new();
        for edits in [1, 4] {
            let view = cx.new(|cx| {
                let mut view = crate::session::closed_view("test", "test", cx);
                view.transcript = ev_protocol::Transcript::from_events(
                    &super::super::fixture::diff_session(edits, 1),
                );
                view.folds.open.insert(0);
                view.relayout(true);
                view
            });
            let (_, cx) = cx.add_window_view(|_, _| DiffPreview(view));
            cx.update(|window, cx| window.draw(cx).clear());
            heights.push(cx.debug_bounds("diff-preview-code").unwrap().size.height);
        }
        assert_eq!(
            heights[0], heights[1],
            "nesting must not add gaps between diff lines"
        );
    }

    struct ChildPreview(Entity<SessionView>);

    impl Render for ChildPreview {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0.update(cx, |view, cx| {
                div()
                    .flex()
                    .flex_col()
                    .debug_selector(|| "child-edit-preview".into())
                    .children(
                        view.rows
                            .iter()
                            .enumerate()
                            .filter(|(_, (row, _))| {
                                matches!(row, Row::Child(_, Step::Nested(_, 1)))
                            })
                            .map(|(ix, _)| view.render_row(ix, &self.0, cx)),
                    )
            })
        }
    }

    fn child_edit_session(cx: &mut TestAppContext, call: (usize, usize)) -> Entity<SessionView> {
        cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            let mut events = super::super::fixture::diff_session(1, 1);
            let spawn = events
                .iter_mut()
                .find_map(|e| e.message.as_mut()?.tool_calls.first_mut())
                .unwrap();
            spawn.name = "subagent".into();
            spawn.arguments = serde_json::json!({"machine": "local", "session": "child"});
            view.transcript = ev_protocol::Transcript::from_events(&events);
            let mut child = Child::new("local".into(), "child".into());
            child.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
            view.children.insert(call, child);
            view.folds.open.insert(0);
            view.folds.calls.insert(Key::top(call.0, call.1));
            view.relayout(true);
            view
        })
    }

    #[ev_gui::test]
    fn child_run_opens_one_inline_edit_and_preserves_its_fold(cx: &mut TestAppContext) {
        for appearance in [
            ev_gui::WindowAppearance::Light,
            ev_gui::WindowAppearance::Dark,
        ] {
            theme::set_appearance(appearance);
            for width in [460., 1120.] {
                let call = (0, 1);
                let run = Key::child(call, 0, 1);
                let sibling = Key::child(call, 0, 2);
                let view = child_edit_session(cx, call);
                view.update(cx, |view, _cx| {
                    assert!(
                        view.rows
                            .iter()
                            .any(|(row, _)| *row == Row::Child(call, Step::Nested(0, 2)))
                    );
                    assert!(!view.folds.calls.contains(&run));
                    assert!(!view.folds.calls.contains(&sibling));
                });
                let (_, cx) = cx.add_window_view(|_, _| ChildPreview(view.clone()));
                cx.simulate_resize(ev_gui::size(px(width), px(1200.)));
                cx.update(|window, cx| window.draw(cx).clear());
                let folded = cx.debug_bounds("child-edit-preview").unwrap().size.height;
                let gutter = cx
                    .debug_bounds("activity-gutter")
                    .expect("outer activity rail");
                let child = cx.debug_bounds("child-activity").expect("inner child rail");
                assert_eq!(
                    child.left() - gutter.left(),
                    px(20. + cards::DISCLOSURE_WIDTH + cards::MARK_CENTER)
                );
                assert_eq!(child.right(), gutter.right());
                let header = cx
                    .debug_bounds("activity-disclosure")
                    .expect("child edit disclosure");
                cx.simulate_click(header.center(), ev_gui::Modifiers::default());
                cx.update(|window, cx| window.draw(cx).clear());
                let opened = cx.debug_bounds("child-edit-preview").unwrap().size.height;
                let frame = cx
                    .debug_bounds("diff-frame")
                    .expect("inline child diff rail");
                let header = cx
                    .debug_bounds("activity-tool-0-1")
                    .expect("child edit header");
                assert_eq!(
                    frame.top() - header.bottom(),
                    px(4.),
                    "inline diff starts its own output rail"
                );
                assert_eq!(
                    frame.left() - (header.left() + px(4.)),
                    px(cards::DISCLOSURE_WIDTH + cards::MARK_WIDTH)
                );
                assert!(
                    opened > folded + px(50.),
                    "opened child renders its inline diff"
                );
                view.update(cx, |view, cx| {
                    assert!(view.folds.calls.contains(&run));
                    assert!(!view.folds.calls.contains(&sibling));
                    view.toggle_activity(run, cx);
                    assert!(
                        !view
                            .rows
                            .iter()
                            .any(|(row, _)| matches!(row, Row::Child(_, Step::Nested(_, 1..=4))))
                    );
                    view.toggle_activity(run, cx);
                    assert!(view.folds.calls.contains(&run));
                    assert!(!view.folds.calls.contains(&sibling));
                });
                cx.update(|window, cx| window.draw(cx).clear());
                assert_eq!(
                    cx.debug_bounds("child-edit-preview").unwrap().size.height,
                    opened,
                    "reopening preserves the inline diff"
                );
            }
        }
        theme::set_appearance(ev_gui::WindowAppearance::Light);
    }

    #[ev_gui::test]
    fn toggling_edits_keeps_one_header_per_call(cx: &mut TestAppContext) {
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
            view.folds.open.insert(0);
            view.relayout(true);
            view
        });
        view.update(cx, |view, cx| {
            let original = view.rows.clone();
            for _ in 0..3 {
                for item in 1..=4 {
                    let key = Key::top(0, item);
                    view.toggle(key, cx);
                    assert_eq!(view.list.item_count(), view.rows.len());
                    assert_eq!(
                        view.rows
                            .iter()
                            .filter(|(row, _)| *row == Row::Nested(0, item))
                            .count(),
                        1,
                    );
                    assert!(!view.rows.iter().any(|(row, _)| matches!(row,
                        Row::Diff(diff) if diff.item == item)));
                    view.toggle(key, cx);
                    assert_eq!(view.rows, original);
                    assert_eq!(view.list.item_count(), view.rows.len());
                }
            }
        });
    }

    #[ev_gui::test]
    fn outside_file_edit_starts_folded_and_chevron_opens_it(cx: &mut TestAppContext) {
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
            view.transcript.state.session.cwd = "/work/app".into();
            let ev_protocol::Entry::Turn(turn) = &mut view.transcript.entries[0] else {
                panic!("fixture starts with a turn")
            };
            let ev_protocol::Item::Tool(tool) = &mut turn.items[1] else {
                panic!("fixture has a file edit after the prompt")
            };
            tool.call.arguments["path"] = "/tmp/scratch.rs".into();
            let facts = tool.result.as_mut().unwrap().facts.as_mut().unwrap();
            facts.edit.as_mut().unwrap().path = "/tmp/scratch.rs".into();
            facts.diff.as_mut().unwrap().path = "/tmp/scratch.rs".into();
            view.folds.open.insert(0);
            view.relayout(true);
            view
        });
        let diff_rows = |view: &SessionView| {
            view.rows
                .iter()
                .filter(|(row, _)| matches!(row, Row::Diff(_)))
                .count()
        };
        view.update(cx, |view, _| {
            assert!(view.rows.iter().any(|(row, _)| *row == Row::Item(0, 1)));
            assert_eq!(diff_rows(view), 0);
        });
        let (_, cx) = cx.add_window_view(|_, _| DiffPreview(view.clone()));
        cx.update(|window, cx| window.draw(cx).clear());
        let header = cx
            .debug_bounds("activity-disclosure")
            .expect("visible edit disclosure");
        cx.simulate_click(header.center(), ev_gui::Modifiers::default());
        view.update(cx, |view, _| {
            assert_eq!(diff_rows(view), 11);
            assert!(view.folds.calls.contains(&Key::top(0, 1)));
        });
    }

    #[ev_gui::test]
    fn editor_action_is_visible_and_does_not_toggle_the_diff(cx: &mut TestAppContext) {
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.transcript = ev_protocol::Transcript::from_events(
                &super::super::fixture::diff_session_in(1, 1, &"long-directory/".repeat(12)),
            );
            view.folds.open.insert(0);
            view.relayout(true);
            view
        });
        let (_, cx) = cx.add_window_view(|_, _| DiffPreview(view.clone()));
        cx.simulate_resize(ev_gui::size(px(460.), px(600.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let button = cx
            .debug_bounds("diff-open-editor")
            .expect("persistent editor action");
        let header = cx.debug_bounds("activity-tool-0-1").expect("file header");
        assert!(
            button.size.width > px(32.),
            "the filename is the editor action"
        );
        assert_eq!(header.size.height, px(24.));
        assert!(
            button.right() <= px(460.),
            "the action must fit the viewport: {button:?}, {header:?}"
        );
        assert_eq!(button.center().y, header.center().y);
        let before = view.read_with(cx, |view, _| view.rows.clone());
        cx.simulate_click(button.center(), ev_gui::Modifiers::default());
        view.read_with(cx, |view, _| {
            assert!(view.files.visible, "one click opens the native editor");
            assert_eq!(
                view.rows, before,
                "the editor action must not fold the diff"
            );
        });
        view.update(cx, |view, _| view.files.visible = false);
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.blur();
            window.focus_next();
            window.focus_next();
        });
        crate::cards::press(cx, "enter");
        view.read_with(cx, |view, _| {
            assert!(
                view.files.visible,
                "the focused action also opens with Enter"
            );
            assert_eq!(view.rows, before);
        });
        view.update(cx, |view, _| view.files.visible = false);
        crate::cards::press(cx, "space");
        view.read_with(cx, |view, _| {
            assert!(
                view.files.visible,
                "the focused action also opens with Space"
            );
            assert_eq!(view.rows, before);
        });
    }

    #[ev_gui::test]
    fn read_filename_opens_editor_without_expanding_output(cx: &mut TestAppContext) {
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
            let ev_protocol::Entry::Turn(turn) = &mut view.transcript.entries[0] else {
                panic!("fixture starts with a turn")
            };
            let ev_protocol::Item::Tool(tool) = &mut turn.items[1] else {
                panic!("fixture contains a tool")
            };
            tool.call.name = "read_file".into();
            tool.call.arguments = serde_json::json!({"path":"src/main.rs", "start_line":12});
            tool.result = None;
            view.folds.open.insert(0);
            view.relayout(true);
            view
        });
        let (_, cx) = cx.add_window_view(|_, _| DiffPreview(view.clone()));
        cx.update(|window, cx| window.draw(cx).clear());
        let label = cx
            .debug_bounds("read-open-editor")
            .expect("clickable read filename");
        let before = view.read_with(cx, |view, _| view.rows.clone());
        cx.simulate_click(label.center(), ev_gui::Modifiers::default());
        view.read_with(cx, |view, _| {
            assert!(view.files.visible);
            assert_eq!(
                view.rows, before,
                "opening a read must not disclose its output"
            );
        });
        view.update(cx, |view, _| view.files.visible = false);
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.blur();
            window.focus_next();
        });
        crate::cards::press(cx, "space");
        view.read_with(cx, |view, _| {
            assert!(view.files.visible, "Space activates the focused filename");
            assert_eq!(view.rows, before);
        });
    }

    #[ev_gui::test]
    fn clicking_footer_expands_the_diff(cx: &mut TestAppContext) {
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
            view.folds.open.insert(0);
            view.relayout(true);
            view
        });
        let diff_rows = |view: &SessionView| {
            view.rows
                .iter()
                .filter(|(row, _)| matches!(row, Row::Diff(DiffRow { item: 1, .. })))
                .count()
        };
        view.update(cx, |view, _| assert_eq!(diff_rows(view), 11));
        let (_, cx) = cx.add_window_view(|_, _| DiffPreview(view.clone()));
        cx.update(|window, cx| window.draw(cx).clear());
        let expand = cx.debug_bounds("diff-expand").expect("expansion control");
        cx.simulate_click(expand.center(), ev_gui::Modifiers::default());
        view.update(cx, |view, cx| {
            assert_eq!(diff_rows(view), 24);
            assert!(view.folds.full.contains(&Key::top(0, 1)));
            view.toggle_full(Key::top(0, 1), cx);
            assert_eq!(diff_rows(view), 11);
        });
    }
}

#[cfg(test)]
mod skill_row_tests {
    use super::*;
    use ev_gui::TestAppContext;
    use serde_json::json;

    #[ev_gui::test]
    fn skill_name_opens_editor_instead_of_inline_output(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut panes = crate::layout::Panes::default();
            panes.inspector_open = false;
            cx.set_global(panes);
        });
        for resource in [None, Some("references/a-long-resource-checklist.md")] {
            let location = format!(
                "/Users/demo/{}/skills/agi-gh-submit-pr/SKILL.md",
                "a-long-directory-name/".repeat(12)
            );
            let events = [
                json!({"type":"session", "session":{"id":"s", "cwd":"/tmp"}}),
                json!({"type":"turn.start", "turn_start":{"id":"t"}}),
                json!({"type":"message", "message":{"role":"assistant", "tool_calls":[{
                    "id":"skill", "name":"skill", "arguments":{"location":location, "resource":resource}
                }]}}),
                json!({"type":"message", "message":{"role":"tool", "tool_call_id":"skill", "text":"Original skill instructions."}}),
                json!({"type":"turn.end", "turn_end":{"id":"t", "status":"done"}}),
            ]
            .into_iter()
            .enumerate()
            .map(|(index, mut event)| {
                event["seq"] = (index as u64 + 1).into();
                event["time"] = "2026-10-19T00:00:00Z".into();
                crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(
                    serde_json::from_value(event).unwrap(),
                )))
            })
            .collect();
            let (view, cx) = cx.add_window_view(move |_, cx| {
                let mut view = crate::session::closed_view("test", "test", cx);
                view.apply(events, cx);
                let turns = view.turn_entries();
                view.folds.open.extend(turns);
                view.relayout(true);
                view
            });
            cx.simulate_resize(ev_gui::size(px(900.), px(800.)));
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            let header = cx.debug_bounds("skill-call-skill").expect("skill name");
            cx.simulate_click(header.center(), ev_gui::Modifiers::default());
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                assert!(view.files.visible, "the name opens the native editor");
                assert!(view.folds.calls.is_empty(), "no inline output is expanded");
            });
        }
    }
}

#[cfg(test)]
#[path = "provenance_tests.rs"]
mod provenance_tests;

#[cfg(test)]
#[path = "readability_tests.rs"]
mod readability_tests;

#[cfg(test)]
mod copy_tests;

#[cfg(test)]
mod peer_sent_tests;

#[cfg(test)]
mod tail_reveal_tests {
    use super::{Tail, TailReveal};

    /// An answer streaming as the view opens shows whole; one that starts
    /// while it shows fades in, then each growth from where it was, and a
    /// new paragraph whole.
    #[test]
    fn the_growing_paragraph_fades_in_what_it_gains() {
        let mut tail = TailReveal::default();
        assert_eq!(tail.update((0, 1), 40, 1000), None);
        let reveal = tail.update((0, 1), 55, 1010).unwrap();
        assert_eq!(reveal.0, vec![(40, 1010)]);
        // a new paragraph after the first fades in whole.
        let reveal = tail.update((1, 1), 12, 1030).unwrap();
        assert_eq!(reveal.0, vec![(0, 1030)]);
        // parsed again shorter, what remains shows whole.
        assert_eq!(tail.update((1, 1), 8, 1040), None);
        tail.fresh();
        assert_eq!(tail.at, Tail::Fresh);
        let reveal = tail.update((0, 1), 5, 2000).unwrap();
        assert_eq!(reveal.0, vec![(0, 2000)]);
        // once every part has faded, nothing is passed on.
        assert_eq!(tail.update((0, 1), 5, 2000 + ev_gui::FADE_MS), None);
    }
}

#[cfg(test)]
mod inspector_call_tests {
    use ev_gui::{Modifiers, TestAppContext, point, px};
    use serde_json::json;

    use super::*;

    #[ev_gui::test]
    fn a_tools_calls_build_in_view_keep_their_places_and_jump(cx: &mut TestAppContext) {
        const CALLS: usize = 300;
        let mut events = vec![
            json!({"type": "session", "session": {"id": "1", "cwd": "/w",
                "settings": {"model": "m", "permissions": "full-access"}}}),
            json!({"type": "turn.start", "turn_start": {"id": "t"}}),
        ];
        for call in 0..CALLS {
            events.push(json!({"type": "message", "message": {"role": "assistant",
                "tool_calls": [{"id": format!("c{call}"), "name": "shell",
                    "arguments": {"command": format!("echo {call}")}}]}}));
            events.push(json!({"type": "message", "message": {"role": "tool",
                "text": "ok", "tool_call_id": format!("c{call}")}}));
        }
        let batch = events
            .into_iter()
            .enumerate()
            .map(|(index, mut event)| {
                event["seq"] = (index as u64 + 1).into();
                event["time"] = "2026-10-19T00:00:00Z".into();
                crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(
                    serde_json::from_value(event).unwrap(),
                )))
            })
            .collect();
        let (view, cx) = cx.add_window_view(move |_, cx| {
            let mut view = crate::session::test_view("test", "test", cx);
            view.apply(batch, cx);
            view.toggle_section("Tools", cx);
            view.toggle_tool("shell".into(), cx);
            view
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let items = view.read_with(cx, |view, _| match &view.transcript.entries[0] {
            Entry::Turn(turn) => (turn.items.iter().enumerate())
                .filter_map(|(item, it)| matches!(it, Item::Tool(_)).then_some(item))
                .collect::<Vec<_>>(),
            _ => panic!("a turn"),
        });
        assert_eq!(items.len(), CALLS);
        let row = |at: usize| format!("call-0-{}", items[at]).leak() as &'static str;
        let first = cx.debug_bounds(row(0)).expect("the first call");
        let second = cx.debug_bounds(row(1)).expect("the second call");
        assert_eq!(second.top() - first.top(), px(22.));
        assert!(cx.debug_bounds(row(CALLS - 1)).is_none(), "out of view");

        let details = cx.debug_bounds("inspector-details").unwrap();
        cx.simulate_mouse_move(details.center(), None, Modifiers::default());
        cx.simulate_event(ev_gui::ScrollWheelEvent {
            position: details.center(),
            delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(-1_000_000.))),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds(row(0)).is_none(), "out of view");
        let last = cx.debug_bounds(row(CALLS - 1)).expect("the last call");
        let before = cx.debug_bounds(row(CALLS - 2)).expect("the one before");
        assert_eq!(last.top() - before.top(), px(22.));
        assert_eq!(last.size, first.size);
        cx.simulate_click(last.center(), Modifiers::default());
        view.read_with(cx, |view, _| {
            assert!(view.folds.calls.contains(&Key::top(0, items[CALLS - 1])));
        });
    }
}
