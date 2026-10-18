//! The transcript of one followed session.

use std::cell::Cell;
use std::rc::Rc;

use ev_client::{Client, Signal};
use ev_protocol::{Entry, Item, Note, TYPE_CONTROL, TYPE_LIVE, TYPE_STATUS, Transcript, Turn};
use gpui::{
    AnyElement, Context, Entity, IntoElement, ListAlignment, ListOffset, ListState, ParentElement,
    Pixels, Render, SharedString, Styled, Task, Window, div, list, px,
};

use crate::feed::{self, Followed};
use crate::theme;

/// The state of the stream behind the view.
#[derive(Debug, Clone, PartialEq)]
enum Connection {
    Connecting,
    Live,
    Lost(String),
    Ended(Option<String>),
}

/// One row of the transcript list: a turn header, an item of a turn, or a
/// note between turns.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Turn(usize),
    Item(usize, usize),
    /// The error that ended a turn.
    TurnError(usize),
    Note(usize),
}

pub struct SessionView {
    pub machine: String,
    pub id: String,
    transcript: Transcript,
    rows: Vec<Row>,
    list: ListState,
    /// Whether the last row is in view, so that new rows keep it there.
    at_tail: Rc<Cell<bool>>,
    activity: String,
    connection: Connection,
    _follow: Task<()>,
}

