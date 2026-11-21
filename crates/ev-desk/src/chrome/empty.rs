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
use ev_host::{Event, Key, KeyState, TextEvent};
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, TextFieldState, Ui};

use super::controls::{Button, Kind as ButtonKind, button};
use super::picker::{self, Which};
use super::{composer, mentions, metrics};
use crate::directory_picker::{self, Browser, Query, Rows};
use crate::icons::{self, Icon, Mark};
use crate::mention::{self, Kind, Mention};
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
    /// The mentions taken, as chips above the box.
    pub mentions: &'a [Mention],
    /// Where the session will run.
    pub line: &'a mentions::Line,
    /// The picker, while the box holds an `@` query.
    pub picker: Option<mentions::PickerView<'a>>,
    pub(crate) directories: Option<(&'a Browser, &'a str, u64)>,
    /// Why a mention or a start was refused.
    pub notice: Option<&'a str>,
    /// A timed notice belonging to this page.
    pub timed_notice: Option<&'a str>,
    /// A session being made of the page, or one that failed.
    pub prep: Option<HomePrep<'a>>,
    /// The line above the box shows: not while it would say something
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

/// The line above the box shares the control row, at its left, when the
/// row has room for it beside the pickers and Start: one line to read
/// instead of two. Without the room it takes a row of its own under it.
const LINE_IN_ROW: bool = true;

