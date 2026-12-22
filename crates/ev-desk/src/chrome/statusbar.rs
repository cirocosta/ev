//! Window diagnostics float outside pane layout. Action feedback belongs
//! above the input of its originating resource while that input is visible.

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_live::{MachineSnap, MachineStatus};
use ev_ui::{Align, Anchor, Edges, Id, Sizing, Style, Ui};

use crate::chrome::popup::Popup;
use crate::theme::{Styles, height, icon::DOT, role, size, space};

/// The text of the bar besides the machines.
pub struct StatusText<'a> {
    /// The total of sessions, as `5,000 sessions`.
    pub total: &'a str,
    /// The frame counters, when tracing.
    pub trace: Option<&'a str>,
}

/// Above the navigation area, clear of the input. The decoration lets
/// controls behind it receive pointer input even when tracing is enabled.
pub fn status_bar(ui: &mut Ui, machines: &[MachineSnap], text: &StatusText) {
    let (surface, caption) = (ui.theme().surface, ui.theme().caption);
    let width = (ui.input().size.w - 2.0 * space::S8).clamp(1.0, size::MEASURE);
    let at = Anchor::Point(Point::new((ui.input().size.w - width) * 0.5, height::STRIP));
    let panel = Style::column()
        .size(Sizing::Fixed(width), Sizing::FIT)
        .fill(surface)
        .padding(Edges::xy(space::S8, space::S4));
    ui.floating_decoration(Id::new("status"), at, &panel, |ui| {
        let Some(trace) = text.trace else {
            return;
        };
        let row = Style::row().size(Sizing::GROW, Sizing::FIT).gap(space::S16);
        ui.container(Id::new("machines"), &row, |ui| {
            for (at, machine) in machines.iter().enumerate() {
                let slot = match machine.status {
                    MachineStatus::Connected => role::SUCCESS,
                    MachineStatus::Lost(_) => role::DANGER,
                };
                let entry = Style::row()
                    .gap(space::S8)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("machine").with(at as u64), &entry, |ui| {
                    let dot = Style::row()
                        .size(Sizing::Fixed(DOT), Sizing::Fixed(DOT))
                        .fill(Paint::indexed(slot))
                        .radius(DOT / 2.0);
                    ui.container(Id::new("dot"), &dot, |_| {});
                    ui.label(Id::new("name"), &machine.name, &caption, false);
                });
            }
            ui.label(Id::new("total"), text.total, &caption, false);
        });
        ui.label(Id::new("trace"), trace, &caption, true);
    });
}

/// What a click could not do, for a few seconds, where no page has a place
/// to say it: a card over the foot of the pages, `area` wide. It takes no
/// input, so what is under it still does.
pub fn window_notice(ui: &mut Ui, notice: &str, area: f32, styles: &Styles) {
    let at = Anchor::Inside {
        id: Id::new("main"),
        x: Align::Center,
        y: Align::End,
        offset: Point::new(0.0, -space::S24),
    };
    let widest = (area - 2.0 * space::S24).clamp(1.0, size::MEASURE);
    let card = Popup::MENU
        .panel()
        .size(Sizing::fit(0.0, widest), Sizing::FIT)
        .padding(Edges::xy(space::S12, space::S8));
    ui.floating_decoration(Id::new("window-notice"), at, &card, |ui| {
        ui.label(Id::new("notice"), notice, &styles.label, true);
    });
}

/// Use the conversation's reading measure for a notice, including after
/// the field has been replaced by an answer or closed-session panel.
pub fn composer_notice(ui: &mut Ui, notice: &str, styles: &Styles) {
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Center, Align::Start)
        .padding(Edges::xy(size::INSET, 0.0));
    ui.container(Id::new("action-notice"), &outer, |ui| {
        let scroll = Style::column().size(
            Sizing::grow_between(0.0, size::MEASURE),
            Sizing::fit(0.0, ui.input().size.h * 0.25),
        );
        ui.scroll(Id::new("body"), &scroll, |ui| {
            ui.label(Id::new("notice"), notice, &styles.label, true);
        });
    });
}
