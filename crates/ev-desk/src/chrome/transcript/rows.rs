//! The rows of the Transcript view's lists. Their words are made once, when
//! the list is; a frame declares the ones in view.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::Arc;

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_live::journal::{Group, Journal, JournalLine, Mark, ModelRequest, bytes_text, grouped};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Truncate, Ui};

use super::Picked;
use crate::chrome::page_shell::typed;
use crate::theme::{Styles, Type, height, radius, role, space};

/// The height of a row.
pub const ROW: f32 = height::CONTROL;
/// The width of the share column.
const SHARE: f32 = 32.0;
/// The side of a mark.
const GLYPH: f32 = 8.0;

pub enum Row {
    /// The name of a group, its size and its share of the request.
    Head {
        name: String,
        note: String,
        share: String,
    },
    /// Words about the list, at its end.
    Note(&'static str),
    /// One line of the journal.
    Line {
        seq: u64,
        number: String,
        kind: Arc<str>,
        summary: Arc<str>,
        mark: Option<Mark>,
        /// What the mark is, in words.
        status: Cow<'static, str>,
        /// The request before did not have it.
        new: bool,
        /// What a screen reader says for the row, made with it.
        spoken: String,
    },
    /// One thing a request had, or could have had.
    Item {
        seq: u64,
        part: Option<usize>,
        label: String,
        detail: String,
        size: String,
        new: bool,
        spoken: String,
    },
}

impl Row {
    /// What a click on the row picks.
    pub fn pick(&self) -> Option<Picked> {
        match self {
            Row::Head { .. } | Row::Note(_) => None,
            Row::Line { seq, .. } => Some((*seq, None)),
            Row::Item { seq, part, .. } => Some((*seq, *part)),
        }
    }

    pub fn is_new(&self) -> bool {
        matches!(
            self,
            Row::Line { new: true, .. } | Row::Item { new: true, .. }
        )
    }

    pub fn is(&self, picked: Picked) -> bool {
        self.pick() == Some(picked)
    }

