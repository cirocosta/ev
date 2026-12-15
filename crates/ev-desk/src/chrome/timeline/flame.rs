//! Native session flame graph. The worker computes weights, identity and
//! labels. Desk asks only for visible, legible bars and lays out their controls.

use ev_draw::color::{Paint, PaletteIndex};
use ev_host::{Cursor, Key};
use ev_live::timeline::Kind as Activity;
use ev_live::timeline::graph::Grouping;
use ev_live::timeline::graph::flame::{Flame, FrameId};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Truncate, Ui};

use super::{Out, calm};
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::page_shell::typed;
use crate::theme::{Styles, Type, radius, role, space};
use crate::timeline::{EDGE, TimelineView};

const BAR_HEIGHT: f32 = 26.0;
const BAR_GAP: f32 = 2.0;
const MIN_BAR: f32 = 8.0;
const MAX_BARS_PER_LEVEL: f32 = 48.0;
const MAX_DEPTH: usize = 9;

pub(super) fn show(
    ui: &mut Ui,
    styles: &Styles,
    view: &mut TimelineView,
    width: f32,
    out: &mut Out,
) {
    let nav = &mut view.breakdown;
    let running = nav.running();
    let Some(profile) = nav.profile().cloned() else {
        calm(ui, styles, "Preparing session profile…");
        return;
    };
    let Some(root) = profile.root() else {
        calm(ui, styles, "No timed activity in this range");
        return;
    };
    let focus = nav.focus.and_then(|id| profile.frame(id)).unwrap_or(root);
    let full = focus.start..focus.end;
    if nav.sections.iter().any(|section| {
        section.start < full.start || section.end > full.end || section.start >= section.end
    }) {
        nav.sections.clear();
    }
    let bounds = nav.sections.last().cloned().unwrap_or_else(|| full.clone());
    let selected = nav.pick.and_then(|id| profile.frame(id)).unwrap_or(focus);
    let picked = nav.pick.is_some();
    nav.set_metrics([selected.weight(), selected.observed_ms, selected.self_ms]);
    let mut next = None;
    let mut hidden = false;
    let body = Style::column()
        .grow()
        .padding(Edges::xy(EDGE, space::S8))
        .gap(space::S8)
        .clip();
    let regular = typed(styles, Type::UI, role::TEXT_2);
    let medium = typed(styles, Type::UI.weight(600), role::TEXT);
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Start, Align::Center)
        .gap(space::S8);
    ui.container(Id::new("session-profiler"), &body, |ui| {
        ui.container(Id::new("profile-toolbar"), &row, |ui| {
            ui.label(
                Id::new("profile-heading"),
                "Session flame graph",
                &medium,
                false,
            );
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            let by_turn = nav.grouping == Grouping::Turns;
            if button(
                ui, styles, None, Id::new("profile-group"),
                Button::new(Kind::Ghost, if by_turn { "By turn" } else { "Hot paths" }),
            ) {
                nav.grouping = if by_turn { Grouping::HotPaths } else { Grouping::Turns };
                ui.request_frame();
            }
            if button(
                ui,
                styles,
                None,
                Id::new("profile-reset"),
                Button::new(Kind::Ghost, "Reset zoom").enabled(nav.focus.is_some() || !nav.sections.is_empty()),
            ) || ui.input().pressed(Key::Escape) && (nav.focus.is_some() || !nav.sections.is_empty())
            {
                nav.focus = None;
                nav.pick = None;
                nav.sections.clear();
                ui.request_frame();
            }
            if button(
                ui,
                styles,
                None,
                Id::new("profile-refresh"),
                Button::new(Kind::Ghost, "Refresh"),
            ) {
                nav.refresh();
                ui.request_frame();
            }
        });
        ui.container(Id::new("profile-readme"), &row, |ui| {
            ui.label(
                Id::new("profile-unit"),
                if running {
                    "Running · times reflect the latest profile snapshot"
                } else {
                    "Width shows activity time. Parallel work adds."
                },
                &regular,
                true,
            );
        });

        let panel = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .pad(space::S8)
            .gap(BAR_GAP)
            .radius(radius::CONTROL)
            .fill(Paint::indexed(role::FILL_1))
            .clip();
        let fallback = (width - 2.0 * (EDGE + space::S8)).max(1.0);
        // Use this pane's preceding solved geometry for split-pane resizes.
        let pixels = ui
            .rect(Id::new("profile-plot"))
            .map_or(fallback, |r| (r.w - 2.0 * space::S8).max(1.0));
        ui.container(Id::new("profile-plot"), &panel, |ui| {
            let first = focus.depth;
            let last = profile.depth().min(first + MAX_DEPTH);
            for depth in (first..last).rev() {
                if let Some(id) = level(
                    ui,
                    styles,
                    &profile,
                    &bounds,
                    picked.then_some(selected.id),
                    depth,
                    pixels,
                    &mut nav.scratch,
                    &mut hidden,
                ) {
                    next = Some(id);
                }
            }
        });
        if hidden || !nav.sections.is_empty() {
            ui.container(Id::new("profile-sections"), &row, |ui| {
                if hidden && bounds.end - bounds.start > 1 && button(
                    ui, styles, None, Id::new("profile-inspect"),
                    Button::new(Kind::Ghost, "Inspect small frames"),
                ) {
                    nav.sections.push(bounds.start..bounds.start + (bounds.end - bounds.start) / 2);
                    nav.pick = None;
                    ui.request_frame();
                }
                if let Some(current) = nav.sections.last().cloned() {
                    let parent = nav.sections.iter().rev().nth(1).cloned().unwrap_or_else(|| full.clone());
                    let middle = parent.start + (parent.end - parent.start) / 2;
                    if button(ui, styles, None, Id::new("profile-previous-section"),
                        Button::new(Kind::Ghost, "Previous section").enabled(current.start >= middle)) {
                        *nav.sections.last_mut().expect("section") = parent.start..middle;
                        nav.pick = None;
                        ui.request_frame();
                    }
                    if button(ui, styles, None, Id::new("profile-next-section"),
                        Button::new(Kind::Ghost, "Next section").enabled(current.end <= middle)) {
                        *nav.sections.last_mut().expect("section") = middle..parent.end;
                        nav.pick = None;
                        ui.request_frame();
                    }
                    if button(ui, styles, None, Id::new("profile-out-section"),
                        Button::new(Kind::Ghost, "Zoom out")) {
                        nav.sections.pop();
                        nav.pick = None;
                        ui.request_frame();
                    }
                }
            });
        }
        ui.container(Id::new("profile-details"), &row, |ui| {
            ui.label_truncating(
                Id::new("profile-name"),
                &selected.label,
                &medium,
                Truncate::End,
            );
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            if button(
                ui,
                styles,
                None,
                Id::new("profile-zoom"),
                Button::new(Kind::Ghost, "Zoom to frame").enabled(selected.id != focus.id),
            ) {
                nav.focus = Some(selected.id);
                nav.sections.clear();
                ui.request_frame();
            }
            if let Some(target) = selected.target
                && button(
                    ui,
                    styles,
                    None,
                    Id::new("profile-jump"),
                    Button::new(Kind::Ghost, "Show in transcript"),
                )
            {
                out.jump = Some(target);
            }
        });
        ui.container(Id::new("profile-metrics"), &row, |ui| {
            for (key, label, value) in [
                ("activity", "Activity", &nav.metrics[0]),
                (
                    "observed",
                    if selected.depth == 0 {
                        "Elapsed window"
                    } else {
                        "Observed"
                    },
                    &nav.metrics[1],
                ),
                ("self", "Not in child frames", &nav.metrics[2]),
            ] {
                let id = Id::new(key);
                ui.label(id, label, &regular, false);
                ui.label(id.with(1), value, &medium, false);
            }
        });
        let hint = if selected.kind == Some(Activity::Process) {
            "Recorded process lifetime, not CPU time. The shell invocation includes time outside it."
        } else if selected.kind == Some(Activity::Shell) {
            "Shell timing is harness-observed, not CPU time."
        } else if profile.depth() > focus.depth + MAX_DEPTH {
            "Zoom into a frame to reveal deeper activity. Chart shows chronology."
        } else if running {
            "Open spans are provisional. Switch to Chart to see elapsed time and overlap."
        } else {
            "Click a frame to inspect it. Use Inspect small frames to zoom by activity weight."
        };
        ui.label(Id::new("profile-hint"), hint, &regular, true);
    });
    if let Some(id) = next {
        nav.pick = Some(id);
        ui.request_frame();
    }
}

