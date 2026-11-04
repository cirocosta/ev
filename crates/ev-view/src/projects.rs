//! The projects of a machine: each directory its sessions work in, with
//! the branch and the changes of its work tree.

use ev_client::Project;
use ev_gui::{Div, ParentElement, Styled, div, px};

use crate::inspector::tilde;
use crate::theme;

/// The machine page's projects section; `names` names each project as
/// the sidebar does.
pub fn section(projects: &[Project], names: &[String]) -> Div {
    let changed = projects
        .iter()
        .filter(|p| p.git.as_ref().is_some_and(|g| g.dirty > 0))
        .count();
    let detail = match changed {
        0 => String::new(),
        1 => "1 with changes".into(),
        n => format!("{n} with changes"),
    };
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(heading("Projects", detail))
        .child(table(projects, names))
}

/// A section's heading, as the activity section has it: a faint title,
/// and a detail at the right.
pub fn heading(title: &'static str, detail: String) -> Div {
    div()
        .flex()
        .items_center()
        .text_sm()
        .text_color(theme::faint())
        .child(title)
        .child(div().ml_auto().text_xs().child(detail))
}

pub fn note(text: impl Into<ev_gui::SharedString>) -> Div {
    div()
        .py_2()
        .text_sm()
        .text_color(theme::faint())
        .child(text.into())
}

pub fn header_row() -> Div {
    div()
        .flex()
        .items_center()
        .h(px(24.))
        .gap_4()
        .text_xs()
        .text_color(theme::faint())
}

pub fn table_row() -> Div {
    div().flex().items_center().h(px(28.)).gap_4().text_sm()
}

pub fn cell(width: f32, text: impl Into<ev_gui::SharedString>) -> Div {
    div().w(px(width)).flex_none().truncate().child(text.into())
}

pub fn cell_flex(text: impl Into<ev_gui::SharedString>) -> Div {
    div().flex_1().min_w_0().truncate().child(text.into())
}

/// Room for "12 · 3 active" in the Sessions column.
const SESSIONS: f32 = 96.;

fn table(projects: &[Project], names: &[String]) -> Div {
    if projects.is_empty() {
        return note("No sessions on this server");
    }
    let mut rows = div().flex().flex_col().child(
        header_row()
            .child(cell_flex("Project"))
            .child(cell(280., "Branch"))
            .child(cell(64., "Changes").text_right())
            .child(cell(SESSIONS, "Sessions").text_right()),
    );
    for (p, name) in projects.iter().zip(names) {
        rows = rows.child(project_row(p, name));
    }
    rows
}

fn project_row(p: &Project, name: &str) -> Div {
    let (branch, changes) = match &p.git {
        Some(git) => (branch(git), changes(git.dirty)),
        None => (
            cell(280., p.error.clone()).text_color(theme::faint()),
            cell(64., ""),
        ),
    };
    let sessions = if p.running > 0 {
        format!("{} · {} active", p.sessions, p.running)
    } else {
        p.sessions.to_string()
    };
    table_row()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .child(div().flex_none().child(name.to_string()))
                .child(
                    div()
                        .ml_2()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme::faint())
                        .child(tilde(&p.dir)),
                ),
        )
        .child(branch)
        .child(changes.text_right())
        .child(
            cell(SESSIONS, sessions)
                .text_right()
                .text_color(theme::faint()),
        )
}

fn branch(git: &ev_client::Git) -> Div {
    let mut drift = Vec::new();
    if git.ahead > 0 {
        drift.push(format!("{} ahead", git.ahead));
    }
    if git.behind > 0 {
        drift.push(format!("{} behind", git.behind));
    }
    div()
        .w(px(280.))
        .flex_none()
        .flex()
        .items_baseline()
        .min_w_0()
        .child(div().min_w_0().truncate().child(git.branch.clone()))
        .children((!drift.is_empty()).then(|| {
            div()
                .ml_2()
                .flex_none()
                .text_xs()
                .text_color(theme::faint())
                .child(drift.join(" · "))
        }))
}

fn changes(dirty: u32) -> Div {
    if dirty == 0 {
        cell(64., "clean").text_color(theme::faint())
    } else {
        cell(64., dirty.to_string())
    }
}