impl SessionView {
    pub fn new(machine: String, id: String, client: Client, cx: &mut Context<Self>) -> Self {
        let rx = feed::follow(client, id.clone());
        let task = cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                // apply everything that is already waiting in one update.
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                }
                if this.update(cx, |view, cx| view.apply(batch, cx)).is_err() {
                    return;
                }
            }
        });
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        let at_tail = Rc::new(Cell::new(true));
        let tail = at_tail.clone();
        list.set_scroll_handler(move |e, _, _| tail.set(e.visible_range.end >= e.count));
        Self {
            machine,
            id,
            transcript: Transcript::default(),
            rows: Vec::new(),
            list,
            at_tail,
            activity: String::new(),
            connection: Connection::Connecting,
            _follow: task,
        }
    }

    fn apply(&mut self, batch: Vec<Followed>, cx: &mut Context<Self>) {
        // only the last entry can change; everything before it stays.
        let stable = first_row_of_last_entry(&self.rows);
        let mut reset = false;
        for message in batch {
            match message {
                Followed::Signal(Signal::Connected) => self.connection = Connection::Live,
                Followed::Signal(Signal::Lost(why)) => self.connection = Connection::Lost(why),
                Followed::Signal(Signal::Reset) => {
                    self.transcript = Transcript::default();
                    reset = true;
                }
                Followed::Signal(Signal::Event(e)) => match e.kind.as_str() {
                    TYPE_STATUS => {
                        self.activity = e.status.map(|s| s.activity).unwrap_or_default();
                    }
                    TYPE_LIVE => {
                        self.activity = e.live.map(|l| l.status.activity).unwrap_or_default();
                    }
                    TYPE_CONTROL => {}
                    _ => self.transcript.push(&e),
                },
                Followed::Ended(why) => self.connection = Connection::Ended(why),
            }
        }
        let old = self.rows.len();
        self.rows = rows(&self.transcript);
        if reset {
            self.list.reset(self.rows.len());
        } else {
            self.list.splice(stable..old, self.rows.len() - stable);
        }
        if self.at_tail.get() {
            // past the end: the list clamps it to show the last rows, even
            // before it has measured them.
            self.list.scroll_to(ListOffset {
                item_ix: self.rows.len(),
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    fn status_line(&self) -> String {
        let s = &self.transcript.state;
        let mut parts = vec![
            format!("{} {}", s.session.settings.model, s.session.settings.effort),
            s.session.settings.permissions.clone(),
            format!("{} turns", self.transcript.turns().count()),
            format!(
                "{} in / {} out",
                s.usage.input_tokens, s.usage.output_tokens
            ),
        ];
        match &self.connection {
            Connection::Connecting => parts.push("connecting".into()),
            Connection::Live if s.turn.is_some() => {
                parts.push(if self.activity.is_empty() {
                    "running".into()
                } else {
                    self.activity.clone()
                });
            }
            Connection::Live => parts.push(if s.closed {
                "closed".into()
            } else {
                "idle".into()
            }),
            Connection::Lost(why) => parts.push(format!("reconnecting: {why}")),
            Connection::Ended(None) => parts.push("closed".into()),
            Connection::Ended(Some(why)) => parts.push(format!("stopped: {why}")),
        }
        parts.join(" · ")
    }

    fn render_row(&self, ix: usize) -> AnyElement {
        let Some(row) = self.rows.get(ix) else {
            return div().into_any_element();
        };
        let body = match *row {
            Row::Turn(entry) => match &self.transcript.entries[entry] {
                Entry::Turn(turn) => turn_header(turn, self.turn_number(entry)),
                Entry::Note(_) => div().into_any_element(),
            },
            Row::Item(entry, item) => match &self.transcript.entries[entry] {
                Entry::Turn(turn) => render_item(&turn.items[item]),
                Entry::Note(_) => div().into_any_element(),
            },
            Row::TurnError(entry) => match &self.transcript.entries[entry] {
                Entry::Turn(Turn {
                    end: Some((_, end)),
                    ..
                }) => div()
                    .text_sm()
                    .text_color(theme::danger())
                    .child(format!("the turn failed: {}", end.error))
                    .into_any_element(),
                _ => div().into_any_element(),
            },
            Row::Note(entry) => match &self.transcript.entries[entry] {
                Entry::Note(note) => note_line(note),
                Entry::Turn(_) => div().into_any_element(),
            },
        };
        div().px_8().py_1().child(body).into_any_element()
    }

    fn turn_number(&self, entry: usize) -> usize {
        self.transcript.entries[..=entry]
            .iter()
            .filter(|e| matches!(e, Entry::Turn(_)))
            .count()
    }
}

fn rows(t: &Transcript) -> Vec<Row> {
    let mut rows = Vec::new();
    for (index, entry) in t.entries.iter().enumerate() {
        match entry {
            Entry::Turn(turn) => {
                rows.push(Row::Turn(index));
                rows.extend((0..turn.items.len()).map(|item| Row::Item(index, item)));
                if turn
                    .end
                    .as_ref()
                    .is_some_and(|(_, end)| !end.error.is_empty())
                {
                    rows.push(Row::TurnError(index));
                }
            }
            Entry::Note(_) => rows.push(Row::Note(index)),
        }
    }
    rows
}

fn first_row_of_last_entry(rows: &[Row]) -> usize {
    let entry_of = |row: &Row| match *row {
        Row::Turn(e) | Row::Item(e, _) | Row::TurnError(e) | Row::Note(e) => e,
    };
    let Some(last) = rows.last().map(entry_of) else {
        return 0;
    };
    rows.iter()
        .position(|row| entry_of(row) == last)
        .unwrap_or(0)
}

fn label(text: &str) -> gpui::Div {
    div()
        .text_xs()
        .text_color(theme::muted())
        .child(SharedString::from(text.to_uppercase()))
}

fn turn_header(turn: &Turn, number: usize) -> AnyElement {
    let now = chrono::Utc::now().fixed_offset();
    let (status, usage) = match &turn.end {
        Some((_, end)) => (
            end.status.clone(),
            format!(
                "{} in / {} out",
                end.usage.input_tokens, end.usage.output_tokens
            ),
        ),
        None => ("running".to_string(), String::new()),
    };
    div()
        .mt_4()
        .pb_1()
        .flex()
        .gap_3()
        .border_b_1()
        .border_color(theme::border())
        .text_sm()
        .text_color(theme::muted())
        .child(
            div()
                .text_color(theme::text())
                .child(format!("Turn {number}")),
        )
        .child(
            div()
                .ml_3()
                .child(turn.start.format("%H:%M:%S").to_string()),
        )
        .child(div().ml_3().child(status))
        .child(
            div()
                .ml_3()
                .child(format!("{}s", turn.duration(now).num_seconds())),
        )
        .child(div().ml_auto().font_family(theme::MONO).child(usage))
        .into_any_element()
}

fn render_item(item: &Item) -> AnyElement {
    match item {
        Item::User { text, .. } => div()
            .flex()
            .flex_col()
            .gap_1()
            .child(label("you"))
            .child(
                div()
                    .bg(theme::raised())
                    .rounded_md()
                    .px_3()
                    .py_2()
                    .child(text.clone()),
            )
            .into_any_element(),
        Item::Assistant {
            text, interrupted, ..
        } => div()
            .flex()
            .flex_col()
            .gap_1()
            .child(label(if *interrupted {
                "ev (interrupted)"
            } else {
                "ev"
            }))
            .child(div().child(text.clone()))
            .into_any_element(),
        Item::Tool(tool) => {
            let result = tool.result.as_ref().map_or_else(
                || ("running".to_string(), false),
                |r| (truncate(&r.text, 600), r.failed),
            );
            div()
                .border_1()
                .border_color(theme::border())
                .rounded_md()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .bg(theme::raised())
                        .font_family(theme::MONO)
                        .text_sm()
                        .child(
                            div()
                                .text_color(theme::tool())
                                .child(tool.call.name.clone()),
                        )
                        .child(
                            div()
                                .text_color(theme::muted())
                                .truncate()
                                .child(tool.call.arguments.to_string()),
                        ),
                )
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .font_family(theme::MONO)
                        .text_sm()
                        .text_color(if result.1 {
                            theme::danger()
                        } else {
                            theme::muted()
                        })
                        .child(result.0),
                )
                .into_any_element()
        }
        Item::Approval {
            approval, decision, ..
        } => {
            let answer = match decision {
                Some(d) if d.approved => "approved",
                Some(_) => "denied",
                None => "waiting for a decision",
            };
            div()
                .text_sm()
                .text_color(theme::accent())
                .child(format!("approval for {}: {answer}", approval.tool))
                .into_any_element()
        }
        Item::Note(note) => note_line(note),
    }
}

fn note_line(note: &Note) -> AnyElement {
    let text = match note {
        Note::Discard { text, reason, .. } => format!("discarded {text:?}: {reason}"),
        Note::Compact { .. } => "earlier messages compacted for the model".into(),
        Note::Close { .. } => "session closed".into(),
        Note::Error(err) => format!("could not read {err}"),
    };
    div()
        .text_sm()
        .text_color(theme::muted())
        .child(text)
        .into_any_element()
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let cut: String = text.chars().take(limit).collect();
    format!("{cut}...")
}

impl Render for SessionView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view: Entity<Self> = cx.entity();
        let title = if self.transcript.state.title.is_empty() {
            self.id.clone()
        } else {
            self.transcript.state.title.clone()
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .px_8()
                    .pt_6()
                    .pb_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xl().child(title))
                    .child(
                        div()
                            .font_family(theme::MONO)
                            .text_xs()
                            .text_color(theme::muted())
                            .child(format!(
                                "{} · {} · {}",
                                self.machine,
                                short(&self.id),
                                self.status_line()
                            )),
                    ),
            )
            .child(
                list(self.list.clone(), move |ix, _window, cx| {
                    view.read(cx).render_row(ix)
                })
                .flex_1()
                .pb(Pixels::from(24.)),
            )
    }
}

pub fn short(id: &str) -> &str {
    &id[..id.len().min(12)]
}
