//! The page with no session open, in the two forms the old viewer has.
//!
//! - Home, the new-session page: "What would you like to do?" over a
//!   message box. A window launched with no session to open starts here.
//! - "Ready when you are", a card with a "New directory session" button
//!   and "Start without a project": the pane after a session the window
//!   was asked to open is not there, or after the last tab closed. With no
//!   session listed at all it says "Start your first session" instead.
//!
//! The Home box takes the first message; sending it asks the server for a
//! session (`start.rs`). "New directory session" opens the directory page;
//! "Start without a project" starts a General session at once.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, Ui};

use super::controls::{Button, Kind as ButtonKind, button};
use super::picker::{self, Which};
use super::{composer, mentions, metrics};
use crate::icons::{self, Icon, Mark};
use crate::mention::{Kind, Mention};
use crate::theme::{Styles, Type, height, scale, slots, space};

/// What the page needs to know.
#[derive(Copy, Clone, Debug)]
pub struct Facts<'a> {
    /// The window's height, for where the heading sits.
    pub height: f32,
    /// Some machine lists a session.
    pub any_sessions: bool,
    /// The only machine, when there is one: "Runs on local".
    pub machine: Option<&'a str>,
}

/// Which page, from what the window knows: `home` is true for a window
/// that has not opened any session and waits for none.
pub fn is_home(ever_opened: bool, waiting_for_one: bool) -> bool {
    !ever_opened && !waiting_for_one
}

/// The strings of the card, by whether any session is listed.
pub fn card_words(any_sessions: bool) -> (&'static str, &'static str) {
    if any_sessions {
        (
            "Ready when you are",
            "Open a session from the sidebar, or start something new.",
        )
    } else {
        (
            "Start your first session",
            "Choose a directory or project to work in.",
        )
    }
}

fn sized(base: TextStyle, size: f32, weight_font: Option<ev_draw::text::FontId>) -> TextStyle {
    TextStyle {
        size,
        line_height: scale::line(size),
        font: weight_font.unwrap_or(base.font),
        ..base
    }
}

/// What the reader did on the card.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// "New directory session".
    pub directory: bool,
    /// "Start without a project".
    pub general: bool,
}

/// What Home shows besides its box.
pub(crate) struct HomeFacts<'a> {
    /// The window's height, for where the heading sits.
    pub height: f32,
    /// The mentions taken, as chips in the box.
    pub mentions: &'a [Mention],
    /// Where the session will run.
    pub line: &'a mentions::Line,
    /// The picker, while the box holds an `@` query.
    pub picker: Option<mentions::PickerView<'a>>,
    /// Why a mention or a start was refused.
    pub notice: Option<&'a str>,
    /// A session being made of the page, or one that failed.
    pub prep: Option<HomePrep<'a>>,
    /// The line under the box shows: not while it would say something
    /// other than where the session that is being made runs.
    pub show_line: bool,
    /// The mentions and the settings cannot change.
    pub locked: bool,
    /// Start can send.
    pub can_start: bool,
    pub images: &'a super::attach::Attachments,
}

/// A session the server is asked for, as Home says it.
#[derive(Copy, Clone, Debug)]
pub(crate) struct HomePrep<'a> {
    /// "Starting a General session on alpha…".
    pub status: &'a str,
    /// What failed, once it did.
    pub failed: Option<&'a str>,
    /// Nothing changed since the failed attempt: Start reads Retry and
    /// asks for the same session again.
    pub retry: bool,
}

/// The line under the box shares the control row, at its left, when the
/// row has room for it beside the pickers and Start: one line to read
/// instead of two. Without the room it takes a row of its own under it.
const LINE_IN_ROW: bool = true;

