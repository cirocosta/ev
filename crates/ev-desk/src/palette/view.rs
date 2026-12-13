//! The palette as a modal layer, in the popup look (`chrome::popup`,
//! `Popup::PALETTE`): 700 points wide at most, 8 below the strip, its
//! query field (the field's edges, no fill of its own), the scopes as
//! ghost buttons (the one on in the pressed fill), the count line, ten
//! rows of 32 (the kind in a fixed column, the label, the detail in a
//! fixed column), the note and the details of the selected row. A match
//! is marked in the text ink at 600: amber means "waiting for you".
//!
//! The modal blocks the window below it and keeps Tab inside. The query
//! field keeps the keyboard; Up, Down, Tab, Enter and Ctrl-1 to Ctrl-6 are
//! taken here before the field sees them, and Escape comes from the
//! modal as `dismissed`.

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState, ScrollPhase};
use ev_live::DirectorySnap;
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, TextFieldStyle, Ui};

use super::search::{self, Query};
use super::{Item, Palette, ROW_HEIGHT, SHOWN, Scope, Target};
use crate::chrome::controls::{self, Button, Kind, button};
use crate::chrome::popup::{self, Popup};
use crate::theme::{Styles, height, role, space};

/// The kind column: the widest kind word ("Command") in the caption role.
const KIND: f32 = space::S48 + space::S8;

/// The panel's widest.
const WIDTH: f32 = 700.0;
/// The window's room above the panel: it opens below the strip, never
/// over it.
const TOP: f32 = height::STRIP + space::S8;
/// The fewest window heights that show the details of the row.
const DETAILS_FROM: f32 = 320.0;

/// What the reader did in a frame.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// Enter, Tab or a click took a row.
    pub run: Option<Target>,
    /// Escape, or a click outside the panel.
    pub close: bool,
    /// The query changed: the files may need asking for.
    pub changed: bool,
}

/// The keys the palette takes before its field does.
#[derive(Default)]
struct Keys {
    /// Rows moved: negative is up.
    moved: isize,
    /// Enter or Tab.
    enter: bool,
    /// Ctrl-1 to Ctrl-6.
    scope: Option<usize>,
    /// Rows the wheel scrolled.
    wheel: isize,
}

fn take_keys(ui: &Ui, field: Id) -> Keys {
    let mut keys = Keys::default();
    for e in ui.events() {
        if e.consumed() {
            continue;
        }
        match &e.event {
            Event::Key(k) if k.state == KeyState::Down && e.target == Some(field) => {
                let m = k.modifiers;
                let plain = !(m.ctrl() || m.alt() || m.meta() || m.shift());
                match k.key {
                    Key::Up if plain => keys.moved -= 1,
                    Key::Down if plain => keys.moved += 1,
                    Key::Tab if plain => keys.enter = true,
                    // Enter stays unconsumed: it reaches `App::event`
                    // after the frame, where a host request that the
                    // chosen action makes (quit, minimize) is carried out
                    Key::Enter => {
                        keys.enter = true;
                        continue;
                    }
                    Key::Char { base, .. }
                        if m.ctrl()
                            && !(m.alt() || m.meta() || m.shift())
                            && ('1'..='6').contains(&base) =>
                    {
                        keys.scope = Some(usize::from(base as u8 - b'1'));
                    }
                    _ => continue,
                }
                e.consume();
            }
            Event::Scroll(s) if s.phase != ScrollPhase::MayBegin && s.delta.1 != 0.0 => {
                keys.wheel += if s.delta.1 < 0.0 { 1 } else { -1 };
            }
            _ => {}
        }
    }
    keys
}

/// A row of `text` with the matches in the accent and bold (unless
/// `mark` is off: a key is never marked), in a box of `width` that clips
/// what does not fit.
fn marked(
    ui: &mut Ui,
    id: Id,
    text: &str,
    (query, mark): (&Query, bool),
    base: &TextStyle,
    hit: &TextStyle,
    width: Sizing,
) {
    let style = Style::row()
        .size(width, Sizing::FIT)
        .align(Align::Start, Align::Center)
        .clip();
    ui.container(id, &style, |ui| {
        // the ranges and the lowercase text are scratch that the frames
        // share: taken out for the row and put back, so a frame that
        // changes nothing allocates nothing
        let (mut ranges, mut scratch) = SCRATCH.with(|s| std::mem::take(&mut *s.borrow_mut()));
        ranges.clear();
        if mark {
            search::highlights_into(text, query, &mut ranges, &mut scratch);
        }
        if ranges.is_empty() {
            SCRATCH.with(|s| *s.borrow_mut() = (ranges, scratch));
            ui.label_truncated(Id::new("t"), text, base);
            return;
        }
        // one label for the whole text, so the cut and its ellipsis
        // come where the text runs out of room, marked or not
        ui.label_marked(Id::new("t"), text, base, &ranges, hit);
        SCRATCH.with(|s| *s.borrow_mut() = (ranges, scratch));
    });
}

