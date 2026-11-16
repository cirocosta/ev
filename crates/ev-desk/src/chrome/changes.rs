//! The Changes view's page: the file list and the picked file's diff.
//!
//! Wide (a content area of at least [`WIDE`]): the list in a column of
//! [`LIST_WIDTH`] at the left, a hairline, and the diff filling the rest.
//! Narrow: the list alone; a picked file shows its diff in the list's
//! place under a back row ("‹ N files"). Both sit on the page background.
//! The list's text starts at the chrome inset; the diff's 24 in from the
//! hairline and 24 before the right edge; the back row's words start on
//! the diff's edge too.
//!
//! Keys, where the view has the keyboard: `j` and `k` or the arrows move
//! the pick, Enter switches Net and Steps, Esc goes back to the list from
//! a narrow diff, else to the conversation.

use std::sync::Arc;

use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState, Modifiers};
use ev_live::RowId;
use ev_ui::{Align, Edges, Id, Sizing, Style, Truncate, Ui};

use super::controls::{Button, Kind, button};
use crate::changes::{ChangesView, DIFF_EDGE, Fetch, LIST_WIDTH, Mode, WIDE};
use crate::feed::hit::Hit;
use crate::icons::Mark;
use crate::theme::{Styles, Type, height, radius, role, space};

/// What the reader did in the page this frame.
#[derive(Default)]
pub struct Out {
    /// Show this row of the owner's feed ("Show in transcript").
    pub jump: Option<RowId>,
    /// Open this file in a file tab ("Edit"): the session and the path.
    pub edit: Option<(ev_live::SessionKey, String)>,
    /// Go back to the conversation (Esc).
    pub leave: bool,
    /// The first mark the page declared and the node that clips them.
    pub marks: Option<(usize, Id)>,
}

/// The keys of the view, from the node that has the keyboard.
#[derive(Default)]
struct Keys {
    step: isize,
    switch: bool,
    escape: bool,
}

/// Gives the keyboard to the surface `id` when `grab`, and applies the
/// keys it got: the pick moves, Enter switches, Esc goes back to the list
/// from a narrow diff (`narrow`), else to the conversation. Call it where
/// the surface is declared: a container scopes the ids in it.
fn take_keys(
    ui: &mut Ui,
    id: &str,
    grab: bool,
    view: &mut ChangesView,
    narrow: bool,
    out: &mut Out,
) {
    if grab {
        ui.focus(Id::new(id));
    }
    let node = ui.scoped(Id::new(id));
    let pressed = keys(ui, node);
    if pressed.step != 0 {
        view.step(pressed.step, ui);
    }
    if pressed.switch {
        switch(view, ui);
    }
    if pressed.escape {
        if narrow {
            view.detail = false;
            view.grab = true;
            ui.request_frame();
        } else {
            out.leave = true;
        }
    }
}

/// Net to Steps, or back.
fn switch(view: &mut ChangesView, ui: &mut Ui) {
    let mode = match view.mode {
        Mode::Net => Mode::Steps,
        Mode::Steps => Mode::Net,
    };
    view.switch(mode, ui);
}

fn keys(ui: &Ui, node: Id) -> Keys {
    let mut keys = Keys::default();
    for e in ui
        .events()
        .filter(|e| e.target == Some(node) && !e.consumed())
    {
        let Event::Key(k) = &e.event else { continue };
        if k.state != KeyState::Down || k.modifiers != Modifiers::NONE {
            continue;
        }
        match k.key {
            Key::Down | Key::Char { base: 'j', .. } => keys.step += 1,
            Key::Up | Key::Char { base: 'k', .. } => keys.step -= 1,
            Key::Enter => keys.switch = true,
            Key::Escape => keys.escape = true,
            _ => continue,
        }
        e.consume();
    }
    keys
}