/// What the reader did on Home.
// independent things a frame's keys and clicks can say, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Default)]
pub(crate) struct HomeOut {
    /// A message was sent from the box.
    pub submitted: bool,
    /// Escape in the box, not taken by the picker.
    pub escaped: bool,
    /// The box's text changed.
    pub changed: bool,
    /// Keys the picker and the chips took.
    pub keys: mentions::Keys,
    /// A row of the picker was clicked.
    pub clicked: Option<usize>,
    /// A press outside the picker and the box.
    pub dismissed: bool,
    /// The Retry of the picker's failed catalog at this index.
    pub retry: Option<usize>,
    /// The remove control of a chip.
    pub remove: Option<usize>,
    /// A word of the line under the box: change that part.
    pub change: Option<Kind>,
    /// What the model, effort and permission pickers picked.
    pub pick: picker::Out,
    /// Start (or Retry, in its place) was clicked.
    pub start: bool,
    pub pasted: Option<ev_host::ClipboardImage>,
    pub images: super::chips::Out,
}

/// The placeholder of Home's box.
pub const PLACEHOLDER: &str = "Send a message. Type @ to add context";

/// Where Home's column starts under the strip: the old page's place (a
/// fifth of the window's height, at most 180 from the window's top, 28
/// in a window under 650), snapped to the 16-point grid so the page
/// keeps its calm place and its spacing stays on the scale (144 under
/// the strip in a window 900 tall).
pub fn home_top(height: f32) -> f32 {
    let top = if height < 650.0 {
        28.0
    } else {
        (height * 0.20).min(180.0)
    };
    let under = (top - height::STRIP).max(0.0);
    (under / space::S16).round() * space::S16
}

/// The new-session page, under the strip's 36 points: the heading, the
/// box (the composer's field, with the taken mentions as chips before the
/// text), the control row (the pickers and Start), the line that says
/// where the session runs, and the mention picker. `focus` puts the
/// keyboard in the box; `pickers` are the open picker and the one the
/// keyboard goes to.
// the parts of one page, in order
#[allow(clippy::too_many_arguments)]
pub(crate) fn home(
    ui: &mut Ui,
    styles: &Styles,
    facts: &HomeFacts,
    picks: &picker::Facts,
    pickers: (&mut Option<Which>, &mut Option<Which>),
    message: &mut TextFieldState,
    focus: &mut bool,
    marks: &mut Vec<Mark>,
    thumbs: &mut Vec<super::chips::Thumb>,
) -> HomeOut {
    let mut out = HomeOut::default();
    let t = ui.theme();
    let background = t.background;
    let page = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .fill(background)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("home"), &page, |ui| {
        let column = Style::column()
            .size(
                Sizing::grow_between(0.0, scale::READING_MEASURE + 2.0 * scale::READING_INSET),
                Sizing::FIT,
            )
            .padding(Edges {
                left: scale::READING_INSET,
                right: scale::READING_INSET,
                top: home_top(facts.height),
                bottom: 0.0,
            })
            .gap(space::S8);
        ui.container(Id::new("column"), &column, |ui| {
            let heading = TextStyle {
                font: styles.fonts.bold,
                size: Type::DISPLAY.size,
                line_height: Type::DISPLAY.line,
                ..styles.body
            };
            // the heading's text on the box's text edge, 16 above the box
            let gap = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges {
                    left: space::S12,
                    right: space::S12,
                    top: 0.0,
                    bottom: space::S8,
                })
                .align(Align::Start, Align::Center);
            ui.container(Id::new("heading-box"), &gap, |ui| {
                ui.label(
                    Id::new("heading"),
                    "What would you like to do?",
                    &heading,
                    false,
                );
            });
            out.images = super::chips::show(ui, facts.images, |_| !facts.locked, thumbs, marks);
            message_box(ui, styles, facts, message, focus, marks, &mut out);
            if let Some(view) = &facts.picker {
                let picked = mentions::picker(ui, styles, Id::new("message"), view);
                out.clicked = picked.clicked;
                out.dismissed = picked.dismissed;
                out.retry = picked.retry;
            }
            let in_row = control_row(ui, styles, facts, picks, pickers, marks, &mut out);
            if facts.show_line && !in_row {
                out.change = mentions::line(ui, styles, facts.line, true, !facts.locked);
            }
            if let Some(prep) = &facts.prep {
                prep_line(ui, styles, prep);
            }
            if let Some(notice) = facts.notice {
                let at = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .padding(Edges::xy(space::S12, 0.0));
                ui.container(Id::new("notice-box"), &at, |ui| {
                    ui.label(Id::new("notice"), notice, &styles.error, true);
                });
            }
        });
    });
    out
}

