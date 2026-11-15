//! The status bar at the bottom: a dot and a name for each machine, the
//! total of sessions, and, when `EV_VIEW_TRACE` is set, the frame
//! counters.
//!
//! The totals and the trace line come as text the application formats
//! when the number changes, so a steady frame declares the same strings
//! and shapes nothing.

use ev_draw::color::Paint;
use ev_live::{MachineSnap, MachineStatus};
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};

use crate::theme::{size, slots};

/// The text of the bar besides the machines.
pub struct StatusText<'a> {
    /// The total of sessions, as `5,000 sessions`.
    pub total: &'a str,
    /// The frame counters, when tracing.
    pub trace: Option<&'a str>,
    /// What a click could not do, for a few seconds.
    pub notice: Option<&'a str>,
}

/// Declares the bar.
pub fn status_bar(ui: &mut Ui, machines: &[MachineSnap], text: &StatusText) {
    let t = ui.theme();
    let (surface, caption) = (t.surface, t.caption);
    let style = Style::row()
        .layer()
        .size(Sizing::GROW, Sizing::Fixed(size::STATUS))
        .fill(surface)
        .padding(Edges::xy(12.0, 0.0))
        .gap(14.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("status"), &style, |ui| {
        for (at, machine) in machines.iter().enumerate() {
            let slot = match machine.status {
                MachineStatus::Connected => slots::RUNNING,
                MachineStatus::Lost(_) => slots::FAILED,
            };
            let entry = Style::row().gap(6.0).align(Align::Start, Align::Center);
            ui.container(Id::new("machine").with(at as u64), &entry, |ui| {
                let dot = Style::row()
                    .size(Sizing::Fixed(7.0), Sizing::Fixed(7.0))
                    .fill(Paint::indexed(slot))
                    .radius(3.5);
                ui.container(Id::new("dot"), &dot, |_| {});
                ui.label(Id::new("name"), &machine.name, &caption, false);
            });
        }
        ui.label(Id::new("total"), text.total, &caption, false);
        if let Some(notice) = text.notice {
            let waiting = ev_draw::text::TextStyle {
                paint: Paint::indexed(slots::WAITING),
                ..caption
            };
            ui.label(Id::new("notice"), notice, &waiting, false);
        }
        ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
        if let Some(trace) = text.trace {
            ui.label(Id::new("trace"), trace, &caption, false);
        }
    });
}
