//! The selected line: what it is to the request, then its text.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Sizing, Style, TextFieldStyle, Truncate, Ui};

use super::{EDGE, Out, Page, rows};
use crate::chrome::controls::{Button, Kind, button, segmented};
use crate::chrome::page_shell::typed;
use crate::icons::Mark as IconMark;
use crate::theme::{Styles, Type, height, radius, role, space};

pub fn show(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<IconMark>,
    page: &mut Page,
    cap: Option<f32>,
    out: &mut Out,
) {
    // under the list it is as tall as it needs; beside it, as the pane
    let tall = if cap.is_some() {
        Sizing::FIT
    } else {
        Sizing::GROW
    };
    let column = Style::column().size(Sizing::GROW, tall).padding(Edges {
        left: EDGE,
        right: EDGE,
        top: space::S4,
        bottom: EDGE,
    });
    ui.container(Id::new("transcript-detail"), &column, |ui| {
        let top = Id::new("line-top");
        let above = ui.rect(top).map_or(80.0, |rect| rect.h);
        let fit = Style::column().size(Sizing::GROW, Sizing::FIT);
        ui.container(top, &fit, |ui| {
            head(ui, styles, page);
            let shown = &page.detail;
            if !shown.place.is_empty() {
                let words = typed(styles, Type::UI, role::TEXT);
                ui.label(Id::new("mark"), &shown.place, &words, true);
            }
            let label = typed(styles, Type::LABEL, role::TEXT_2);
            acts(ui, styles, marks, page, &label, out);
        });
        ui.spacer(Sizing::Fixed(0.0), Sizing::Fixed(space::S4));
        // what the pane's padding and the parts above leave of the half
        let room = cap.map(|cap| cap - above - 2.0 * space::S4 - EDGE);
        text(ui, styles, page, room);
    });
}

/// The line's number and kind, and how its text shows.
fn head(ui: &mut Ui, styles: &Styles, page: &mut Page) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("line-head"), &row, |ui| {
        let shown = &page.detail;
        if let Some(mark) = shown.mark {
            rows::glyph(ui, mark);
        }
        let title = typed(styles, Type::UI.weight(500), role::TEXT);
        ui.label(Id::new("line"), &shown.title, &title, false);
        let kind = typed(styles, Type::MONO, role::TEXT_2);
        let room = Style::row().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("kind"), &room, |ui| {
            ui.label_truncating(Id::new("t"), &shown.kind, &kind, Truncate::End);
        });
        let forms = ["Readable", "JSON"];
        let on = usize::from(page.raw);
        if let Some(at) = segmented(ui, styles, Id::new("form"), &forms, on) {
            page.raw = at == 1;
            ui.request_frame();
        }
    });
}

/// When the line was recorded and its size, then what can be done with it.
fn acts(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<IconMark>,
    page: &mut Page,
    label: &TextStyle,
    out: &mut Out,
) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .align(Align::Start, Align::Center);
    ui.container(Id::new("line-acts"), &row, |ui| {
        let shown = &page.detail;
        let facts = Style::row().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("facts"), &facts, |ui| {
            ui.label_truncated(Id::new("t"), &shown.facts, label);
        });
        let mut act = |ui: &mut Ui, id: &'static str, label: &str| {
            let look = Button::new(Kind::Ghost, label);
            button(ui, styles, Some(&mut *marks), Id::new(id), look)
        };
        if page.raw && shown.sealed {
            let words = if page.whole {
                "Hide encrypted text"
            } else {
                "Show encrypted text"
            };
            if act(ui, "sealed", words) {
                page.whole = !page.whole;
                ui.request_frame();
            }
        }
        if shown.told
            && act(ui, "show", "Show in conversation")
            && let Some((picked, ..)) = shown.made
        {
            out.show = Some(picked.0);
        }
        if act(ui, "copy", "Copy")
            && let Some(order) = ui.last_click_order(Id::new("copy"))
        {
            out.copy = Some((shown.text.clone(), order));
        }
    });
}

/// The text, to read, select and copy, as tall as it is or as the pane.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn text(ui: &mut Ui, styles: &Styles, page: &mut Page, cap: Option<f32>) {
    let shown = &mut page.detail;
    let mut style = TextFieldStyle::from_theme(ui.theme());
    style.fill = Some(Paint::indexed(role::FILL_1));
    style.border = None;
    style.radius = radius::BLOCK;
    style.padding = Edges::all(space::S12);
    // no ring around a block that only holds text
    style.focus_border = Some((0.0, Paint::indexed(role::BLUE)));
    let kind = if shown.prose { Type::PROSE } else { Type::MONO };
    style.text = typed(styles, kind, role::TEXT);
    let holder = Id::new("text-room");
    let room = cap.unwrap_or_else(|| ui.rect(holder).map_or(200.0, |rect| rect.h));
    let lines = ((room - 2.0 * space::S12) / style.text.line_height).floor();
    style.max_lines = lines.max(3.0) as u32;
    // the room is from the frame before: a change takes one more
    if std::mem::replace(&mut shown.lines, style.max_lines) != style.max_lines {
        ui.request_frame();
    }
    let tall = if cap.is_some() {
        Sizing::FIT
    } else {
        Sizing::GROW
    };
    let fill = Style::column().size(Sizing::GROW, tall);
    ui.container(holder, &fill, |ui| {
        let r = ui.text_field(Id::new("text"), &mut shown.field, "", &style);
        // the text is for reading and copying: an edit is undone
        if r.changed {
            shown.field.set_text(&shown.text);
        }
    });
}
