//! The footer wraps its pickers before its action buttons lose room.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};

use super::{Action, Composer, Outcome, View, clear_hint, pencil, send, stop};
use crate::chrome::{metrics, picker};
use crate::icons::Mark;
use crate::theme::{Styles, space};

#[derive(Default)]
struct Fit {
    labels: [String; 3],
    mode: Option<&'static str>,
    stop: Option<&'static str>,
    send: &'static str,
    styles: Option<[TextStyle; 3]>,
    window: u32,
    required: Option<f32>,
}

impl Fit {
    fn refresh(
        &mut self,
        labels: [&str; 3],
        mode: Option<&'static str>,
        stop: Option<&'static str>,
        send: &'static str,
        styles: [TextStyle; 3],
    ) -> bool {
        let changed = self.labels.iter().zip(labels).any(|(old, new)| old != new)
            || self.mode != mode
            || self.stop != stop
            || self.send != send
            || self.styles != Some(styles);
        if changed {
            for (old, new) in self.labels.iter_mut().zip(labels) {
                new.clone_into(old);
            }
            self.mode = mode;
            self.stop = stop;
            self.send = send;
            self.styles = Some(styles);
            self.required = None;
        }
        changed
    }
}

/// Side by side or stacked, these groups keep the same parents and ids.
#[allow(clippy::too_many_lines)]
pub(super) fn show(
    ui: &mut Ui,
    styles: &Styles,
    composer: &mut Composer,
    view: &View,
    marks: &mut Vec<Mark>,
    out: &mut Outcome,
) {
    let enabled = (!composer.field.text().trim().is_empty() || !composer.attach.is_empty())
        && !composer.sending();
    let facts = picker::Facts {
        models: composer.models.as_deref(),
        staged: &composer.staged,
        model: &composer.now.0,
        effort: &composer.now.1,
        blocked: &[],
        permission: None,
        below: false,
        disabled: false,
        truncate: true,
    };
    let other = composer.other.is_some();
    let stop_label = view.running.then_some(if composer.stopping.is_some() {
        "Stopping\u{2026}"
    } else if other {
        "Take control and stop"
    } else {
        "Stop"
    });
    let send_label = if other {
        "Take control and send"
    } else {
        "Send"
    };
    let mode = view.mode.typed(composer.field.text()).look();
    let aside = composer
        .slash
        .items
        .as_ref()
        .map_or(composer.control_text.as_str(), |items| {
            items
                .get(composer.slash.at)
                .map_or_else(|| clear_hint(view.keys), |s| s.detail.as_str())
        });
    let mut fit = std::mem::take(ui.state::<Fit>(Id::new("footer-fit")));
    let changed = fit.refresh(
        [facts.model_label(), facts.effort_label(), aside],
        mode.map(|m| m.0),
        stop_label,
        send_label,
        [styles.row_title, styles.row_title_new, ui.theme().caption],
    );
    let window = ui.input().size.w.to_bits();
    let resized = fit.window != window;
    fit.window = window;
    if changed || resized {
        ui.request_frame();
    }
    let room = ui.rect(Id::new("controls")).map(|r| r.w);
    let stacked = changed
        || resized
        || fit
            .required
            .zip(room)
            .is_none_or(|(need, room)| need > room + 0.5);
    let outer = if stacked {
        Style::column()
    } else {
        Style::row()
    };
    let outer = outer
        .size(Sizing::GROW, Sizing::FIT)
        .gap(if stacked {
            metrics::CONTROLS_GAP
        } else {
            metrics::PICKER_GAP
        })
        .padding(Edges {
            left: 0.0,
            top: metrics::CONTROLS_GAP,
            right: 0.0,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center);
    let mut required = None;
    ui.container(Id::new("controls"), &outer, |ui| {
        let pickers = Style::row()
            .size(
                if stacked { Sizing::GROW } else { Sizing::FIT },
                Sizing::FIT,
            )
            .align(Align::Start, Align::Center);
        let mut picker_width = None;
        ui.container(Id::new("pickers"), &pickers, |ui| {
            out.pick = picker::show(
                ui,
                styles,
                &mut composer.open,
                &mut composer.focus_picker,
                &facts,
                marks,
            );
            picker_width = ui
                .intrinsic_width(picker::trigger_id(picker::Which::Model))
                .zip(ui.intrinsic_width(picker::trigger_id(picker::Which::Effort)))
                .map(|(model, effort)| model + effort);
        });
        let actions = Style::row()
            .size(Sizing::GROW, Sizing::fit(metrics::CONTROLS, f32::INFINITY))
            .align(Align::Start, Align::Center);
        ui.container(Id::new("actions"), &actions, |ui| {
            status(ui, mode, aside);
            if pencil(ui, marks) {
                out.canvas = true;
            }
            ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
            if let Some(label) = stop_label {
                if stop(ui, styles, label, composer.stopping.is_none(), marks) {
                    out.action = Some(Action::Stop);
                }
                ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
            }
            if send(ui, styles, send_label, enabled, marks) {
                if other {
                    out.take_control = true;
                } else {
                    out.submitted = Some(false);
                }
            }
        });
        required = picker_width
            .zip(ui.intrinsic_width(Id::new("actions")))
            .map(|(pickers, actions)| pickers + metrics::PICKER_GAP + actions);
    });
    // the previous layout has the current labels only after one frame.
    if !changed && fit.required != required {
        fit.required = required;
        ui.request_frame();
    }
    *ui.state::<Fit>(Id::new("footer-fit")) = fit;
}

fn status(ui: &mut Ui, mode: Option<(&str, u8)>, aside: &str) {
    let caption = ui.theme().caption;
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("status"), &row, |ui| {
        if let Some((words, slot)) = mode {
            ui.label(
                Id::new("mode"),
                words,
                &TextStyle {
                    paint: Paint::indexed(slot),
                    ..caption
                },
                false,
            );
        }
        if !aside.is_empty() {
            if mode.is_some() {
                ui.spacer(Sizing::Fixed(space::S12), Sizing::Fixed(1.0));
            }
            ui.label_truncated(Id::new("aside"), aside, &caption);
        }
    });
}
