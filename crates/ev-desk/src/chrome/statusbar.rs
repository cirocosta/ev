//! Window diagnostics float outside pane layout. Action feedback belongs
//! above the input of its originating resource while that input is visible.

use std::fmt::Write as _;
use std::time::Duration;

use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::frame::Slot;
use ev_draw::geom::Point;
use ev_draw::instance::Instance;
use ev_host::Time;
use ev_live::{MachineSnap, MachineStatus, SessionSnap, Status};
use ev_ui::{Align, Anchor, Edges, Id, PaintCx, Sizing, Style, Ui};

use crate::chrome::{composer, popup::Popup};
use crate::theme::{Styles, bleed, height, icon::DOT, role, size, slots, space};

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

#[derive(Debug, PartialEq, Eq)]
enum Work<'a> {
    Active(&'a str),
    Approval,
    Answer,
}

impl<'a> Work<'a> {
    fn of(snap: &'a SessionSnap) -> Option<Self> {
        if snap.status != Status::Live || snap.closed {
            return None;
        }
        if snap.approval.is_some() {
            return Some(Self::Approval);
        }
        if snap.question.is_some() {
            return Some(Self::Answer);
        }
        if !snap.running || snap.streaming {
            return None;
        }
        Some(Self::Active(if snap.human_shell_running {
            "Running shell command"
        } else {
            match snap.activity.lines().next().unwrap_or_default().trim() {
                "" => "Working",
                "thinking" => "Thinking",
                detail => detail,
            }
        }))
    }