    /// The pick of the row when it is one of line `seq`.
    pub fn of(&self, seq: u64) -> Option<Picked> {
        self.pick().filter(|picked| picked.0 == seq)
    }
}

/// A row's words for a screen reader: the line, what it is, whether the
/// request had it, and its summary. A part with nothing to say is left out.
fn spoken(seq: u64, kind: &str, sent: &str, summary: &str) -> String {
    let mut words = format!("Line {seq}");
    for part in [kind, sent, summary] {
        if !part.is_empty() {
            words.push_str(", ");
            words.push_str(part);
        }
    }
    words
}

pub fn line(line: &JournalLine, mark: Option<Mark>, status: Cow<'static, str>, new: bool) -> Row {
    Row::Line {
        spoken: spoken(line.seq, &line.kind, &status, &line.summary),
        seq: line.seq,
        number: line.seq.to_string(),
        kind: Arc::clone(&line.kind),
        summary: Arc::clone(&line.summary),
        mark,
        status,
        new,
    }
}

/// `part` of `whole`, as a percentage.
fn share(part: u64, whole: u64) -> String {
    match (part * 100 + whole / 2).checked_div(whole) {
        Some(0) if part > 0 => "<1%".into(),
        Some(percent) => format!("{percent}%"),
        None => String::new(),
    }
}

/// The rows of request `at`: what it had, by group, then what it had not.
pub fn context(journal: &Journal, at: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    let items = journal.items(at);
    let whole: u64 = items
        .iter()
        .filter_map(|item| journal.line(item.seq)?.parts.get(item.part))
        .map(|part| u64::from(part.bytes))
        .sum();
    for group in [Group::Instructions, Group::Tools, Group::Messages] {
        let mut bytes = 0_u64;
        let head = rows.len();
        for item in &items {
            let Some(part) = journal
                .line(item.seq)
                .and_then(|line| line.parts.get(item.part))
                .filter(|part| part.group == group)
            else {
                continue;
            };
            bytes += u64::from(part.bytes);
            rows.push(Row::Item {
                spoken: spoken(item.seq, &part.label, "sent", &part.detail),
                seq: item.seq,
                part: Some(item.part),
                label: part.label.to_string(),
                detail: part.detail.to_string(),
                size: bytes_text(u64::from(part.bytes)),
                // all of the first request is
                new: item.new && at > 0,
            });
        }
        if rows.len() > head {
            let name = match group {
                Group::Instructions => "Instructions",
                Group::Tools => "Tools",
                Group::Messages => "Conversation",
            };
            rows.insert(
                head,
                Row::Head {
                    name: name.into(),
                    note: bytes_text(bytes),
                    share: share(bytes, whole),
                },
            );
        }
    }
    let absent = journal.absent(at);
    if !absent.is_empty() {
        rows.push(Row::Head {
            name: "Not in this request".into(),
            note: String::new(),
            share: String::new(),
        });
        rows.extend(absent.into_iter().map(|absent| Row::Item {
            spoken: spoken(absent.seq, &absent.label, "not sent", &absent.detail),
            seq: absent.seq,
            part: None,
            label: absent.label,
            detail: absent.detail,
            size: String::new(),
            new: false,
        }));
    }
    if !rows.is_empty() {
        rows.push(Row::Note(
            "Sizes are bytes of text; token counts come from the provider.",
        ));
    }
    rows
}

/// What a request cost, as the provider counted it.
pub fn cost(journal: &Journal, at: usize, request: &ModelRequest) -> String {
    let count = |tokens: i64| grouped(tokens.unsigned_abs());
    let usage = &request.usage;
    let mut words = vec![format!("Turn {}", request.turn)];
    if !request.model.is_empty() {
        words.push(request.model.to_string());
    }
    if usage.input_tokens > 0 {
        let mut input = format!("{} tokens in", count(usage.input_tokens));
        if let Some(before) = at.checked_sub(1).map(|at| &journal.requests()[at].usage) {
            let more = usage.input_tokens - before.input_tokens;
            let sign = if more < 0 { '\u{2212}' } else { '+' };
            // writing to a string cannot fail
            let _ = write!(input, " ({sign}{})", count(more));
        }
        words.push(input);
        if usage.cached_input_tokens > 0 {
            words.push(format!("{} cached", count(usage.cached_input_tokens)));
        }
        words.push(format!("{} out", count(usage.output_tokens)));
    }
    if !request.recorded {
        words.push("range estimated".into());
    }
    words.join(" \u{b7} ")
}

/// The shape of a mark: full, half, open, or the reply's own colour.
pub fn glyph(ui: &mut Ui, mark: Mark) {
    let paint = Paint::indexed;
    let square = Style::row()
        .size(Sizing::Fixed(GLYPH), Sizing::Fixed(GLYPH))
        .radius(2.0);
    let look = match mark {
        Mark::Sent => square.fill(paint(role::TEXT)),
        Mark::Part | Mark::Never => square.border(1.0, paint(role::TEXT_2)),
        Mark::Replaced => square
            .fill(paint(role::FILL_3))
            .border(1.0, paint(role::TEXT_2)),
        Mark::Reply => square.fill(paint(role::BLUE)),
        Mark::Later => square.border(1.0, paint(role::LINE_STRONG)),
    };
    ui.container(Id::new("glyph"), &look, |ui| {
        if mark == Mark::Part {
            let half = Style::row()
                .size(Sizing::Fixed(GLYPH / 2.0), Sizing::GROW)
                .fill(paint(role::TEXT_2));
            ui.container(Id::new("half"), &half, |_| {});
        }
    });
}

/// One thing a request had, or did not.
fn item(ui: &mut Ui, styles: &Styles, name: &str, detail: &str, size: &str, new: bool) {
    let label = typed(styles, Type::LABEL, role::TEXT_2);
    let text = typed(styles, Type::UI, role::TEXT);
    let quiet = typed(styles, Type::UI, role::TEXT_2);
    let first = Style::row().size(Sizing::fit(96.0, f32::INFINITY), Sizing::FIT);
    ui.container(Id::new("label"), &first, |ui| {
        ui.label(Id::new("t"), name, &text, false);
    });
    let room = Style::row().size(Sizing::GROW, Sizing::FIT);
    ui.container(Id::new("detail"), &room, |ui| {
        ui.label_truncating(Id::new("t"), detail, &quiet, Truncate::End);
    });
    if new {
        let ink = label.with_paint(Paint::indexed(role::BLUE));
        ui.label(Id::new("new"), "new", &ink, false);
    }
    ui.label(Id::new("size"), size, &label, false);
    // where a group's share is, so that the sizes line up
    column(ui, "", &label);
}

/// The column of shares, at the end of a row.
fn column(ui: &mut Ui, words: &str, style: &TextStyle) {
    let look = Style::row()
        .size(Sizing::Fixed(SHARE), Sizing::FIT)
        .align(Align::End, Align::Center);
    ui.container(Id::new("share"), &look, |ui| {
        ui.label(Id::new("t"), words, style, false);
    });
}

/// Declares `row`; returns whether it was clicked.
pub fn show(ui: &mut Ui, styles: &Styles, row: &Row, at: usize, on: bool) -> bool {
    let id = Id::new("row").with(at as u64);
    // keep each row's glyphs when scrolling changes the set of visible rows.
    // otherwise one new row invalidates the whole list's paint.
    let mut look = Style::row()
        .layer()
        .size(Sizing::GROW, Sizing::Fixed(ROW))
        .padding(Edges::xy(space::S8, 0.0))
        .gap(space::S8)
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    let label = typed(styles, Type::LABEL, role::TEXT_2);
    let words = match row {
        Row::Note(words) => {
            ui.container(id, &look, |ui| {
                ui.label_truncated(Id::new("t"), words, &label);
            });
            return false;
        }
        Row::Head { name, note, share } => {
            // the name sits near what it is of
            let look = look.align(Align::Start, Align::End).padding(Edges {
                left: space::S8,
                right: space::S8,
                top: 0.0,
                bottom: space::S4,
            });
            ui.container(id, &look, |ui| {
                let strong = typed(styles, Type::LABEL.weight(500), role::TEXT);
                ui.label(Id::new("name"), name, &strong, false);
                ui.spacer(Sizing::GROW, Sizing::Fixed(0.0));
                ui.label(Id::new("note"), note, &label, false);
                column(ui, share, &label);
            });
            return false;
        }
        Row::Line { spoken, .. } | Row::Item { spoken, .. } => spoken,
    };
    let hovered = ui.hovered() == Some(ui.scoped(id));
    if on {
        // two steps over the hover, so that the two read apart
        look = look.fill(Paint::indexed(role::FILL_3));
    } else if hovered {
        look = look.fill(Paint::indexed(role::FILL_1));
    }
    // the list has the keyboard, not its rows
    ui.control(id, Role::Group, words, &look, |ui, _| match row {
        Row::Head { .. } | Row::Note(_) => {}
        Row::Line {
            number,
            kind,
            summary,
            mark,
            status,
            ..
        } => {
            // what the request could not know stands back
            let later = *mark == Some(Mark::Later);
            let mono = typed(styles, Type::MONO, role::TEXT_2);
            let digits = Style::row()
                .size(Sizing::fit(28.0, f32::INFINITY), Sizing::FIT)
                .align(Align::End, Align::Center);
            ui.container(Id::new("seq"), &digits, |ui| {
                ui.label(Id::new("t"), number, &mono, false);
            });
            if let Some(mark) = mark {
                glyph(ui, *mark);
            }
            let name = Style::row().size(Sizing::Fixed(136.0), Sizing::FIT);
            ui.container(Id::new("kind"), &name, |ui| {
                let ink = if later { role::TEXT_2 } else { role::TEXT };
                let ink = typed(styles, Type::MONO, ink);
                ui.label_truncating(Id::new("t"), kind, &ink, Truncate::End);
            });
            // the faint ink does not read on the selected fill
            let ink = if later && !on {
                role::TEXT_3
            } else {
                role::TEXT_2
            };
            let quiet = typed(styles, Type::UI, ink);
            let room = Style::row().size(Sizing::GROW, Sizing::FIT);
            ui.container(Id::new("summary"), &room, |ui| {
                ui.label_truncating(Id::new("t"), summary, &quiet, Truncate::End);
            });
            if let Some(mark) = mark {
                let ink = if *mark == Mark::Reply {
                    label.with_paint(Paint::indexed(role::BLUE))
                } else {
                    label
                };
                ui.label(Id::new("mark"), status, &ink, false);
            }
        }
        Row::Item {
            label: name,
            detail,
            size,
            new,
            ..
        } => item(ui, styles, name, detail, size, *new),
    })
    .clicked()
}

#[cfg(test)]
mod tests {
    use super::share;

    #[test]
    fn a_share_is_a_whole_percentage_and_never_rounds_to_nothing() {
        assert_eq!(share(187, 763), "25%");
        assert_eq!(share(1, 1_000), "<1%");
        assert_eq!(share(0, 10), "0%");
        assert_eq!(share(0, 0), "");
    }
}
