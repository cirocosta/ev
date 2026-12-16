//! Native session flame graph. The worker computes weights, identity and
//! labels. Desk asks only for visible, legible bars and lays out their controls.

use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::text::TextStyle;
use ev_host::{Cursor, Key};
use ev_live::timeline::Kind as Activity;
use ev_live::timeline::graph::Grouping;
use ev_live::timeline::graph::flame::{Flame, FlameBar, FrameId};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Truncate, Ui};

use super::{Out, calm};
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::page_shell::typed;
use crate::theme::{Styles, Type, radius, role, space};
use crate::timeline::breakdown::Breakdown;
use crate::timeline::{EDGE, TimelineView};

const BAR_HEIGHT: f32 = 26.0;
const BAR_GAP: f32 = 2.0;
const MIN_BAR: f32 = 8.0;
const MAX_BARS_PER_LEVEL: f32 = 48.0;
const MAX_DEPTH: usize = 9;
// Each depth summarizes at most this many cells, regardless of frame count.
const OVERVIEW_CELLS: u64 = 64;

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
    let bounds = section_bounds(full, &mut nav.sections);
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
    let chrome = FlameChrome::new(styles);
    ui.container(Id::new("session-profiler"), &body, |ui| {
        chrome.toolbar(ui, nav, running);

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
        chrome.sections(ui, nav, hidden, &bounds);
        chrome.details(ui, nav, selected, focus.id, out);
        chrome.metrics(ui, nav, selected);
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
        ui.label(Id::new("profile-hint"), hint, &chrome.regular, true);
    });
    if let Some(id) = next {
        nav.pick = Some(id);
        ui.request_frame();
    }
}

struct FlameChrome<'a> {
    styles: &'a Styles,
    row: Style,
    regular: TextStyle,
    medium: TextStyle,
}

impl<'a> FlameChrome<'a> {
    fn new(styles: &'a Styles) -> Self {
        let regular = typed(styles, Type::UI, role::TEXT_2);
        let medium = typed(styles, Type::UI.weight(600), role::TEXT);
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center)
            .gap(space::S8);
        Self {
            styles,
            row,
            regular,
            medium,
        }
    }

    fn action(&self, ui: &mut Ui, key: &str, label: &str, enabled: bool) -> bool {
        button(
            ui,
            self.styles,
            None,
            Id::new(key),
            Button::new(Kind::Ghost, label).enabled(enabled),
        )
    }

    fn toolbar(&self, ui: &mut Ui, nav: &mut Breakdown, running: bool) {
        ui.container(Id::new("profile-toolbar"), &self.row, |ui| {
            ui.label(
                Id::new("profile-heading"),
                "Session flame graph",
                &self.medium,
                false,
            );
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            let (group, next) = match nav.grouping {
                Grouping::Turns => ("By turn", Grouping::HotPaths),
                Grouping::HotPaths => ("Hot paths", Grouping::Turns),
            };
            if self.action(ui, "profile-group", group, true) {
                nav.grouping = next;
                ui.request_frame();
            }
            let zoomed = nav.focus.is_some() || !nav.sections.is_empty();
            if self.action(ui, "profile-reset", "Reset zoom", zoomed)
                || zoomed && ui.input().pressed(Key::Escape)
            {
                nav.focus = None;
                nav.pick = None;
                nav.sections.clear();
                ui.request_frame();
            }
            if self.action(ui, "profile-refresh", "Refresh", true) {
                nav.refresh();
                ui.request_frame();
            }
        });
        ui.container(Id::new("profile-readme"), &self.row, |ui| {
            let unit = if running {
                "Running · times reflect the latest profile snapshot"
            } else {
                "Width shows activity time. Parallel work adds."
            };
            ui.label(Id::new("profile-unit"), unit, &self.regular, true);
        });
    }

    fn sections(
        &self,
        ui: &mut Ui,
        nav: &mut Breakdown,
        hidden: bool,
        bounds: &std::ops::Range<u64>,
    ) {
        if !hidden && nav.sections.is_empty() {
            return;
        }
        ui.container(Id::new("profile-sections"), &self.row, |ui| {
            if hidden
                && bounds.end - bounds.start > 1
                && self.action(ui, "profile-inspect", "Inspect small frames", true)
            {
                nav.sections.push(false);
                nav.pick = None;
                ui.request_frame();
            }
            if let Some(section) = nav.sections.last_mut() {
                let right = *section;
                let previous =
                    self.action(ui, "profile-previous-section", "Previous section", right);
                let next = self.action(ui, "profile-next-section", "Next section", !right);
                if previous || next {
                    *section = next;
                    nav.pick = None;
                    ui.request_frame();
                }
                if self.action(ui, "profile-out-section", "Zoom out", true) {
                    nav.sections.pop();
                    nav.pick = None;
                    ui.request_frame();
                }
            }
        });
    }

    fn details(
        &self,
        ui: &mut Ui,
        nav: &mut Breakdown,
        selected: &FlameBar,
        focus: FrameId,
        out: &mut Out,
    ) {
        ui.container(Id::new("profile-details"), &self.row, |ui| {
            ui.label_truncating(
                Id::new("profile-name"),
                &selected.label,
                &self.medium,
                Truncate::End,
            );
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            if self.action(ui, "profile-zoom", "Zoom to frame", selected.id != focus) {
                nav.focus = Some(selected.id);
                nav.sections.clear();
                ui.request_frame();
            }
            if let Some(target) = selected.target
                && self.action(ui, "profile-jump", "Show in transcript", true)
            {
                out.jump = Some(target);
            }
        });
    }

    fn metrics(&self, ui: &mut Ui, nav: &Breakdown, selected: &FlameBar) {
        ui.container(Id::new("profile-metrics"), &self.row, |ui| {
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
                ui.label(id, label, &self.regular, false);
                ui.label(id.with(1), value, &self.medium, false);
            }
        });
    }
}