    fn words(self, scratch: &'a mut String) -> &'a str {
        let detail = match self {
            Self::Active(detail) => detail,
            Self::Approval => return "Waiting for approval",
            Self::Answer => return "Waiting for an answer",
        };
        // Match iOS: change the first letter, not the spelling of a tool or model.
        if let Some(first) = detail.chars().next().filter(|c| c.is_lowercase()) {
            scratch.clear();
            scratch.extend(first.to_uppercase());
            scratch.push_str(&detail[first.len_utf8()..]);
            scratch
        } else {
            detail
        }
    }

    fn moves(
        &self,
        active_window: bool,
        visible: bool,
        reduce_motion: impl FnOnce() -> bool,
    ) -> bool {
        matches!(self, Self::Active(_)) && active_window && visible && !reduce_motion()
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // opacity stays in 155..=255.
fn pulse(at: Duration) -> u8 {
    let cycle = (at.as_secs_f64() % 2.8) / 2.8;
    (205.0 + 50.0 * (cycle * std::f64::consts::TAU).cos()).round() as u8
}

/// Whether this pane's work rail says the same thing as the feed placeholder.
pub(crate) fn shows_thinking(snap: &SessionSnap) -> bool {
    matches!(Work::of(snap), Some(Work::Active("Thinking")))
}

/// Marks from this declaration that can ask the presenter for a later frame.
#[derive(Default)]
pub(crate) struct WorkFrames {
    pulses: Vec<Id>,
    elapsed: Vec<(Id, Time)>,
    // UI labels copy their text, so both labels and all panes can share this.
    scratch: String,
}

impl WorkFrames {
    pub(crate) fn clear(&mut self) {
        self.pulses.clear();
        self.elapsed.clear();
    }
}

/// A quiet turn cue above the input, in the same reading column as the feed.
/// Only the dot pulses, and a human wait never pulses. Returns whether
/// this rail supplied the composer's top inset.
pub(crate) fn composer_work(
    ui: &mut Ui,
    snap: &SessionSnap,
    inset: f32,
    active_window: bool,
    now_ms: i64,
    styles: &Styles,
    frames: &mut WorkFrames,
) -> bool {
    let Some(work) = Work::of(snap) else {
        return false;
    };
    let visible = ui.presentation_visible();
    let moving = work.moves(active_window, visible, crate::voice_ops::reduce_motion);
    let ink = match work {
        Work::Active(_) => slots::RUNNING,
        Work::Approval => role::ACCENT,
        Work::Answer => role::QUESTION,
    };
    let elapsed = snap
        .open_turn_start_ms
        .filter(|_| matches!(work, Work::Active(_)))
        .map(|start| {
            u64::try_from(now_ms.saturating_sub(start))
                .unwrap_or_default()
                .saturating_add(500)
        });
    // match the input's top inset on the feed side of the status.
    let outer = composer::conversation_frame(inset).padding(Edges {
        left: inset - bleed::READING,
        top: super::metrics::TOP,
        right: inset - bleed::READING,
        bottom: 0.0,
    });
    ui.container(Id::new("composer-work"), &outer, |ui| {
        ui.container(Id::new("column"), &composer::conversation_column(), |ui| {
            let row = super::pending::row_style().gap(space::S8);
            ui.container(Id::new("rail"), &row, |ui| {
                let id = Id::new("dot");
                let mut dot = Style::row().size(Sizing::Fixed(DOT), Sizing::Fixed(DOT));
                if moving {
                    frames.pulses.push(ui.scoped(id));
                } else {
                    dot = dot.radius(DOT / 2.0).fill(Paint::indexed(ink));
                }
                ui.container(id, &dot, |_| {});
                let caption = ui.theme().caption;
                ui.label_truncated(
                    Id::new("activity"),
                    work.words(&mut frames.scratch),
                    &caption,
                );
                if let Some(ms) = elapsed {
                    let id = Id::new("elapsed");
                    let quiet = ev_draw::text::TextStyle {
                        font: styles.mono_small.font,
                        ..caption.with_paint(Paint::indexed(slots::FAINT))
                    };
                    let label = crate::feed::paint::fmt::seconds(ms / 1_000);
                    frames.scratch.clear();
                    let _ = write!(frames.scratch, "{label}");
                    ui.label(id, &frames.scratch, &quiet, false);
                    // sample on the next rounded second; the dot and its
                    // motion preference do not control the elapsed label.
                    if visible {
                        let tick = ui.now() + Duration::from_millis(1_000 - ms % 1_000);
                        frames.elapsed.push((ui.scoped(id), tick));
                    }
                }
            });
        });
    });
    true
}

/// Draw only visible pulsing dots and rearm only visible elapsed labels.
/// The sampled opacity is not part of the layout or label's cache key.
pub(crate) fn paint_work_rails(cx: &mut PaintCx, frames: &WorkFrames) {
    let mut ink = None;
    for &id in &frames.pulses {
        let Some((bounds, clip)) = cx.rect(id).zip(cx.visible_rect(id)) else {
            continue;
        };
        let ink = *ink.get_or_insert_with(|| Paint::Indexed {
            index: PaletteIndex(slots::RUNNING),
            alpha: pulse(Duration::from_nanos(cx.now().as_nanos())),
        });
        let frame = cx.frame();
        let slot = frame.slot(Slot::new(Point::default(), clip, 1.0));
        frame.mid(Instance::quad(bounds, ink).radius(DOT / 2.0), slot);
    }
    if ink.is_some() {
        // A 2.8-second opacity pulse needs no continuous full-rate frames.
        // Other draws still sample the current clock; on their own, the
        // dots share one future deadline through the driver.
        cx.request_frame_at(cx.now() + Duration::from_millis(33));
    }
    if let Some(tick) = frames
        .elapsed
        .iter()
        .filter_map(|&(id, tick)| cx.visible_rect(id).filter(|r| !r.is_empty()).map(|_| tick))
        .min()
    {
        cx.request_frame_at(tick);
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_answers_and_closed_or_lost_sessions_need_no_work_rail() {
        let mut snap = SessionSnap::connecting("fixture".into());
        snap.running = true;
        assert_eq!(Work::of(&snap), None);
        snap.status = Status::Live;
        assert_eq!(Work::of(&snap), Some(Work::Active("Working")));
        snap.activity = "running tests".into();
        assert_eq!(Work::of(&snap), Some(Work::Active("running tests")));
        snap.streaming = true;
        assert_eq!(Work::of(&snap), None, "even with an older activity label");
        snap.question = Some(std::sync::Arc::new(
            serde_json::from_value(serde_json::json!({"id":"q","call_id":"c","questions":[]}))
                .unwrap(),
        ));
        assert_eq!(Work::of(&snap), Some(Work::Answer));
        snap.closed = true;
        assert_eq!(Work::of(&snap), None);
    }

    #[test]
    fn only_visible_active_work_can_pulse() {
        let work = Work::Active("Working");
        assert!(work.moves(true, true, || false));
        assert!(!work.moves(false, true, || panic!("inactive")));
        assert!(!work.moves(true, false, || panic!("hidden")));
        assert!(!work.moves(true, true, || true));
        assert!(!Work::Approval.moves(true, true, || panic!("static wait")));
        assert!(!Work::Answer.moves(true, true, || panic!("static wait")));
        assert_eq!(pulse(Duration::ZERO), 255);
        assert_eq!(pulse(Duration::from_millis(1_400)), 155);
        assert_eq!(pulse(Duration::from_millis(2_800)), 255);
    }
}
