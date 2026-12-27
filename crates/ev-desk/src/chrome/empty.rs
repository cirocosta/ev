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
use ev_host::{Event, Key, TextEvent};
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, TextFieldHook, TextFieldState, Ui};

use super::controls::{Button, Kind as ButtonKind, button};
use super::picker::{self, Which};
use super::{composer, mentions, metrics};
use crate::directory_picker::{self, Browser, Query, RowKey, Rows, Shown, View};
use crate::icons::{self, Icon, Mark};
use crate::mention::{self, Kind, Mention};
use crate::theme::{Styles, Type, bleed, height, role, scale, slots, space};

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
            "Choose a directory to work in, or start without one.",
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
    pub(crate) directories: Option<Directories<'a>>,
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
    /// The mode `/plan` or `/goal` turned the box into, as in a session.
    pub aim: Option<composer::Aim>,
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

/// What the reader did on Home.
// independent things a frame's keys and clicks can say, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Default)]
pub(crate) struct HomeOut {
    pub(crate) ranked: Option<Rows>,
    pub(crate) accepted_directory: Option<String>,
    /// The folder picker's row after the keys, and whether they chose it.
    pub(crate) cursor: Option<(usize, bool)>,
    /// The endpoint revision the painted folder rows belong to.
    pub(crate) painted_route: Option<u64>,
    /// A message was sent from the box.
    pub submitted: bool,
    /// Escape in the box, not taken by the picker.
    pub escaped: bool,
    /// The box's text changed.
    pub changed: bool,
    pub labels_changed: bool,
    /// Keys the picker and the chips took.
    pub keys: mentions::Keys,
    /// A row of the picker was clicked.
    pub clicked: Option<usize>,
    /// A press outside the picker and the box.
    pub dismissed: bool,
    /// The Retry of a failed folder listing in the picker.
    pub retry: bool,
    /// The remove control of a chip.
    pub remove: Option<usize>,
    /// A word of the line above the box: change that part.
    pub change: Option<Kind>,
    /// What the model, effort and permission pickers picked.
    pub pick: picker::Out,
    /// Start (or Retry, in its place) was clicked.
    pub start: bool,
    pub pasted: Vec<ev_host::ClipboardImage>,
    pub images: super::chips::Out,
    /// `/plan` or `/goal` left the text and became the box's mode.
    pub aim: Option<composer::Aim>,
    /// Text typed after the Enter of this frame: it is not part of the
    /// message that Enter sent.
    pub after: String,
    /// The field, whose keys the next page takes over.
    pub field: Option<Id>,
    /// Backspace in the empty box left its mode.
    pub leave_aim: bool,
    /// Where the message box and Start were in the frame on screen, for
    /// the screen reader's elements.
    pub field_rect: Option<ev_draw::geom::Rect>,
    pub start_rect: Option<ev_draw::geom::Rect>,
    pub attachment_scope: Option<Id>,
}

/// The placeholder of Home's box.
pub const PLACEHOLDER: &str = "Describe a task or ask a question";
pub const LABELS_PLACEHOLDER: &str = "Labels (comma separated)";