thread_local! {
    static SCRATCH: std::cell::RefCell<(Vec<std::ops::Range<usize>>, search::Scratch)> =
        const { std::cell::RefCell::new((Vec::new(), search::Scratch::new())) };
}

fn row(
    ui: &mut Ui,
    styles: &Styles,
    palette: &Palette,
    at: usize,
    item: &Item,
    inner: f32,
) -> bool {
    let selected = palette.selected() == Some(at);
    // the row the keyboard is on: fill_2; a pointer over a row is the
    // toolkit's fill_1
    let style = Popup::PALETTE.row(selected).gap(space::S12);
    let hit = hit_style(styles.ui_strong);
    let detail = (inner * 0.28).floor();
    let query = palette.parsed();
    ui.clickable(
        Id::new("row").with(item.target.id()),
        Role::Button,
        &item.label,
        &style,
        |ui, _| {
            let kind = Style::row().size(Sizing::Fixed(KIND), Sizing::FIT);
            ui.container(Id::new("kind"), &kind, |ui| {
                ui.label(Id::new("l"), item.kind, &styles.caption, false);
            });
            marked(
                ui,
                Id::new("label"),
                &item.label,
                (query, true),
                &styles.ui,
                &hit,
                Sizing::GROW,
            );
            let small = styles.label.with_paint(Paint::indexed(role::TEXT_3));
            let hit_small = hit_style(TextStyle {
                font: styles.fonts.bold,
                ..styles.label
            });
            // an action's detail is its key: a column that is never marked
            marked(
                ui,
                Id::new("detail"),
                &item.detail,
                (query, !item.is_action()),
                &small,
                &hit_small,
                Sizing::Fixed(detail),
            );
        },
    )
    .clicked()
}

fn scope_bar(ui: &mut Ui, styles: &Styles, palette: &Palette) -> Option<Scope> {
    let mut chosen = None;
    // segmented ghost buttons: the first label on the rows' text edge
    let bar = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: 0.0,
            top: space::S4,
            right: 0.0,
            bottom: space::S4,
        })
        .gap(space::S4);
    ui.container(Id::new("scopes"), &bar, |ui| {
        for (index, scope) in Scope::ALL.into_iter().enumerate() {
            let active = palette.scope() == scope;
            let spec = Button::new(Kind::Ghost, scope.name()).chrome().on(active);
            if button(ui, styles, None, Id::new("scope").with(index as u64), spec) {
                chosen = Some(scope);
            }
        }
    });
    chosen
}

/// Declares the palette for one frame and says what the reader did.
pub fn declare(ui: &mut Ui, styles: &Styles, palette: &mut Palette) -> Out {
    declare_with_directory(ui, styles, palette, None)
}