/// A role's text style in palette slot `slot`, regular weight.
fn style(kind: Type, slot: u8, styles: &Styles) -> TextStyle {
    TextStyle {
        font: styles.fonts.regular,
        size: kind.size,
        line_height: kind.line,
        paint: ev_draw::color::Paint::indexed(slot),
        ..styles.row_title
    }
}

/// Declares the page of `view`, `width` wide; `grab` gives it the
/// keyboard.
pub fn show(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    view: &mut ChangesView,
    width: f32,
    grab: bool,
) -> Out {
    let mut out = Out {
        marks: Some((marks.len(), ui.scoped(Id::new("changes-page")))),
        ..Out::default()
    };
    let wide = width >= WIDE;
    if wide {
        view.detail = false;
    }
    let narrow_diff = !wide && view.detail && view.cursor.is_some();
    let page = Style::row().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("changes-page"), &page, |ui| {
        let snap = view.snapshot().clone();
        if snap.ready && snap.files.is_empty() {
            // nothing changed: one calm line where the list would be
            let column = Style::column()
                .size(
                    if wide {
                        Sizing::Fixed(LIST_WIDTH)
                    } else {
                        Sizing::GROW
                    },
                    Sizing::GROW,
                )
                .align(Align::Center, Align::Center);
            ui.container(Id::new("changes-empty"), &column, |ui| {
                ui.label(
                    Id::new("changes-none"),
                    "No changes yet",
                    &style(Type::UI, role::TEXT_3, styles),
                    false,
                );
            });
            return;
        }
        if wide || !narrow_diff {
            let column = Style::column().size(
                if wide {
                    Sizing::Fixed(LIST_WIDTH)
                } else {
                    Sizing::GROW
                },
                Sizing::GROW,
            );
            ui.container(Id::new("changes-files"), &column, |ui| {
                // a little room above the first header
                ui.spacer(Sizing::GROW, Sizing::Fixed(space::S8));
                take_keys(ui, "changes-list", grab, view, false, &mut out);
                let response = view.list.declare(ui);
                // Return on the focused list is a click with no pointer: in
                // a narrow window it opens the picked file, else switches
                if response.response.clicked() && response.click.is_none() {
                    if wide {
                        switch(view, ui);
                    } else if view.cursor.is_some() {
                        view.detail = true;
                        view.grab = true;
                        ui.request_frame();
                    }
                }
                if let Some(click) = response.click
                    && let Some(ev_live::changes::ListRow::File(at)) =
                        snap.rows.get(click.hit.index).copied()
                {
                    view.pick(at as usize, ui);
                    if !wide {
                        view.detail = true;
                        view.grab = true;
                    }
                }
            });
        }
        if wide {
            let line = Style::column()
                .size(Sizing::Fixed(1.0), Sizing::GROW)
                .fill(ev_draw::color::Paint::indexed(role::LINE));
            ui.container(Id::new("changes-hairline"), &line, |_| {});
        }
        if wide || narrow_diff {
            diff_column(ui, styles, marks, view, (narrow_diff, grab), &mut out);
        }
    });
    out
}