/// What the reader did on Home.
// independent things a frame's keys and clicks can say, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Default)]
pub(crate) struct HomeOut {
    pub(crate) ranked: Option<Rows>,
    pub(crate) accepted_directory: Option<String>,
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
    /// A word of the line above the box: change that part.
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

/// The message field is the last row of Home. The session context, controls
/// and feedback share the space above it, scrolling if they exceed its height.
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
        .align(Align::End, Align::Center);
    ui.container(Id::new("home"), &page, |ui| {
        let column = Style::column()
            .size(
                Sizing::grow_between(0.0, scale::READING_MEASURE + 2.0 * scale::READING_INSET),
                Sizing::GROW,
            )
            .padding(Edges {
                left: scale::READING_INSET,
                right: scale::READING_INSET,
                top: metrics::TOP,
                bottom: metrics::BOTTOM,
            })
            .gap(space::S8)
            .align(Align::End, Align::Start);
        ui.container(Id::new("column"), &column, |ui| {
            let auxiliary = Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S8);
            ui.scroll(Id::new("context"), &auxiliary, |ui| {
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
                let in_row = control_row(ui, styles, facts, picks, pickers, marks, &mut out);
                if facts.show_line && !in_row {
                    (out.change, out.remove) =
                        mentions::line(ui, styles, facts.line, true, !facts.locked, marks);
                }
                if let Some(prep) = &facts.prep {
                    prep_line(ui, styles, prep);
                }
                for (id, text, ink) in [
                    ("notice-box", facts.notice, &styles.error),
                    ("timed-notice", facts.timed_notice, &styles.small),
                ] {
                    if let Some(text) = text {
                        let row = Style::row()
                            .size(Sizing::GROW, Sizing::FIT)
                            .padding(Edges::xy(space::S12, 0.0));
                        ui.container(Id::new(id), &row, |ui| {
                            ui.label(Id::new("notice"), text, ink, true);
                        });
                    }
                }
                out.images = super::chips::show(ui, facts.images, |_| !facts.locked, thumbs, marks);
            });
            message_box(ui, facts, message, focus, &mut out);
            let painted = if out.changed
                && !out.keys.dismiss
                && message.composition().is_none()
                && let Some((browser, machine, target)) = facts.directories
                && let (Some(query), Some(rows)) = (directory_query(message), &out.ranked)
            {
                Some(mentions::PickerView {
                    directory: Some(browser.view(machine, query, rows)),
                    target,
                    route: browser.route_revision(),
                    entries: &[],
                    at: 0,
                    loading: false,
                    failed: &[],
                    listed: false,
                })
            } else {
                facts.picker.filter(|view| {
                    view.directory.is_none() || (!out.changed && message.composition().is_none())
                })
            };
            if let Some(view) = painted {
                let picked = mentions::picker(ui, styles, Id::new("message"), &view);
                // clicks are interpreted against the rows that preceded this
                // frame's field edits.
                out.clicked = picked
                    .clicked
                    .filter(|_| !out.changed || view.directory.is_none());
                out.dismissed = picked.dismissed;
                out.retry = picked.retry;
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

/// How the controls above the box are laid out, widest first.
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

/// The row above the box: the line that says where the session runs at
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
    let mut context = (None, None);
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
                context = mentions::line(ui, styles, facts.line, false, !facts.locked, marks);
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
                    context = mentions::line(ui, styles, facts.line, false, !facts.locked, marks);
                    ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                    out.start = start(ui, styles, marks, spec, &mut measured);
                });
            }
            Fit::Stacked { .. } => {
                if facts.show_line {
                    context = mentions::line(ui, styles, facts.line, true, !facts.locked, marks);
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
    (out.change, out.remove) = context;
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

/// Above the box while a session is being made: where, in the second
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

fn directory_query(message: &TextFieldState) -> Option<Query<'_>> {
    let (range, typed) = mention::query(message.text(), message.selection())?;
    if message.text()[range.end..]
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace())
    {
        return None;
    }
    Query::new(typed.strip_prefix("dir:")?)
}

#[derive(Clone, Copy)]
enum Navigate {
    Take(usize),
    Complete,
    Open(usize),
    Parent,
}

fn directory_key(ui: &Ui, field: Id, view: mentions::PickerView<'_>) -> Option<(usize, Navigate)> {
    let dir = view.directory?;
    let mut row = view.at;
    ui.events().enumerate().find_map(|(at, e)| {
        if e.consumed() || e.target != Some(field) {
            return None;
        }
        let opens = dir.name(row).is_some_and(directory_picker::token_name);
        let command = match &e.event {
            Event::Key(k)
                if k.state == KeyState::Down && k.modifiers == ev_host::Modifiers::NONE =>
            {
                match k.key {
                    Key::Up => {
                        row = (row + dir.len() - 1) % dir.len();
                        return None;
                    }
                    Key::Down => {
                        row = (row + 1) % dir.len();
                        return None;
                    }
                    Key::Enter => Navigate::Take(row),
                    Key::Tab if dir.completion().is_some() => Navigate::Complete,
                    Key::Right if opens => Navigate::Open(row),
                    Key::Left if dir.query.prefix.is_empty() && dir.query.up().is_some() => {
                        Navigate::Parent
                    }
                    _ if opens
                        && !dir.query.prefix.is_empty()
                        && k.text.as_deref() == Some("/") =>
                    {
                        Navigate::Open(row)
                    }
                    _ => return None,
                }
            }
            Event::Text(TextEvent::Commit(text), _)
                if text == "/" && opens && !dir.query.prefix.is_empty() =>
            {
                Navigate::Open(row)
            }
            _ => return None,
        };
        Some((at, command))
    })
}

fn navigate_directory(
    message: &mut TextFieldState,
    browser: &Browser,
    machine: &str,
    view: mentions::PickerView<'_>,
    command: Navigate,
    accepted: &mut Option<String>,
) -> bool {
    let Some(dir) = view.directory else {
        return false;
    };
    if message.composition().is_some()
        || directory_query(message).is_none_or(|query| query.path != dir.query.path)
        || !browser.is_current(machine, dir.query.parent)
    {
        // The target from the start of the frame is already gone. A Tab
        // claimed for completion must never fall back to inserting a tab.
        return matches!(command, Navigate::Complete);
    }
    let Some((range, _)) = mention::query(message.text(), message.selection()) else {
        return false;
    };
    let path = match command {
        Navigate::Take(at) => {
            *accepted = Some(dir.path(at));
            crate::start::cut_query(message, range);
            return true;
        }
        Navigate::Complete => dir
            .completion()
            .map(|name| format!("@dir:{}{name}", dir.query.parent)),
        Navigate::Open(at) => dir
            .name(at)
            .map(|name| format!("@dir:{}{name}/", dir.query.parent)),
        Navigate::Parent => dir.query.up().map(|parent| format!("@dir:{parent}")),
    };
    let Some(path) = path else { return false };
    message.select(range.start, range.end);
    message.insert(&path);
    true
}

/// The first message, with the same field styling as an open conversation.
fn message_box(
    ui: &mut Ui,
    facts: &HomeFacts,
    message: &mut TextFieldState,
    focus: &mut bool,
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
        if ui.focus_requests_allowed() && std::mem::take(focus) {
            ui.focus(Id::new("message-field"));
        }
        let at_start = message.selection() == (0, 0);
        let directory_command = facts.picker.and_then(|view| directory_key(ui, full, view));
        out.keys = mentions::keys(
            ui,
            full,
            facts.picker.as_ref(),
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
        inner.wants_tabs = facts.picker.as_ref().is_some_and(|p| {
            p.directory.is_some_and(|dir| dir.completion().is_some()) || !p.entries.is_empty()
        });
        if !facts.locked {
            ui.accept_pasted_image(full);
        }
        let id = Id::new("message-field");
        let response = if let Some((browser, machine, _)) = facts.directories
            && let Some(view) = facts.picker
            && let Some((at, command)) = directory_command
        {
            ui.text_field_with_key(id, message, PLACEHOLDER, &inner, at, |message| {
                navigate_directory(
                    message,
                    browser,
                    machine,
                    view,
                    command,
                    &mut out.accepted_directory,
                )
            })
        } else {
            ui.text_field(id, message, PLACEHOLDER, &inner)
        };
        let directory = if out.accepted_directory.is_some() {
            None
        } else if response.changed {
            facts.directories.and_then(|(browser, machine, _)| {
                if message.composition().is_some() || out.keys.dismiss {
                    return None;
                }
                let query = directory_query(message)?;
                let rows = out.ranked.insert(browser.rank(machine, query));
                Some(browser.view(machine, query, rows))
            })
        } else {
            facts.picker.and_then(|p| p.directory)
        };
        if response.focused
            && message.selection().1 == message.text().len()
            && let Some(dir) = directory
            && let Some(suffix) = dir
                .completion()
                .and_then(|name| name.strip_prefix(dir.query.prefix))
            && let Some(caret) = message.multiline_caret()
            && let Some(viewport) = ui.rect(Id::new("message-field"))
            && caret.x < viewport.w
            && caret.y >= 0.0
            && caret.y + caret.h <= viewport.h + 0.5
        {
            let ink = TextStyle {
                paint: Paint::indexed(slots::FAINT),
                ..inner.text
            };
            let from = Anchor::Inside {
                id: Id::new("message-field"),
                x: Align::Start,
                y: Align::Start,
                offset: ev_draw::geom::Point::new(caret.x + 1.0, caret.y),
            };
            let region = Style::row()
                .size(
                    Sizing::Fixed((viewport.w - caret.x - 1.0).max(0.0)),
                    Sizing::Fixed(caret.h),
                )
                .clip();
            ui.floating_decoration(Id::new("directory-completion"), from, &region, |ui| {
                ui.label(Id::new("suffix"), suffix, &ink, false);
            });
        }
        out.pasted = ui.take_pasted_image();
        let using_directory = facts.picker.is_some_and(|view| view.directory.is_some())
            || response.changed && directory_query(message).is_some();
        out.submitted = response.submitted
            && (facts.locked || !using_directory)
            && (!message.text().trim().is_empty() || !facts.images.is_empty());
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
