//! The palette as a modal layer: the panel the old viewer draws (700
//! points wide at most, 24 below the top, rounded 12 on the raised fill),
//! its query field, scope bar, count line, ten rows of 36 points, the
//! note and the details of the selected row.
//!
//! The modal blocks the window below it and keeps Tab inside. The query
//! field keeps the keyboard; Up, Down, Tab, Enter and Ctrl-1 to Ctrl-6 are
//! taken here before the field sees them, and Escape comes from the
//! modal as `dismissed`.

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState, ScrollPhase};
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, TextFieldStyle, Ui};

use super::search::{self, Query};
use super::{Item, Palette, ROW_HEIGHT, SHOWN, Scope, Target};
use crate::theme::Styles;

/// The panel's widest.
const WIDTH: f32 = 700.0;
/// The window's room above the panel.
const TOP: f32 = 24.0;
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

/// A row of `text` with the matches in the accent and bold, in a box of
/// `width` that clips what does not fit.
fn marked(
    ui: &mut Ui,
    id: Id,
    text: &str,
    query: &Query,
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
        search::highlights_into(text, query, &mut ranges, &mut scratch);
        if ranges.is_empty() {
            SCRATCH.with(|s| *s.borrow_mut() = (ranges, scratch));
            ui.label_truncated(Id::new("t"), text, base);
            return;
        }
        let mut at = 0;
        let mut n = 0u64;
        for range in &ranges {
            if range.start > at {
                ui.label(Id::new("s").with(n), &text[at..range.start], base, false);
                n += 1;
            }
            ui.label(
                Id::new("s").with(n),
                &text[range.start..range.end],
                hit,
                false,
            );
            n += 1;
            at = range.end;
        }
        if at < text.len() {
            ui.label(Id::new("s").with(n), &text[at..], base, false);
        }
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
    let t = ui.theme();
    let hover = t.hover;
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(ROW_HEIGHT))
        .padding(Edges::xy(12.0, 0.0))
        .gap(12.0)
        .radius(6.0)
        .align(Align::Start, Align::Center);
    if selected {
        style = style.fill(hover);
    }
    let hit = TextStyle {
        paint: Paint::indexed(ev_ui::slot::ACCENT),
        ..styles.bold
    };
    let detail = (inner * 0.28).floor();
    let query = palette.parsed();
    ui.clickable(
        Id::new("row").with(item.target.id()),
        Role::Button,
        &item.label,
        &style,
        |ui, _| {
            let kind = Style::row().size(Sizing::Fixed(64.0), Sizing::FIT);
            ui.container(Id::new("kind"), &kind, |ui| {
                ui.label(Id::new("l"), item.kind, &styles.faint, false);
            });
            marked(
                ui,
                Id::new("label"),
                &item.label,
                query,
                &styles.body,
                &hit,
                Sizing::GROW,
            );
            let small = TextStyle {
                paint: styles.small.paint,
                ..styles.small
            };
            let hit_small = TextStyle { ..hit };
            marked(
                ui,
                Id::new("detail"),
                &item.detail,
                query,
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
    let bar = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: 12.0,
            top: 0.0,
            right: 12.0,
            bottom: 8.0,
        })
        .gap(4.0);
    let hover = ui.theme().hover;
    ui.container(Id::new("scopes"), &bar, |ui| {
        for (index, scope) in Scope::ALL.into_iter().enumerate() {
            let active = palette.scope() == scope;
            let mut style = Style::row()
                .padding(Edges::xy(8.0, 4.0))
                .radius(6.0)
                .align(Align::Center, Align::Center);
            if active {
                style = style.fill(hover);
            }
            let text = if active { scope.marked() } else { scope.name() };
            let ink = if active { &styles.bold } else { &styles.small };
            let r = ui.clickable(
                Id::new("scope").with(index as u64),
                Role::Button,
                scope.name(),
                &style,
                |ui, _| ui.label(Id::new("l"), text, ink, false),
            );
            if r.clicked() {
                chosen = Some(scope);
            }
        }
    });
    chosen
}