/// The picked file's header, what is known of its diff, and the diff.
#[allow(clippy::too_many_lines)] // one declaration of the pane, top to bottom
fn diff_column(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    view: &mut ChangesView,
    (narrow, grab): (bool, bool),
    out: &mut Out,
) {
    let column = Style::column().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("changes-pane"), &column, |ui| {
        let edge = Edges {
            left: DIFF_EDGE,
            right: DIFF_EDGE,
            top: 0.0,
            bottom: 0.0,
        };
        if narrow {
            let row = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
                .padding(Edges {
                    // the Ghost button bleeds its padding: its words start
                    // on the path's edge below
                    left: DIFF_EDGE - space::S12,
                    ..edge
                })
                .align(Align::Start, Align::Center);
            ui.spacer(Sizing::GROW, Sizing::Fixed(space::S8));
            let back = view.back_label();
            ui.container(Id::new("changes-back"), &row, |ui| {
                if button(
                    ui,
                    styles,
                    Some(&mut *marks),
                    Id::new("back"),
                    Button::new(Kind::Ghost, &back),
                ) {
                    view.detail = false;
                    view.grab = true;
                }
            });
        }
        let Some(file) = view.picked().cloned() else {
            return;
        };
        ui.spacer(Sizing::GROW, Sizing::Fixed(space::S16));
        let head = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
            .padding(edge)
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        // a narrow pane puts the controls on a row of their own, the first
        // one's words on the text edge
        let controls = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
            .padding(Edges {
                left: DIFF_EDGE - space::S12,
                ..edge
            })
            .gap(space::S8)
            .align(Align::Start, Align::Center);
        let mut buttons = |ui: &mut Ui, view: &mut ChangesView| {
            segments(ui, styles, view);
            if button(
                ui,
                styles,
                Some(&mut *marks),
                Id::new("show-in-transcript"),
                Button::new(Kind::Ghost, "Show in transcript"),
            ) {
                out.jump = jump_target(view);
            }
            if button(
                ui,
                styles,
                Some(&mut *marks),
                Id::new("edit"),
                Button::new(Kind::Ghost, "Edit"),
            ) {
                out.edit = edit_target(view);
            }
        };
        ui.container(Id::new("changes-head"), &head, |ui| {
            let path = Style::row()
                .size(Sizing::grow_between(0.0, f32::INFINITY), Sizing::FIT)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("changes-path"), &path, |ui| {
                let dir = &file.short()[..file.short().len() - file.name().len()];
                if !dir.is_empty() {
                    ui.label_truncating(
                        Id::new("dir"),
                        dir,
                        &style(Type::UI, role::TEXT_3, styles),
                        Truncate::Middle,
                    );
                }
                ui.label_truncating(
                    Id::new("name"),
                    file.name(),
                    &style(Type::UI, role::TEXT, styles),
                    Truncate::End,
                );
            });
            if !narrow {
                buttons(ui, view);
            }
        });
        if narrow {
            ui.spacer(Sizing::GROW, Sizing::Fixed(space::S4));
            ui.container(Id::new("changes-controls"), &controls, |ui| {
                buttons(ui, view);
            });
        }
        ui.spacer(Sizing::GROW, Sizing::Fixed(space::S8));
        // the diff's first row has 8 above it: 16 from the header in all
        status(ui, styles, marks, view);
        take_keys(ui, "changes-diff", grab && narrow, view, narrow, out);
        let response = view.diff.view.declare(ui);
        if response.response.clicked() && response.click.is_none() {
            switch(view, ui);
        }
        if let Some(click) = response.click
            && let Some(hit) = click.hit.hit.and_then(Hit::decode)
        {
            let index = click.hit.index;
            match hit {
                Hit::ShowMore => {
                    let head = view.diff.head_of_chunks(index);
                    view.diff.toggle(head);
                    ui.request_frame();
                }
                Hit::Fold => {
                    view.diff.toggle(index);
                    ui.request_frame();
                }
                _ => {}
            }
        }
    });
}

/// "Net | Steps": two segments of one Ghost control, the one shown filled.
fn segments(ui: &mut Ui, styles: &Styles, view: &mut ChangesView) {
    let group = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
        .gap(space::S2)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("net-steps"), &group, |ui| {
        for (mode, label) in [(Mode::Net, "Net"), (Mode::Steps, "Steps")] {
            let on = view.mode == mode;
            let node = ui.scoped(Id::new(label));
            let hovered = ui.hovered() == Some(node);
            let mut look = Style::row()
                .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
                .padding(Edges::xy(space::S12, 0.0))
                .radius(radius::CONTROL)
                .align(Align::Center, Align::Center);
            if on {
                look = look.fill(ev_draw::color::Paint::indexed(role::FILL_2));
            } else if hovered {
                look = look.fill(ev_draw::color::Paint::indexed(role::FILL_1));
            }
            let text = style(Type::UI, if on { role::TEXT } else { role::TEXT_2 }, styles);
            let clicked = ui
                .control(
                    Id::new(label),
                    ev_ui::Role::Button,
                    label,
                    &look,
                    |ui, _| {
                        ui.label(Id::new("l"), label, &text, false);
                    },
                )
                .clicked();
            if clicked {
                view.switch(mode, ui);
            }
        }
    });
}