#[allow(
    clippy::too_many_arguments,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn level(
    ui: &mut Ui,
    styles: &Styles,
    profile: &Flame,
    bounds: &std::ops::Range<u64>,
    selected: Option<FrameId>,
    depth: usize,
    pixels: f32,
    scratch: &mut Vec<usize>,
    hidden: &mut bool,
) -> Option<FrameId> {
    let mut clicked = None;
    let scale = f64::from(pixels) / (bounds.end - bounds.start) as f64;
    let min_points = (pixels / MAX_BARS_PER_LEVEL).max(MIN_BAR);
    let min_weight = (f64::from(min_points) / scale).ceil() as u64;
    scratch.clear();
    profile.visible(depth, bounds.clone(), min_weight, |index, _| {
        scratch.push(index);
    });
    let (count, total) = profile.coverage(depth, bounds.clone());
    let shown = scratch
        .iter()
        .map(|&index| {
            let bar = profile.bar(index);
            bar.end.min(bounds.end) - bar.start.max(bounds.start)
        })
        .sum::<u64>();
    *hidden |= count > scratch.len() && total > shown;
    // Only legible bars enter; each level is bounded even on huge traces.
    scratch.sort_unstable_by_key(|&i| profile.bar(i).start);
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(BAR_HEIGHT))
        .align(Align::Start, Align::Center)
        .clip();
    let text = typed(styles, Type::UI, role::TEXT);
    ui.container(Id::new("profile-depth").with(depth as u64), &row, |ui| {
        let at = |n: u64| ((n - bounds.start) as f64 * scale) as f32;
        let mut left = 0.0;
        for &index in scratch.iter() {
            let bar = profile.bar(index);
            let start = at(bar.start.max(bounds.start));
            let end = at(bar.end.min(bounds.end));
            let gap = (start - left).max(0.0);
            if gap > 0.25 {
                ui.spacer(Sizing::Fixed(gap), Sizing::Fixed(1.0));
            }
            let id = Id::new("profile-frame").with(bar.id.raw());
            let width = (end - start - BAR_GAP).max(0.0);
            let mut style = Style::row()
                .size(Sizing::Fixed(width), Sizing::Fixed(BAR_HEIGHT))
                .align(Align::Start, Align::Center)
                .padding(Edges::xy(if width >= 42.0 { space::S8 } else { 0.0 }, 0.0))
                .radius(radius::SMALL)
                .cursor(Cursor::PointingHand)
                .fill(fill(bar.kind))
                .clip();
            if selected == Some(bar.id) || ui.hovered() == Some(ui.scoped(id)) {
                style = style.border(1.0, Paint::indexed(role::BLUE));
            }
            if ui
                .control(id, Role::Button, &bar.label, &style, |ui, _| {
                    if width >= 42.0 {
                        ui.label_truncating(
                            Id::new("profile-frame-label"),
                            &bar.label,
                            &text,
                            Truncate::End,
                        );
                    }
                })
                .clicked()
            {
                clicked = Some(bar.id);
            }
            left = start + width;
        }
    });
    clicked
}

fn fill(kind: Option<Activity>) -> Paint {
    let alpha = |index, alpha| Paint::Indexed {
        index: PaletteIndex(index),
        alpha,
    };
    match kind {
        None => Paint::indexed(role::FILL_3),
        Some(Activity::Turn) => Paint::indexed(role::FILL_2),
        Some(Activity::Model | Activity::Compact) => alpha(role::PROFILE_MODEL, 68),
        Some(Activity::Shell) => alpha(role::PROFILE_PROCESS, 58),
        Some(Activity::Process) => alpha(role::PROFILE_PROCESS, 110),
        Some(Activity::Subagent) => alpha(role::PROFILE_DELEGATION, 90),
        Some(Activity::Approval | Activity::Queued) => alpha(role::ACCENT, 46),
        Some(kind) => crate::timeline::paint::fill(kind),
    }
}