/// Resolve the saved left/right path against the current frame's weight.
fn section_bounds(
    mut bounds: std::ops::Range<u64>,
    sections: &mut Vec<bool>,
) -> std::ops::Range<u64> {
    let mut valid = 0;
    for &right in sections.iter() {
        if bounds.end - bounds.start < 2 {
            break;
        }
        let middle = bounds.start + (bounds.end - bounds.start) / 2;
        bounds = if right {
            middle..bounds.end
        } else {
            bounds.start..middle
        };
        valid += 1;
    }
    sections.truncate(valid);
    bounds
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
        let mut previous = bounds.start;
        for &index in scratch.iter() {
            let bar = profile.bar(index);
            let start = at(bar.start.max(bounds.start));
            let end = at(bar.end.min(bounds.end));
            overview(
                ui,
                profile,
                depth,
                bounds,
                previous..bar.start.max(bounds.start),
                scale,
            );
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
            ui.spacer(
                Sizing::Fixed((end - start).min(BAR_GAP)),
                Sizing::Fixed(1.0),
            );
            previous = bar.end.min(bounds.end);
        }
        overview(ui, profile, depth, bounds, previous..bounds.end, scale);
    });
    clicked
}

/// Summarize covered portions of an otherwise empty gap in bounded cells.
/// Adjacent work in one cell can include small gaps; this is an overview,
/// while each selectable bar retains its exact interval.
#[allow(clippy::cast_precision_loss)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "projected chart coordinates are screen points"
)]
fn overview(
    ui: &mut Ui,
    profile: &Flame,
    depth: usize,
    bounds: &std::ops::Range<u64>,
    gap: std::ops::Range<u64>,
    scale: f64,
) {
    if gap.is_empty() {
        return;
    }
    let points = |n: u64| (n as f64 * scale) as f32;
    if profile.coverage_extent(depth, gap.clone()).is_none() {
        ui.spacer(
            Sizing::Fixed(points(gap.end - gap.start)),
            Sizing::Fixed(1.0),
        );
        return;
    }
    let cell = (bounds.end - bounds.start).div_ceil(OVERVIEW_CELLS);
    let mut at = gap.start;
    while at < gap.end {
        let next = at
            .saturating_add(cell - (at - bounds.start) % cell)
            .min(gap.end);
        let extent = profile.coverage_extent(depth, at..next);
        let (start, end) = extent.map_or((next, next), |r| (r.start, r.end));
        if start > at {
            ui.spacer(Sizing::Fixed(points(start - at)), Sizing::Fixed(1.0));
        }
        if end > start {
            let style = Style::row()
                .size(
                    Sizing::Fixed(points(end - start)),
                    Sizing::Fixed(BAR_HEIGHT),
                )
                .radius(radius::SMALL)
                .fill(Paint::Indexed {
                    index: PaletteIndex(role::TEXT_3),
                    alpha: 24,
                });
            ui.container(
                Id::new("profile-overview").with(depth as u64).with(start),
                &style,
                |_| {},
            );
        }
        if next > end {
            ui.spacer(Sizing::Fixed(points(next - end)), Sizing::Fixed(1.0));
        }
        at = next;
    }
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

#[cfg(test)]
mod tests {
    use super::section_bounds;

    #[test]
    fn section_choices_follow_resized_bounds_and_drop_impossible_depth() {
        let mut path = vec![true];
        assert_eq!(section_bounds(0..98, &mut path), 49..98);
        assert_eq!(section_bounds(0..120, &mut path), 60..120);
        path.push(false);
        assert_eq!(section_bounds(0..120, &mut path), 60..90);
        path[0] = false;
        assert_eq!(section_bounds(0..120, &mut path), 0..30);
        assert_eq!(section_bounds(0..1, &mut path), 0..1);
        assert_eq!(path.len(), 0);
    }
}