/// What is known of the picked file's diff besides its rows: a note of
/// the server's, that it is being asked, or why it is not there with
/// Retry.
fn status(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, view: &mut ChangesView) {
    let line = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            left: DIFF_EDGE,
            right: DIFF_EDGE,
            top: space::S8,
            bottom: space::S8,
        })
        .gap(space::S8)
        .align(Align::Start, Align::Start);
    let quiet = style(Type::UI, role::TEXT_3, styles);
    // shared or static words: a steady frame makes no text
    let failed: Option<Arc<str>> = match view.mode {
        Mode::Net => match &view.net {
            Fetch::Failed(_, why) => Some(Arc::clone(why)),
            _ => None,
        },
        Mode::Steps => match &view.steps {
            Fetch::Failed(_, why) => Some(Arc::clone(why)),
            _ => None,
        },
    };
    let note: Option<Words> = match view.mode {
        Mode::Net => match (&view.net, view.net.shown()) {
            (Fetch::Asking(_, None), _) => Some(Words::Static("Asking the server")),
            (_, Some(net)) if !net.listed => {
                Some(Words::Static("The server does not list this file"))
            }
            (_, Some(net)) if net.rows.is_empty() && net.note.is_empty() => {
                Some(Words::Static("No net change"))
            }
            (_, Some(net)) if !net.note.is_empty() => Some(Words::Shared(Arc::clone(&net.note))),
            _ => None,
        },
        Mode::Steps => match &view.steps {
            Fetch::Asking(_, None) => Some(Words::Static("Reading the steps")),
            _ => None,
        },
    };
    if failed.is_none() && note.is_none() {
        return;
    }
    ui.container(Id::new("changes-status"), &line, |ui| {
        if let Some(note) = &note {
            ui.label(Id::new("note"), note.text(), &quiet, true);
        }
        if let Some(why) = &failed {
            ui.label(
                Id::new("why"),
                why,
                &style(Type::UI, role::TEXT_2, styles),
                true,
            );
            if button(
                ui,
                styles,
                Some(marks),
                Id::new("retry"),
                Button::new(Kind::Secondary, "Retry"),
            ) {
                view.retry();
                ui.request_frame();
            }
        }
    });
}

/// Words the pane says: fixed, or shared with an answer.
enum Words {
    Static(&'static str),
    Shared(Arc<str>),
}

impl Words {
    fn text(&self) -> &str {
        match self {
            Words::Static(text) => text,
            Words::Shared(text) => text,
        }
    }
}

/// Where "Show in transcript" goes: the call of the file's latest edit in
/// the session's feed, or the subagent call that started the child that
/// made it.
fn jump_target(view: &ChangesView) -> Option<RowId> {
    let snap = view.snapshot();
    let file = view.picked()?;
    let step = snap.steps_of(file).last()?;
    let source = snap.sources.get(step.source as usize)?;
    match source.call {
        Some(call) => Some(call),
        None => step.edit.row,
    }
}

/// What "Edit" opens: the file, by the session whose server changed it.
fn edit_target(view: &ChangesView) -> Option<(ev_live::SessionKey, String)> {
    let snap = view.snapshot();
    let file = view.picked()?;
    let source = snap
        .sources_of(file)
        .first()
        .and_then(|s| snap.sources.get(*s as usize))?;
    let path = if file.short_at > 0 {
        file.short().to_owned()
    } else {
        file.path.to_string()
    };
    Some((source.key.clone(), path))
}