/// The message field is the last row of Home. The session context, controls
/// and feedback share the space above it, scrolling if they exceed its height.
// the parts of one page, in order
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn home(
    ui: &mut Ui,
    styles: &Styles,
    facts: &HomeFacts,
    picks: &picker::Facts,
    pickers: (&mut Option<Which>, &mut Option<Which>),
    message: &mut TextFieldState,
    labels: Option<(&mut TextFieldState, bool)>,
    refs: &mut super::refs::Refs,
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
            // the card is where a session's box is: Start moves nothing
            .padding(Edges {
                left: scale::READING_INSET - bleed::READING,
                right: scale::READING_INSET - bleed::READING,
                top: metrics::TOP,
                bottom: metrics::BOTTOM,
            })
            .gap(space::S8)
            .align(Align::End, Align::Start);
        ui.container(Id::new("column"), &column, |ui| {
            let auxiliary = Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S8);
            let context = Id::new("context");
            if !facts.locked && refs.has_attachments() {
                out.attachment_scope = Some(ui.scoped(context));
            }
            ui.scroll(context, &auxiliary, |ui| {
                let heading = TextStyle {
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
                if !facts.locked {
                    super::refs::attachments(ui, styles, marks, refs);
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
            });
            // one card: where it runs, the images, the message with its
            // pills, what a source token means, the settings and Start
            let card = card_frame(ui, facts);
            ui.container(Id::new("card"), &card, |ui| {
                if facts.show_line {
                    let chips = mentions::chips(
                        ui,
                        styles,
                        facts.line,
                        !facts.locked,
                        !refs.literal_prompt(),
                        marks,
                    );
                    (out.change, out.remove) = (chips.change, chips.remove);
                    if chips.add {
                        // the + starts a token where the caret is, as typing @ would
                        let caret = message.selection().1;
                        let pad =
                            caret > 0 && !message.text()[..caret].ends_with(char::is_whitespace);
                        message.insert(if pad { " @" } else { "@" });
                        *focus = true;
                        out.changed = true;
                        ui.request_frame();
                    }
                }
                if let Some((labels, locked)) = labels {
                    if locked {
                        if !labels.is_empty() {
                            ui.label(Id::new("labels-locked"), labels.text(), &styles.small, true);
                        }
                    } else {
                        let mut style = ev_ui::TextFieldStyle::from_theme(ui.theme()).single_line();
                        super::controls::field_edge(&mut style);
                        style.text = styles.ui;
                        let field =
                            ui.text_field(Id::new("labels"), labels, LABELS_PLACEHOLDER, &style);
                        out.labels_changed = field.changed;
                    }
                }
                out.images = super::chips::show(ui, facts.images, |_| !facts.locked, thumbs, marks);
                message_box(ui, facts, message, refs, focus, &mut out);
                out.field_rect = ui.rect(Id::new("message"));
                if !facts.locked || !refs.literal_prompt() {
                    super::refs::editor(ui, styles, marks, refs, message);
                }
                if std::mem::take(&mut refs.refocus) {
                    *focus = true;
                    ui.request_frame();
                }
                super::refs::strip(ui, styles, marks, refs, message);
                // red once the caret has left a broken token; Start refuses
                // every one, which `can_start` already says
                let broken = refs.unresolved(message).count();
                footer(ui, styles, facts, picks, pickers, broken, marks, &mut out);
            });
            let painted = if out.changed
                && !out.keys.dismiss
                && message.composition().is_none()
                && out.accepted_directory.is_none()
                && let Some(Directories {
                    browser,
                    machine,
                    target,
                    ..
                }) = facts.directories
                && let (Some(query), Some(rows)) = (directory_query(message), &out.ranked)
            {
                Some(mentions::PickerView {
                    directory: Some(browser.view(machine, query, rows)),
                    target,
                    route: browser.route_revision(),
                    entries: &[],
                    at: out.cursor.map_or(0, |(at, _)| at),
                })
            } else {
                facts.picker.filter(|view| {
                    view.directory.is_none() || (!out.changed && message.composition().is_none())
                })
            };
            if let Some(view) = painted {
                out.painted_route = view.directory.map(|_| view.route);
                // the picker hangs from the card the box is in
                let picked = mentions::picker(ui, styles, Id::new("card"), &view);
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

/// The card's frame: the box's fill, and its edge, focused or in a mode's
/// tint, as the message's own box had it.
fn card_frame(ui: &Ui, facts: &HomeFacts) -> Style {
    let mut field = composer::field_style(ui);
    if let Some((_, slot)) = facts
        .aim
        .map(composer::Aim::mode)
        .and_then(composer::Mode::look)
    {
        let tint = |alpha: u8| Paint::Indexed {
            index: ev_draw::color::PaletteIndex(slot),
            alpha,
        };
        field.border = Some((1.0, tint(77)));
        field.focus_border = Some((super::controls::FOCUS_EDGE, tint(140)));
    }
    // the message's field: card, then its box, then the field
    let message = Id::within(
        Id::within(ui.scoped(Id::new("card")), Id::new("message")),
        Id::new("message-field"),
    );
    let edge = if ui.focused() == Some(message) {
        field.focus_border
    } else {
        field.border
    };
    let mut style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::all(space::S12))
        .gap(space::S8)
        .radius(field.radius);
    if let Some(fill) = field.fill {
        style = style.fill(fill);
    }
    if let Some((width, paint)) = edge {
        style = style.border(width, paint);
    }
    style
}

/// What the footer measured of itself, for the next frame to tell how it
/// fits.
#[derive(Copy, Clone, Default, PartialEq)]
struct RowWidths {
    /// The pickers side by side, whether or not they are now.
    pickers: f32,
    start: f32,
    /// How the row was laid out.
    layout: Fit,
}

/// How the footer is laid out, widest first. Nothing is cut: as the card
/// narrows the hint goes first, then Start takes a row of its own, then
/// each picker.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
enum Fit {
    /// The hint, the pickers and Start on one row.
    #[default]
    Full,
    /// The pickers and Start on one row.
    OneRow,
    /// The pickers on one row (each on its own when they do not fit side
    /// by side), then Start at the right.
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

/// Chooses the layout for a footer `room` wide from what the last frame
/// measured.
fn fit(room: f32, widths: &RowWidths) -> Fit {
    let controls = widths.pickers + metrics::PICKER_GAP + widths.start;
    if room >= HINT_WIDTH + space::S16 + controls {
        Fit::Full
    } else if room >= controls {
        Fit::OneRow
    } else {
        Fit::Stacked {
            pickers: room < widths.pickers,
        }
    }
}

/// The card's footer: a quiet hint of what `@` does (what is wrong, when a
/// reference does not read), the model, effort and permission pickers, and
/// Start, the one primary action, on the card's right edge.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)] // one declaration, left to right
fn footer(
    ui: &mut Ui,
    styles: &Styles,
    facts: &HomeFacts,
    picks: &picker::Facts,
    (open, focus): (&mut Option<Which>, &mut Option<Which>),
    broken: usize,
    marks: &mut Vec<Mark>,
    out: &mut HomeOut,
) {
    let widths = *ui.state::<RowWidths>(Id::new("row-widths"));
    let room = ui.rect(Id::new("controls")).map(|r| r.w + 0.5);
    let known = widths.pickers > 0.0 && widths.start > 0.0;
    let layout = match room {
        Some(room) if known => fit(room, &widths),
        _ => Fit::Full,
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
    let (hint, ink) = match broken {
        0 => (HINT, role::TEXT_3),
        1 => ("Fix the red reference, or esc on it", role::DANGER),
        _ => ("Fix the red references, or esc on them", role::DANGER),
    };
    let hint_style = styles.small.with_paint(Paint::indexed(ink));
    let mut measured = widths;
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(metrics::CONTROLS_GAP);
    ui.container(Id::new("controls"), &column, |ui| {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("row"), &row, |ui| {
            // a broken reference says so even where the hint has no room
            if layout == Fit::Full || broken > 0 {
                let words = Style::row().size(Sizing::GROW, Sizing::FIT).clip();
                ui.container(Id::new("hint"), &words, |ui| {
                    ui.label_truncated(Id::new("l"), hint, &hint_style);
                });
            } else {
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
            if !matches!(layout, Fit::Stacked { .. }) {
                ui.spacer(Sizing::Fixed(metrics::PICKER_GAP), Sizing::Fixed(1.0));
                out.start = start(ui, styles, marks, spec, &mut measured);
                out.start_rect = ui.rect(Id::new("start"));
            }
        });
        if matches!(layout, Fit::Stacked { .. }) {
            let last = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(metrics::CONTROLS))
                .align(Align::End, Align::Center);
            ui.container(Id::new("second"), &last, |ui| {
                out.start = start(ui, styles, marks, spec, &mut measured);
                out.start_rect = ui.rect(Id::new("start"));
            });
        }
    });
    let kept = ui.state::<RowWidths>(Id::new("row-widths"));
    let moved = (kept.pickers, kept.start) != (measured.pickers, measured.start);
    (kept.pickers, kept.start) = (measured.pickers, measured.start);
    if moved {
        // the layout chosen from the old widths may not be the one these
        // choose: another frame decides with them
        ui.request_frame();
    }
}

/// The room the hint's words take in the `label` role, its padding
/// included: the sentence is fixed.
const HINT_WIDTH: f32 = 300.0;

/// What the footer says `@` does.
const HINT: &str = "@ adds a repository, pull request or ticket";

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
    Query::new(mention::directory_path(typed)?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Navigate {
    Move(isize),
    Take,
    Complete,
    Open,
    Parent,
    Dismiss,
}

impl Navigate {
    fn of(event: &Event) -> Option<Self> {
        match event {
            Event::Key(k) if k.modifiers == ev_host::Modifiers::NONE => match k.key {
                Key::Up => Some(Self::Move(-1)),
                Key::Down => Some(Self::Move(1)),
                Key::Enter => Some(Self::Take),
                Key::Tab => Some(Self::Complete),
                Key::Right => Some(Self::Open),
                Key::Left => Some(Self::Parent),
                Key::Escape => Some(Self::Dismiss),
                _ if k.text.as_deref() == Some("/") => Some(Self::Open),
                _ => None,
            },
            Event::Text(TextEvent::Commit(text), _) if text == "/" => Some(Self::Open),
            _ => None,
        }
    }
}

/// What the folder picker's keys need from the window.
#[derive(Clone, Copy)]
pub(crate) struct Directories<'a> {
    pub browser: &'a Browser,
    pub machine: &'a str,
    pub target: u64,
    /// The rows last on screen.
    pub shown: &'a Shown,
    /// Escape closed the picker at this revision of the text.
    pub dismissed: Option<u64>,
}

/// The folder picker's keys, each against the text as the events before it
/// left it. While the text is the one on screen a key means the row on
/// screen, even if a reply arrived since. After an edit it means the row the
/// edit's own frame would have shown: a ranked one only from listings that
/// were already there when the last frame was drawn, else the typed path.
struct DirectoryKeys<'a> {
    with: Directories<'a>,
    /// The text the cursor `at` belongs to.
    place: (u64, (usize, usize)),
    at: usize,
    chosen: bool,
    /// Tab was the picker's when the events came.
    claimed: bool,
    dismissed: Option<u64>,
    accepted: Option<String>,
    /// Enter with a modifier on a directory query, which must not send it.
    held_send: bool,
    start_revision: u64,
    ranked: Option<Rows>,
}

impl<'a> DirectoryKeys<'a> {
    fn new(with: Directories<'a>, message: &TextFieldState, claimed: bool) -> Self {
        Self {
            place: with.shown.place,
            at: with.shown.at,
            chosen: with.shown.chosen,
            claimed,
            dismissed: with.dismissed,
            accepted: None,
            held_send: false,
            start_revision: message.revision(),
            ranked: None,
            with,
        }
    }

    /// Moves the cursor to the first row when the text is another one.
    fn follow(&mut self, message: &TextFieldState) {
        let place = (message.revision(), message.selection());
        if self.place != place {
            self.place = place;
            self.at = 0;
            self.chosen = false;
        }
    }

    fn navigate(&mut self, message: &mut TextFieldState, command: Navigate, slash: bool) -> bool {
        let Directories {
            browser,
            machine,
            target,
            shown,
            ..
        } = self.with;
        let Some(query) = directory_query(message) else {
            return false;
        };
        if command == Navigate::Dismiss {
            self.dismissed = Some(message.revision());
            return true;
        }
        let none = Rows::default();
        let ranked;
        let same = shown.is_of(query);
        // the machine or its endpoint is not the one on screen: the row the
        // reader means is gone, and no other stands in for it
        if shown.open
            && (shown.target != target
                || shown.route != browser.route_revision()
                || !browser.is_current(machine, query.parent))
        {
            return !slash;
        }
        let view = if same {
            shown.view(query)
        } else if shown.version == browser.version() && browser.is_current(machine, query.parent) {
            ranked = browser.rank(machine, query);
            browser.view(machine, query, &ranked)
        } else {
            View::typed_only(query, &none)
        };
        let at = self.at.min(view.len() - 1);
        let gone = same
            && matches!(view.key(at), RowKey::Folder(name) if shown
                .list()
                .is_some_and(|list| !browser.offers(machine, query.parent, list, name)));
        let path = match command {
            Navigate::Dismiss => unreachable!("already handled"),
            Navigate::Move(by) => {
                let rows = view.len().cast_signed();
                self.at = (at.cast_signed() + by).rem_euclid(rows).cast_unsigned();
                self.chosen = true;
                return true;
            }
            Navigate::Take if gone => return true,
            Navigate::Take => {
                let path = view.path(at);
                let Some((range, _)) = mention::query(message.text(), message.selection()) else {
                    return false;
                };
                crate::start::cut_query(message, range);
                self.accepted = Some(path);
                return true;
            }
            // a Tab that was the picker's never inserts a tab
            Navigate::Complete => match view.completion() {
                Some(name) => {
                    // a refresh can change the ghost without removing the row
                    if same && shown.version != browser.version() {
                        let current = browser.rank(machine, query);
                        if browser.view(machine, query, &current).completion() != Some(name) {
                            return true;
                        }
                    }
                    format!("@dir:{}{name}", query.parent)
                }
                None => return self.claimed,
            },
            Navigate::Open => match view.name(at) {
                Some(name)
                    if !gone
                        && directory_picker::token_name(name)
                        && !(slash && query.prefix.is_empty()) =>
                {
                    format!("@dir:{}{name}/", query.parent)
                }
                _ => return false,
            },
            Navigate::Parent => match query.up().filter(|_| query.prefix.is_empty()) {
                Some(parent) => format!("@dir:{parent}"),
                None => return false,
            },
        };
        let Some((range, _)) = mention::query(message.text(), message.selection()) else {
            return false;
        };
        message.select(range.start, range.end);
        message.insert(&path);
        true
    }
}

impl TextFieldHook for DirectoryKeys<'_> {
    fn event(&mut self, _: usize, event: &Event, message: &mut TextFieldState) -> bool {
        self.follow(message);
        let command = Navigate::of(event);
        let reading = message.composition().is_none()
            && self.dismissed != Some(message.revision())
            && directory_query(message).is_some();
        if reading && self.accepted.is_some() {
            // one directory was taken by an earlier key: no second, no send
            return matches!(command, Some(Navigate::Take | Navigate::Complete));
        }
        if !reading {
            return self.claimed && command == Some(Navigate::Complete);
        }
        let Some(command) = command else {
            self.held_send |= matches!(event, Event::Key(k) if k.key == Key::Enter);
            return false;
        };
        let slash =
            command == Navigate::Open && !matches!(event, Event::Key(k) if k.key == Key::Right);
        self.navigate(message, command, slash)
    }

    fn wants_tabs(&mut self, message: &TextFieldState, style: bool) -> bool {
        self.follow(message);
        if message.revision() == self.start_revision {
            return style;
        }
        if self.accepted.is_some()
            || message.composition().is_some()
            || self.dismissed == Some(message.revision())
        {
            return false;
        }
        let Some(query) = directory_query(message) else {
            return style;
        };
        let Directories {
            browser, machine, ..
        } = self.with;
        let rows = self.ranked.insert(browser.rank(machine, query));
        browser.view(machine, query, rows).completion().is_some()
    }
}

/// The first message, with the same field styling as an open conversation.
#[allow(clippy::too_many_lines)] // one declaration, top to bottom
fn message_box(
    ui: &mut Ui,
    facts: &HomeFacts,
    message: &mut TextFieldState,
    refs: &mut super::refs::Refs,
    focus: &mut bool,
    out: &mut HomeOut,
) {
    // the card around it draws the frame and the mode's edge (see
    // `card_frame`): the field itself draws none
    let field = composer::field_style(ui);
    let mode = facts.aim.map(composer::Aim::mode);
    let placeholder = mode
        .and_then(composer::Mode::placeholder)
        .unwrap_or(PLACEHOLDER);
    let id = Id::new("message");
    let full = Id::within(ui.scoped(id), Id::new("message-field"));
    // Backspace in an empty box leaves its mode, as deleting the command
    // would; a held key that emptied the box does not
    out.leave_aim = facts.aim.is_some()
        && message.is_empty()
        && ui.events().any(|e| {
            e.target == Some(full)
                && !e.consumed()
                && matches!(&e.event, Event::Key(k)
                    if k.key == Key::Backspace
                        && k.state == ev_host::KeyState::Down
                        && !k.repeat)
        });
    let style = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(0.0, space::S4))
        .align(Align::Start, Align::Start);
    ui.group(id, Role::Group, "New session message", &style, |ui| {
        if ui.focus_requests_allowed() && std::mem::take(focus) {
            ui.focus(Id::new("message-field"));
        }
        let at_start = message.selection() == (0, 0);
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
        // focus; with none, Tab moves on (to a failed listing's Retry)
        inner.wants_tabs = facts.picker.as_ref().is_some_and(|p| {
            p.directory.is_some_and(|dir| dir.completion().is_some()) || !p.entries.is_empty()
        });
        if !facts.locked {
            ui.accept_pasted_image(full);
        }
        let id = Id::new("message-field");
        out.field = Some(full);
        if !facts.locked && facts.picker.is_none() && message.composition().is_none() {
            out.after = typed_after_enter(ui, full);
        }
        let mut held_send = false;
        // sources typed with @ become pills; the pills' keys go first, so a
        // pill is one unit and a source token's strip has its keys. edits
        // made outside the field (the +, a mention picked) move the pills
        // first: none of them completes a token
        refs.follow_edits(message);
        refs.paint_marks(message);
        let mut pills = refs.keys(message);
        let response = if let Some(with) = facts.directories {
            let claimed = inner.wants_tabs;
            let mut keys = DirectoryKeys::new(with, message, claimed);
            let response = ui.text_field_with_hook(
                id,
                message,
                placeholder,
                &inner,
                &mut super::refs::Both(&mut pills, &mut keys),
            );
            keys.follow(message);
            let dismissed =
                keys.dismissed != with.dismissed && keys.dismissed == Some(message.revision());
            out.keys.dismiss |= dismissed;
            out.accepted_directory = keys.accepted;
            out.ranked = keys.ranked;
            out.cursor = Some((keys.at, keys.chosen));
            held_send = keys.held_send;
            response
        } else {
            ui.text_field_with_hook(id, message, placeholder, &inner, &mut pills)
        };
        let region = pills.finish(message);
        // while the session is being made its sources are fixed: a
        // reference typed now stays words of the first message
        if let Some(region) = region
            && !facts.locked
            && refs.lift(message, region)
        {
            ui.request_frame();
        }
        if response.response.clicked && refs.open_clicked_pill(message) {
            ui.request_frame();
        }
        // as in a session's box: `/plan` or `/goal` and a space leave the
        // text and become the box's mode
        if response.changed
            && !refs.literal_prompt()
            && facts.aim.is_none()
            && !facts.locked
            && let Some(aim) = composer::Aim::take(message)
        {
            out.aim = Some(aim);
        }
        let directory = if out.accepted_directory.is_some() {
            None
        } else if response.changed {
            facts.directories.and_then(|with| {
                let query = directory_query(message)?;
                let rows = out.ranked.as_ref()?;
                Some(with.browser.view(with.machine, query, rows))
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
            let ink = inner.text.with_paint(Paint::indexed(slots::FAINT));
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
        out.pasted.extend(ui.drain_pasted_images_for(full));
        // a send in order with the text: an Enter on a query is the picker's
        let using_directory = held_send
            || message.composition().is_some()
                && facts.picker.is_some_and(|view| view.directory.is_some())
            || response.changed && directory_query(message).is_some();
        // a reference that does not read is the page's check after the
        // frame's edits, for Enter and Start alike (`Desk::declare_home`)
        out.submitted = response.submitted
            && (facts.locked || !using_directory)
            && (!message.text().trim().is_empty() || !facts.images.is_empty());
        // Escape that closed the picker does not close the page
        out.escaped = response.escaped && !out.keys.dismiss;
        out.changed = response.changed;
    });
}

/// Takes the text that arrived for `field` after a plain Enter in the same
/// frame, which the field would add to the message the Enter sends.
fn typed_after_enter(ui: &Ui, field: Id) -> String {
    let mut after = String::new();
    let mut entered = false;
    for event in ui.events().filter(|e| e.target == Some(field)) {
        match &event.event {
            _ if event.consumed() => {}
            Event::Key(key)
                if key.key == Key::Enter
                    && key.state == ev_host::KeyState::Down
                    && key.modifiers == ev_host::Modifiers::NONE =>
            {
                entered = true;
            }
            typed if entered => {
                if let Some(text) = composer::typed(typed) {
                    after.push_str(text);
                    event.consume();
                }
            }
            _ => {}
        }
    }
    after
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
