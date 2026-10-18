//! The path to a session along the top bar: its project, the sessions
//! that started it, and the session itself.

use std::ops::Range;

use gpui::{
    AnyElement, Div, ElementId, Entity, FontWeight, IntoElement, ParentElement, Styled, div,
    prelude::*, px,
};

use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::session::{OpenSession, SessionView};
use crate::theme;

/// Asks the window to show a place in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reveal {
    /// A project, by its sidebar key.
    Project(String),
    Cluster,
}

/// A session that leads to the open one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crumb {
    pub machine: String,
    pub id: String,
    pub label: String,
}

/// Where a session sits, as the window's listing of every machine says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Trail {
    /// The project's sidebar key and its name.
    pub project: Option<(String, String)>,
    /// The sessions that started this one, outermost first.
    pub parents: Vec<Crumb>,
    /// The session's machine, when it is not the local one.
    pub machine: Option<String>,
}

/// The widest a crumb other than the last grows before it truncates.
const CRUMB: f32 = 200.;
/// The room a separator takes, with the space around it.
const SEPARATOR: f32 = 24.;
/// About how wide a character of the bar's text is.
const CHAR: f32 = 7.;

/// The parents that fold into one "..." crumb: none when the reader
/// opened them; all of them when the bar is too narrow; else all but the
/// nearest, once the path has more than three crumbs.
pub fn hidden(parents: usize, expanded: bool, narrow: bool) -> Range<usize> {
    match () {
        () if expanded || parents == 0 => 0..0,
        () if narrow => 0..parents,
        () if parents > 1 => 0..parents - 1,
        () => 0..0,
    }
}

/// Whether crumbs with these labels fit in `room` pixels, each at most
/// `CRUMB` wide except the last, which takes what is left.
pub fn fits(labels: &[&str], room: f32) -> bool {
    #[allow(clippy::cast_precision_loss)] // an estimate of a few hundred pixels
    let width = |label: &str| label.chars().count() as f32 * CHAR;
    let Some((last, rest)) = labels.split_last() else {
        return true;
    };
    let rest: f32 = rest.iter().map(|l| width(l).min(CRUMB) + SEPARATOR).sum();
    rest + width(last).min(CRUMB) <= room
}

/// The bar's crumbs, ending with the current session's `title`. A click
/// on a project reveals it in the sidebar, on a parent opens it, and on
/// "..." shows the parents it holds.
pub fn render(
    trail: &Trail,
    title: String,
    folded: &Range<usize>,
    view: &Entity<SessionView>,
) -> Div {
    let mut crumbs: Vec<AnyElement> = Vec::new();
    if let Some((key, name)) = &trail.project {
        let (view, key) = (view.clone(), key.clone());
        crumbs.push(
            link("crumb-project", name.clone())
                .on_click(move |_, _, cx| {
                    let reveal = Reveal::Project(key.clone());
                    view.update(cx, |_, cx| cx.emit(reveal));
                })
                .into_any_element(),
        );
    }
    for (index, parent) in trail.parents.iter().enumerate() {
        if folded.contains(&index) {
            if index == folded.start {
                let view = view.clone();
                crumbs.push(
                    link("crumb-more", "...".into())
                        .on_click(move |_, _, cx| view.update(cx, SessionView::expand_crumbs))
                        .into_any_element(),
                );
            }
            continue;
        }
        let view = view.clone();
        let open = OpenSession {
            machine: parent.machine.clone(),
            session: parent.id.clone(),
        };
        crumbs.push(
            link(
                ElementId::NamedInteger("crumb".into(), index as u64),
                parent.label.clone(),
            )
            // opened parents give way before the current title does.
            .flex_shrink()
            .min_w(px(48.))
            .on_click(move |_, _, cx| {
                let open = open.clone();
                view.update(cx, |_, cx| cx.emit(open));
            })
            .into_any_element(),
        );
    }
    crumbs.push(
        div()
            .min_w(px(96.))
            .truncate()
            .text_color(theme::text())
            .font_weight(FontWeight::MEDIUM)
            .child(title)
            .into_any_element(),
    );
    let mut bar = div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .overflow_hidden()
        .text_sm();
    for (index, crumb) in crumbs.into_iter().enumerate() {
        if index > 0 {
            bar = bar.child(separator());
        }
        bar = bar.child(crumb);
    }
    bar.children(trail.machine.clone().map(|machine| {
        div()
            .ml_2()
            .flex_none()
            .text_xs()
            .text_color(theme::faint())
            .child(machine)
    }))
}

/// The mark between two crumbs.
pub fn separator() -> Div {
    div()
        .mx_1p5()
        .flex_none()
        .child(icons::icon(Icon::ChevronRight, 12., theme::faint()))
}

/// A crumb that clicks: muted until the pointer is over it. It keeps its
/// width up to a cap, so the current session's title truncates first.
pub fn link(id: impl Into<ElementId>, label: String) -> gpui::Stateful<Div> {
    clickable(id)
        .flex_none()
        .max_w(px(CRUMB))
        .truncate()
        .text_color(theme::muted())
        .hover(|c| c.text_color(theme::text()))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_crumbs_fold() {
        assert_eq!(hidden(0, false, true), 0..0, "no parents, nothing folds");
        assert_eq!(hidden(1, false, false), 0..0, "three crumbs all show");
        assert_eq!(hidden(2, false, false), 0..1, "the nearest parent stays");
        assert_eq!(hidden(3, false, false), 0..2);
        assert_eq!(hidden(1, false, true), 0..1, "a narrow bar folds them all");
        assert_eq!(hidden(3, true, true), 0..0, "an opened fold stays open");
    }

    #[test]
    fn long_paths_do_not_fit() {
        assert!(fits(&[], 0.));
        assert!(fits(&["cirocosta/ev", "Fix it"], 300.));
        assert!(!fits(&["cirocosta/ev", "Fix it"], 100.));
        let long = "a".repeat(200);
        // a long crumb truncates, so only its cap counts.
        assert!(fits(&[&long, "Fix it"], CRUMB + SEPARATOR + 60.));
    }
}