// the panels of one frame, in order
#[allow(clippy::too_many_lines)]
pub(crate) fn declare_with_directory(
    ui: &mut Ui,
    styles: &Styles,
    palette: &mut Palette,
    directory: Option<&DirectorySnap>,
) -> Out {
    let mut out = Out::default();
    let window = (ui.input().size.w, ui.input().size.h);
    let width = (window.0 - 2.0 * space::S16).clamp(0.0, WIDTH);
    // the modal's root is the window itself, with no padding of its own:
    // padding would inset the scrim, which a child places inside it
    let root = Style::column().size(Sizing::Fixed(window.0), Sizing::Fixed(window.1));
    let covering = root
        .padding(Edges {
            left: space::S16,
            top: TOP,
            right: space::S16,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center);
    let modal = Id::new("palette");
    ui.modal(
        modal,
        Anchor::Window {
            x: Align::Start,
            y: Align::Start,
            offset: Point::default(),
        },
        &root,
        |ui| {
            // a click outside closes the panel without tinting the window
            let panel = Popup::PALETTE
                .panel()
                .size(Sizing::Fixed(width), Sizing::FIT);
            let shown = popup::backdrop(ui, "Close palette", &covering, "Palette", &panel, |ui| {
                panel_body(ui, styles, palette, directory, (window, width), &mut out);
            });
            out.close |= shown.scrim.clicked();
        },
    );
    out.close |= ui.dismissed(modal);
    out
}

/// A match: `base` (a role at 600) in the text ink.
fn hit_style(base: TextStyle) -> TextStyle {
    base.with_paint(Paint::indexed(role::TEXT))
}

#[allow(clippy::too_many_lines)]
fn panel_body(
    ui: &mut Ui,
    styles: &Styles,
    palette: &mut Palette,
    directory: Option<&DirectorySnap>,
    (window, width): ((f32, f32), f32),
    out: &mut Out,
) {
    let popup = Popup::PALETTE;
    // the field: a control tall, the field's edges and no fill of its own,
    // its text on the rows' text edge
    let outer = Style::row().size(Sizing::GROW, Sizing::FIT);
    let mut field_style = TextFieldStyle::from_theme(ui.theme()).single_line();
    field_style.wants_tabs = true;
    field_style.submit = ev_ui::Submit::Never;
    field_style.radius = popup.row_radius();
    field_style.padding = Edges::xy(
        popup.inset - controls::EDGE,
        (height::CONTROL - styles.ui.line_height) / 2.0 - controls::EDGE,
    );
    field_style.fill = None;
    controls::field_edge(&mut field_style);
    field_style.text = styles.ui;
    field_style.caret = Paint::indexed(role::TEXT);
    field_style.placeholder = styles.ui.with_paint(Paint::indexed(role::TEXT_2));
    let mut keys = Keys::default();
    ui.container(Id::new("query-box"), &outer, |ui| {
        let field_id = ui.scoped(Id::new("query"));
        keys = take_keys(ui, field_id);
        if std::mem::take(&mut palette.focus) {
            ui.focus(Id::new("query"));
        }
        let field = ui.text_field(
            Id::new("query"),
            &mut palette.query,
            "Search names and context; action: or file: to narrow",
            &field_style,
        );
        if field.changed {
            let text = palette.query.text().to_owned();
            palette.filter(&text);
            out.changed = true;
        }
    });
    if let Some(index) = keys.scope {
        palette.choose_scope(Scope::ALL[index]);
        out.changed = true;
    }
    if let Some(scope) = scope_bar(ui, styles, palette) {
        palette.choose_scope(scope);
        out.changed = true;
    }
    // a prefix edit or scope switch can enable sessions in the same
    // frame as Enter. start their first build before accepting a row.
    if let Some(snap) = directory {
        palette.sync_sessions(snap);
    }
    if keys.moved != 0 {
        palette.move_by(keys.moved);
    }
    if keys.wheel != 0 {
        palette.scroll_by(keys.wheel);
    }
    if keys.enter || palette.take_queued_enter() {
        out.run = palette.enter();
    }
    // the count line
    palette.footer_line();
    let line = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(popup.inset, 0.0));
    ui.container(Id::new("count"), &line, |ui| {
        ui.label_truncated(Id::new("l"), palette.count_line(), &styles.caption);
    });
    popup.rule(ui, Id::new("count-rule"));
    // the rows
    let inner = width - 2.0 * (popup.padding + popup.inset);
    let list = Style::column()
        .size(
            Sizing::GROW,
            Sizing::Fixed(
                ROW_HEIGHT * f32::from(u16::try_from(palette.len().clamp(1, SHOWN)).unwrap_or(10)),
            ),
        )
        .padding(Edges::xy(0.0, 0.0))
        .clip();
    let mut clicked = None;
    let (top, len) = (palette.top(), palette.len());
    ui.container(Id::new("rows"), &list, |ui| {
        for at in top..len.min(top + SHOWN) {
            let Some(item) = palette.row(at) else {
                continue;
            };
            if row(ui, styles, palette, at, item, inner) {
                clicked = Some(item.target.clone());
            }
        }
    });
    if let Some(target) = clicked {
        out.run = palette.pick(&target);
    }
    // the note, when the list is empty or Enter is disarmed
    if palette.is_empty() || palette.disarmed() {
        let pad = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(popup.inset, space::S8));
        ui.container(Id::new("note-box"), &pad, |ui| {
            ui.label(Id::new("note"), palette.note(), &styles.label, true);
        });
    }
    // the details of the selected row
    if window.1 - space::S48 >= DETAILS_FROM
        && let Some(item) = palette.selected().and_then(|at| palette.row(at))
    {
        popup.rule(ui, Id::new("details-rule"));
        let details = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(popup.inset, space::S4))
            .gap(space::S2);
        let (label, context) = (item.label.as_str(), item.context.as_str());
        let query = palette.parsed();
        let accent = hit_style(styles.ui_strong);
        let lines = hit_style(TextStyle {
            font: styles.fonts.bold,
            ..styles.label
        });
        ui.container(Id::new("details"), &details, |ui| {
            marked(
                ui,
                Id::new("d-label"),
                label,
                (query, true),
                &styles.ui,
                &accent,
                Sizing::GROW,
            );
            for (n, line) in context.lines().take(5).enumerate() {
                marked(
                    ui,
                    Id::new("d-line").with(n as u64),
                    line,
                    (query, !item.is_action()),
                    &styles.label,
                    &lines,
                    Sizing::GROW,
                );
            }
            ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(space::S4));
            ui.label_truncated(Id::new("d-hint"), &palette.footer.1, &styles.caption);
        });
    }
}
