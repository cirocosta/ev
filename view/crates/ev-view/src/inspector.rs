//! The right pane: details of the selected session.

use std::collections::HashSet;

use ev_protocol::Transcript;
use gpui::{
    AnyElement, Div, ElementId, Entity, FontWeight, IntoElement, ParentElement, SharedString,
    Styled, div, prelude::*, px, relative,
};

use crate::cards::{chevron, clickable, drag_region};
use crate::session::{OpenSession, SessionView, short};
use crate::summary::{Activity, Summary};
use crate::theme;

/// The sections that start folded: only the session's facts show.
pub const FOLDED: [&str; 4] = ["Activity", "Linked sessions", "Tools", "Files"];

/// A section the reader can fold: a header with a disclosure mark and a
/// count, then its rows.
struct Section<'a> {
    closed: &'a HashSet<&'static str>,
    view: &'a Entity<SessionView>,
}

impl Section<'_> {
    fn make(&self, title: &'static str, count: Option<usize>, rows: Vec<AnyElement>) -> Div {
        let open = !self.closed.contains(title);
        let view = self.view.clone();
        let header = clickable(ElementId::Name(format!("section-{title}").into()))
            .flex()
            .items_center()
            .h(px(26.))
            .px_2()
            .mx(px(-8.))
            .rounded_md()
            .text_xs()
            .text_color(theme::muted())
            .hover(|h| h.bg(theme::hover()))
            .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_section(title, cx)))
            .child(chevron(open))
            .child(div().font_weight(FontWeight::MEDIUM).child(title))
            .children(count.map(|n| {
                div()
                    .ml_1p5()
                    .text_color(theme::faint())
                    .child(n.to_string())
            }));
        let section = div().flex().flex_col().child(header);
        if open {
            section.child(
                div()
                    .pt_1()
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .children(rows),
            )
        } else {
            section
        }
    }
}

fn field(name: &str, value: impl Into<SharedString>) -> AnyElement {
    div()
        .flex()
        .text_sm()
        .child(
            div()
                .w(px(72.))
                .flex_none()
                .text_color(theme::faint())
                .child(name.to_string()),
        )
        .child(div().flex_1().min_w_0().child(value.into()))
        .into_any_element()
}

pub fn render(
    t: &Transcript,
    summary: &Summary,
    label: Option<&ev_client::Label>,
    machine: &str,
    status: &str,
    closed: &HashSet<&'static str>,
    view: &Entity<SessionView>,
) -> AnyElement {
    let section = Section { closed, view };
    let pane = div()
        .id("inspector")
        .w(px(300.))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .bg(theme::panel())
        .border_l_1()
        .border_color(theme::border())
        .child(drag_region("inspector-bar").h(px(theme::BAR)).flex_none())
        .child(
            div()
                .px_5()
                .pb_6()
                .flex()
                .flex_col()
                .gap_3()
                .children(label.map(|l| section.make("Summary", None, about(l))))
                .child(section.make("Session", None, session(t, machine, status)))
                .child(section.make("Activity", None, vec![activity(summary)]))
                .children(links(t, summary, machine, view).map(|rows| {
                    let n = rows.len();
                    section.make("Linked sessions", Some(n), rows)
                }))
                .when(!summary.tools.is_empty(), |pane| {
                    pane.child(section.make("Tools", Some(summary.tools.len()), tools(summary)))
                })
                .child(section.make(
                    "Files",
                    Some(summary.files.len()),
                    files(summary, &t.state.session.cwd),
                )),
        );
    pane.into_any_element()
}

/// What the label routine wrote: the summary, then what is left.
fn about(label: &ev_client::Label) -> Vec<AnyElement> {
    let mut rows = vec![
        div()
            .text_sm()
            .child(label.summary.clone())
            .into_any_element(),
    ];
    if !label.next.is_empty() {
        rows.push(field("next", label.next.clone()));
    }
    if !label.state.is_empty() {
        rows.push(field("state", label.state.clone()));
    }
    rows
}

fn session(t: &Transcript, machine: &str, status: &str) -> Vec<AnyElement> {
    let s = &t.state;
    let settings = &s.session.settings;
    let created = s
        .session
        .created
        .map(|c| theme::local(c, "%Y-%m-%d %H:%M"))
        .unwrap_or_default();
    [
        ("id", short(&s.session.id).to_string()),
        ("machine", machine.to_string()),
        ("directory", tilde(&s.session.cwd)),
        ("model", format!("{} {}", settings.model, settings.effort)),
        ("access", settings.permissions.clone()),
        ("started", created),
        ("status", status.to_string()),
        ("events", s.last_seq.to_string()),
    ]
    .into_iter()
    .filter(|(_, value)| !value.trim().is_empty())
    .map(|(name, value)| field(name, value))
    .collect()
}

/// A path under the home directory, written from `~`.
pub fn tilde(path: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match path.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => path.to_string(),
    }
}