/// What the control row measured of itself, for the next frame to tell
/// how it fits.
#[derive(Copy, Clone, Default, PartialEq)]
struct RowWidths {
    /// The pickers side by side, whether or not they are now.
    pickers: f32,
    start: f32,
    /// How the row was laid out.
    layout: Fit,
}

/// How the controls under the box are laid out, widest first.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
enum Fit {
    /// The line, the pickers and Start on one row.
    InRow,
    /// The pickers and Start on one row; the line under them.
    #[default]
    OneRow,
    /// The pickers on one row; the line and Start under them.
    Paired,
    /// The pickers on one row (each on its own when they do not fit
    /// side by side), then the line, then Start at the right.
    Stacked { pickers: bool },
}

/// Declares Start and notes its width; returns whether it was clicked.
fn start(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    spec: Button<'_>,
    measured: &mut RowWidths,
) -> bool {
    let clicked = button(ui, styles, Some(marks), Id::new("start"), spec);
    if let Some(r) = ui.rect(Id::new("start")) {
        measured.start = r.w;
    }
    clicked
}

/// Chooses the layout for a row `room` wide from what the last frame
/// measured: nothing is cut or pushed past the box's edge before the
/// row wraps.
fn fit(room: f32, widths: &RowWidths, line: Option<f32>) -> Fit {
    let controls = widths.pickers + metrics::PICKER_GAP + widths.start;
    if LINE_IN_ROW && line.is_some_and(|w| room >= controls + space::S4 + w) {
        return Fit::InRow;
    }
    if room >= controls {
        return Fit::OneRow;
    }
    // the line's words pad themselves by `S8`; `S4` more puts them on the
    // box's text edge
    if line.is_some_and(|w| room >= space::S4 + w + metrics::PICKER_GAP + widths.start) {
        return Fit::Paired;
    }
    Fit::Stacked {
        pickers: room < widths.pickers,
    }
}