/// Declares the palette for one frame and says what the reader did.
// the panels of one frame, in order
#[allow(clippy::too_many_lines)]
pub fn declare(ui: &mut Ui, styles: &Styles, palette: &mut Palette) -> Out {
    let mut out = Out::default();
    let window = (ui.input().size.w, ui.input().size.h);
    let t = ui.theme();
    let (raised, border, background) = (t.raised, t.border, t.background);
    let width = (window.0 - 32.0).clamp(0.0, WIDTH);
    // the modal's root is the window itself, with no padding of its own:
    // padding would inset the scrim, which a child places inside it
    let root = Style::column().size(Sizing::Fixed(window.0), Sizing::Fixed(window.1));
    let covering = root
        .padding(Edges {
            left: 16.0,
            top: TOP,
            right: 16.0,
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
            // a click outside the panel closes it
            let scrim = ui.clickable(
                Id::new("scrim"),
                Role::Button,
                "Close palette",
                &covering,
                |ui, _| {
                    let panel = Style::column()
                        .size(Sizing::Fixed(width), Sizing::FIT)
                        .fill(raised)
                        .border(1.0, border)
                        .radius(12.0);
                    // the panel absorbs its own clicks
                    ui.clickable(Id::new("panel"), Role::Group, "Palette", &panel, |ui, _| {
                        panel_body(ui, styles, palette, (window, width, background), &mut out);
                    });
                },
            );
            out.close |= scrim.clicked();
        },
    );
    out.close |= ui.dismissed(modal);
    out
}

fn hit_style(styles: &Styles) -> TextStyle {
    TextStyle {
        paint: Paint::indexed(ev_ui::slot::ACCENT),
        ..styles.bold
    }
}

#[allow(clippy::too_many_lines)]
fn panel_body(
    ui: &mut Ui,
    styles: &Styles,
    palette: &mut Palette,
    (window, width, background): ((f32, f32), f32, Paint),
    out: &mut Out,
) {
    let t = ui.theme();
    let muted = Paint::Indexed {
        index: ev_draw::color::PaletteIndex(ev_ui::slot::TEXT_DIM),
        alpha: 77,
    };
    // the field
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(16.0, 12.0));
    let mut field_style = TextFieldStyle::from_theme(t).single_line();
    field_style.wants_tabs = true;
    field_style.submit = ev_ui::Submit::Never;
    field_style.radius = 8.0;
    field_style.padding = Edges::xy(12.0, 8.0);
    field_style.fill = Some(background);
    field_style.border = Some((1.0, muted));
    field_style.focus_border = Some((1.0, muted));
    field_style.caret = t.accent;
    field_style.placeholder = TextStyle {
        paint: Paint::indexed(ev_ui::slot::TEXT_DIM),
        ..t.body
    };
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
    if keys.moved != 0 {
        palette.move_by(keys.moved);
    }
    if keys.wheel != 0 {
        palette.scroll_by(keys.wheel);
    }
    if keys.enter || palette.take_queued_enter() {
        out.run = palette.enter();
    }
    if let Some(scope) = scope_bar(ui, styles, palette) {
        palette.choose_scope(scope);
        out.changed = true;
    }
    // the count line
    palette.count_line();
    palette.footer_line();
    let line = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(16.0, 4.0));
    let rule = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .border(1.0, ui.theme().border);
    ui.container(Id::new("count-box"), &rule, |ui| {
        ui.container(Id::new("count"), &line, |ui| {
            ui.label_truncated(Id::new("l"), &palette.count.1, &styles.faint);
        });
    });
    // the rows
    let inner = width - 24.0;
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
            .padding(Edges::xy(16.0, 8.0));
        ui.container(Id::new("note-box"), &pad, |ui| {
            ui.label(Id::new("note"), palette.note(), &styles.small, true);
        });
    }
    // the details of the selected row
    if window.1 - 48.0 >= DETAILS_FROM
        && let Some(item) = palette.selected().and_then(|at| palette.row(at))
    {
        let details = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .border(1.0, ui.theme().border)
            .padding(Edges::xy(16.0, 8.0));
        let (label, context) = (item.label.as_str(), item.context.as_str());
        let query = palette.parsed();
        let accent = hit_style(styles);
        ui.container(Id::new("details"), &details, |ui| {
            marked(
                ui,
                Id::new("d-label"),
                label,
                query,
                &styles.body,
                &accent,
                Sizing::GROW,
            );
            for (n, line) in context.lines().take(5).enumerate() {
                marked(
                    ui,
                    Id::new("d-line").with(n as u64),
                    line,
                    query,
                    &styles.small,
                    &accent,
                    Sizing::GROW,
                );
            }
            ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(8.0));
            ui.label_truncated(Id::new("d-hint"), &palette.footer.1, &styles.faint);
        });
    }
}