fn activity(summary: &Summary) -> AnyElement {
    let total: i64 = summary.activity.iter().map(|(_, ms)| ms).sum();
    let mut bar = div()
        .flex()
        .h(px(8.))
        .rounded_full()
        .overflow_hidden()
        .bg(theme::raised());
    if total > 0 {
        for (kind, ms) in &summary.activity {
            #[allow(clippy::cast_precision_loss)] // a share of a bar needs no precision
            let share = *ms as f32 / total as f32;
            let color = match kind {
                Activity::Model => theme::model(),
                Activity::Tools => theme::tool(),
            };
            bar = bar.child(div().h_full().w(relative(share)).bg(color));
        }
    }
    let legend = |color: gpui::Rgba, name: &str| {
        div()
            .flex()
            .items_center()
            .child(div().size(px(8.)).rounded_full().bg(color))
            .child(div().ml_1().child(name.to_string()))
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(bar)
        .child(
            div()
                .flex()
                .text_xs()
                .text_color(theme::muted())
                .child(legend(theme::model(), "model"))
                .child(div().ml_3().child(legend(theme::tool(), "tools"))),
        )
        .into_any_element()
}

/// The parent of a subagent's session and the children this one started.
fn links(
    t: &Transcript,
    summary: &Summary,
    machine: &str,
    view: &Entity<SessionView>,
) -> Option<Vec<AnyElement>> {
    let on = |m: &str| {
        if m.is_empty() {
            machine.to_string()
        } else {
            m.to_string()
        }
    };
    let mut rows = Vec::new();
    if let Some(parent) = &t.state.session.parent {
        rows.push(link(
            machine,
            view,
            "parent",
            on(&parent.machine),
            parent.session.clone(),
            "parent",
        ));
    }
    for (index, (child_machine, session, status)) in summary.children.iter().enumerate() {
        let id = format!("child-{index}");
        rows.push(link(
            machine,
            view,
            &id,
            on(child_machine),
            session.clone(),
            status,
        ));
    }
    (!rows.is_empty()).then_some(rows)
}

fn link(
    here: &str,
    view: &Entity<SessionView>,
    id: &str,
    machine: String,
    session: String,
    note: &str,
) -> AnyElement {
    let view = view.clone();
    let text = if machine == here {
        short(&session).to_string()
    } else {
        format!("{} on {machine}", short(&session))
    };
    clickable(ElementId::Name(id.to_string().into()))
        .flex()
        .items_center()
        .h(px(26.))
        .px_2()
        .mx(px(-8.))
        .rounded_md()
        .text_sm()
        .hover(|link| link.bg(theme::hover()))
        .on_click(move |_, _, cx| {
            let (machine, session) = (machine.clone(), session.clone());
            view.update(cx, |_, cx| cx.emit(OpenSession { machine, session }));
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::link())
                .child(text),
        )
        .child(
            div()
                .ml_2()
                .flex_none()
                .text_xs()
                .text_color(theme::faint())
                .child(note.to_string()),
        )
        .into_any_element()
}

fn tools(summary: &Summary) -> Vec<AnyElement> {
    summary
        .tools
        .iter()
        .map(|(name, count)| {
            div()
                .flex()
                .justify_between()
                .text_sm()
                .child(div().child(name.clone()))
                .child(div().text_color(theme::faint()).child(count.to_string()))
                .into_any_element()
        })
        .collect()
}

/// Each file as its directory, faint, then its name, so that the name
/// stays in view when the path is long.
fn files(summary: &Summary, cwd: &str) -> Vec<AnyElement> {
    if summary.files.is_empty() {
        return vec![
            div()
                .text_sm()
                .text_color(theme::faint())
                .child("None yet")
                .into_any_element(),
        ];
    }
    summary
        .files
        .iter()
        .map(|(path, touch)| {
            let path = relative_path(path, cwd);
            let (dir, name) = match path.rsplit_once('/') {
                Some((dir, name)) => (format!("{dir}/"), name.to_string()),
                None => (String::new(), path.clone()),
            };
            let color = match touch {
                crate::summary::Touch::Read => theme::faint(),
                _ => theme::added(),
            };
            div()
                .flex()
                .items_center()
                .text_sm()
                .child(
                    div()
                        .flex_shrink()
                        .min_w_0()
                        .truncate()
                        .text_color(theme::faint())
                        .child(dir),
                )
                .child(
                    div()
                        .ml_0p5()
                        .flex_none()
                        .max_w(relative(0.8))
                        .truncate()
                        .child(name),
                )
                .child(
                    div()
                        .ml_auto()
                        .pl_2()
                        .flex_none()
                        .text_xs()
                        .text_color(color)
                        .child(touch.label()),
                )
                .into_any_element()
        })
        .collect()
}

fn relative_path(path: &str, cwd: &str) -> String {
    match path.strip_prefix(cwd) {
        Some(rest) if !cwd.is_empty() => rest.trim_start_matches('/').to_string(),
        _ => tilde(path),
    }
}