/// The row under the box: the line that says where the session runs at
/// its left when there is room, the model, effort and permission pickers,
/// then Start, the one primary action, with its right edge on the box's
/// right text edge. As the window narrows the line takes a row of its own
/// under this one; then the line and Start share the row under the
/// pickers; at the narrowest each takes a row of its own (each picker
/// too when they do not fit side by side), Start at the right. Nothing
/// is cut. Returns whether the line was drawn here.
#[allow(clippy::too_many_lines)] // one declaration, top to bottom
fn control_row(
    ui: &mut Ui,
    styles: &Styles,
    facts: &HomeFacts,
    picks: &picker::Facts,
    (open, focus): (&mut Option<Which>, &mut Option<Which>),
    marks: &mut Vec<Mark>,
    out: &mut HomeOut,
) -> bool {
    let widths = *ui.state::<RowWidths>(Id::new("row-widths"));
    let room = ui.rect(Id::new("controls")).map(|r| r.w + 0.5);
    let known = widths.pickers > 0.0 && widths.start > 0.0;
    let line = facts.show_line.then_some(facts.line.width);
    let layout = match room {
        Some(room) if known => fit(room, &widths, line),
        _ => Fit::OneRow,
    };
    if layout != widths.layout {
        ui.state::<RowWidths>(Id::new("row-widths")).layout = layout;
        ui.request_frame();
    }
    let label = match facts.prep {
        Some(p) if p.failed.is_none() => "Starting\u{2026}",
        // one button after a failure: Retry until the reader changes
        // something, then Start again
        Some(p) if p.retry => "Retry",
        _ => "Start",
    };
    let spec = Button::new(ButtonKind::Primary, label)
        .icon_after(Icon::ArrowUp)
        .enabled(facts.can_start);
    let mut measured = widths;
    let in_row = layout == Fit::InRow;
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(metrics::CONTROLS_GAP);
    let mut change = None;
    ui.container(Id::new("controls"), &column, |ui| {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges {
                // the line's words pad themselves by `S8`: `S4` more puts
                // them on the box's text edge
                left: if in_row { space::S4 } else { 0.0 },
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
            })
            .align(Align::Start, Align::Center);
        ui.container(Id::new("row"), &row, |ui| {
            if in_row {
                change = mentions::line(ui, styles, facts.line, false, !facts.locked);
                ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            }
            let fit = if matches!(layout, Fit::Stacked { pickers: true }) {
                Style::column().gap(metrics::CONTROLS_GAP)
            } else {
                Style::row().align(Align::Start, Align::Center)
            };
            ui.container(Id::new("pickers"), &fit, |ui| {
                out.pick = picker::show(ui, styles, open, focus, picks, marks);
                // side by side or not, what they would take on one row
                let shown = [Which::Model, Which::Effort, Which::Permission];
                let sum: f32 = shown
                    .iter()
                    .filter_map(|&w| ui.rect(picker::trigger_id(w)))
                    .map(|r| r.w)
                    .sum();
                measured.pickers = sum;
            });
            if matches!(layout, Fit::InRow | Fit::OneRow) {
                if !in_row {
                    ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                }
                ui.spacer(Sizing::Fixed(metrics::PICKER_GAP), Sizing::Fixed(1.0));
                out.start = start(ui, styles, marks, spec, &mut measured);
            }
        });
        match layout {
            Fit::InRow | Fit::OneRow => {}
            Fit::Paired => {
                let second = Style::row()
                    .size(Sizing::GROW, Sizing::Fixed(metrics::CONTROLS))
                    .padding(Edges {
                        left: space::S4,
                        right: 0.0,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("second"), &second, |ui| {
                    change = mentions::line(ui, styles, facts.line, false, !facts.locked);
                    ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                    out.start = start(ui, styles, marks, spec, &mut measured);
                });
            }
            Fit::Stacked { .. } => {
                if facts.show_line {
                    change = mentions::line(ui, styles, facts.line, true, !facts.locked);
                }
                let last = Style::row()
                    .size(Sizing::GROW, Sizing::Fixed(metrics::CONTROLS))
                    .align(Align::End, Align::Center);
                ui.container(Id::new("second"), &last, |ui| {
                    out.start = start(ui, styles, marks, spec, &mut measured);
                });
            }
        }
    });
    if change.is_some() {
        out.change = change;
    }
    let kept = ui.state::<RowWidths>(Id::new("row-widths"));
    let moved = (kept.pickers, kept.start) != (measured.pickers, measured.start);
    (kept.pickers, kept.start) = (measured.pickers, measured.start);
    if moved {
        // the layout chosen from the old widths may not be the one these
        // choose: another frame decides with them
        ui.request_frame();
    }
    in_row || (layout != Fit::OneRow && facts.show_line)
}

/// Under the box while a session is being made: where, in the second
/// tone; once it failed, what failed (Start, reading Retry, asks again).
fn prep_line(ui: &mut Ui, styles: &Styles, prep: &HomePrep) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(space::S12, 0.0))
        .align(Align::Start, Align::Center);
    ui.container(Id::new("prep"), &row, |ui| match prep.failed {
        None => ui.label(Id::new("status"), prep.status, &styles.small, true),
        Some(why) => ui.label(Id::new("failed"), why, &styles.error, true),
    });
}

/// The box: the composer's field (its edge, radius, padding and caret),
/// drawn by a row that holds the chips and then the text, so that the
/// chips sit in the box. The row draws the field's edge, focused or not.
fn message_box(
    ui: &mut Ui,
    styles: &Styles,
    facts: &HomeFacts,
    message: &mut TextFieldState,
    focus: &mut bool,
    marks: &mut Vec<Mark>,
    out: &mut HomeOut,
) {
    let field = composer::field_style(ui);
    let id = Id::new("message");
    let full = Id::within(ui.scoped(id), Id::new("message-field"));
    let edge = if ui.focused() == Some(full) {
        field.focus_border
    } else {
        field.border
    };
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .radius(field.radius)
        .padding(field.padding)
        .align(Align::Start, Align::Start);
    if let Some(fill) = field.fill {
        style = style.fill(fill);
    }
    if let Some((width, paint)) = edge {
        style = style.border(width, paint);
    }
    ui.group(id, Role::Group, "New session message", &style, |ui| {
        out.remove = mentions::chips(ui, styles, facts.mentions, marks);
        if ui.focus_requests_allowed() && std::mem::take(focus) {
            ui.focus(Id::new("message-field"));
        }
        let at_start = message.selection() == (0, 0);
        out.keys = mentions::keys(
            ui,
            full,
            facts.picker.is_some(),
            at_start,
            !facts.mentions.is_empty(),
        );
        let mut inner = field;
        inner.padding = Edges::all(0.0);
        inner.fill = None;
        inner.border = None;
        inner.radius = 0.0;
        // the row draws the edge: a ring of no ink, as `None` would give
        // the toolkit's own
        inner.focus_border = Some((0.0, Paint::indexed(slots::FAINT)));
        // while the picker shows a row, Tab takes it instead of moving
        // focus; with none, Tab moves on (to a failed catalog's Retry)
        inner.wants_tabs = facts.picker.as_ref().is_some_and(|p| !p.entries.is_empty());
        if !facts.locked {
            ui.accept_pasted_image(full);
        }
        let response = ui.text_field(Id::new("message-field"), message, PLACEHOLDER, &inner);
        out.pasted = ui.take_pasted_image();
        out.submitted =
            response.submitted && (!message.text().trim().is_empty() || !facts.images.is_empty());
        // Escape that closed the picker does not close the page
        out.escaped = response.escaped && !out.keys.dismiss;
        out.changed = response.changed;
    });
}

/// The card: "Ready when you are", or the first-session words.
pub fn ready(ui: &mut Ui, styles: &Styles, facts: &Facts, marks: &mut Vec<Mark>) -> Out {
    let mut out = Out::default();
    let (title, body) = card_words(facts.any_sessions);
    let t = ui.theme();
    let background = t.background;
    let page = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .fill(background)
        // the old card sits about 9 points under the center of the whole
        // window, bar included (measured in the pair)
        .padding(Edges {
            left: 24.0,
            right: 24.0,
            top: 24.0,
            bottom: 24.0 + height::STRIP - 18.0,
        })
        .align(Align::Center, Align::Center);
    ui.container(Id::new("ready"), &page, |ui| {
        let card = Style::column()
            .size(Sizing::grow_between(0.0, 320.0), Sizing::FIT)
            .align(Align::Start, Align::Start);
        ui.container(Id::new("card"), &card, |ui| {
            icons::declare(
                ui,
                marks,
                Id::new("icon"),
                Icon::MessageSquarePlus,
                24.0,
                ev_ui::slot::TEXT_DIM,
            );
            ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(16.0));
            let medium = styles.crumb_title.font;
            ui.label(
                Id::new("title"),
                title,
                &sized(styles.body, 20.0, Some(medium)),
                false,
            );
            ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(8.0));
            let words = TextStyle {
                paint: Paint::indexed(ev_ui::slot::TEXT_DIM),
                line_height: 19.5,
                ..styles.body
            };
            ui.label(Id::new("body"), body, &words, true);
            ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(20.0));
            actions(ui, styles, marks, &mut out);
        });
    });
    out
}

/// "New directory session" (the one primary action of the pane) and
/// "Start without a project" (a ghost button with a plus).
fn actions(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, out: &mut Out) {
    out.directory = button(
        ui,
        styles,
        None,
        Id::new("new-directory"),
        Button::new(ButtonKind::Primary, "New directory session"),
    );
    out.general = button(
        ui,
        styles,
        Some(marks),
        Id::new("start-general"),
        Button::new(ButtonKind::Ghost, "Start without a project").icon(Icon::Plus),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_says_what_the_old_one_says() {
        assert_eq!(
            card_words(true),
            (
                "Ready when you are",
                "Open a session from the sidebar, or start something new."
            )
        );
        assert_eq!(card_words(false).0, "Start your first session");
    }

    #[test]
    fn home_is_for_a_window_that_opened_nothing_and_waits_for_nothing() {
        assert!(is_home(false, false));
        assert!(!is_home(true, false));
        assert!(!is_home(false, true));
    }
}
