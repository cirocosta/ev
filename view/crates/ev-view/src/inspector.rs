//! The right pane: details of the selected session.

use ev_protocol::Transcript;
use gpui::{
    AnyElement, Div, ElementId, Entity, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*, px, relative,
};

use crate::session::{OpenSession, SessionView, short};
use crate::summary::{Activity, Summary};
use crate::theme;

fn section(title: &str) -> Div {
    div().flex().flex_col().gap_1().child(
        div()
            .text_xs()
            .text_color(theme::muted())
            .child(SharedString::from(title.to_uppercase())),
    )
}

fn field(name: &str, value: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .text_sm()
        .child(
            div()
                .w(px(76.))
                .flex_none()
                .text_color(theme::muted())
                .child(name.to_string()),
        )
        .child(div().flex_1().min_w_0().truncate().child(value.into()))
}

pub fn render(
    t: &Transcript,
    summary: &Summary,
    machine: &str,
    status: &str,
    view: &Entity<SessionView>,
) -> AnyElement {
    let mut pane = div()
        .id("inspector")
        .w(px(300.))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .gap_5()
        .p_5()
        .overflow_y_scroll()
        .bg(theme::panel())
        .border_l_1()
        .border_color(theme::border())
        .child(session(t, machine, status))
        .child(activity(summary));
    if let Some(links) = links(t, summary, machine, view) {
        pane = pane.child(links);
    }
    if !summary.tools.is_empty() {
        pane = pane.child(tools(summary));
    }
    pane.child(files(summary, &t.state.session.cwd))
        .into_any_element()
}

fn session(t: &Transcript, machine: &str, status: &str) -> Div {
    let s = &t.state;
    let settings = &s.session.settings;
    let created = s
        .session
        .created
        .map(|c| c.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    section("Session")
        .child(field("id", short(&s.session.id).to_string()))
        .child(field("machine", machine.to_string()))
        .child(field("directory", s.session.cwd.clone()))
        .child(field(
            "model",
            format!("{} {}", settings.model, settings.effort),
        ))
        .child(field("access", settings.permissions.clone()))
        .child(field("started", created))
        .child(field("status", status.to_string()))
        .child(field("events", s.last_seq.to_string()))
}

fn activity(summary: &Summary) -> Div {
    let total: i64 = summary.activity.iter().map(|(_, ms)| ms).sum();
    let mut bar = div()
        .flex()
        .h(px(12.))
        .rounded_sm()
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
            .child(div().size(px(10.)).rounded_sm().bg(color))
            .child(div().ml_1().child(name.to_string()))
    };
    section("Activity").child(bar).child(
        div()
            .flex()
            .text_xs()
            .text_color(theme::muted())
            .child(legend(theme::model(), "model"))
            .child(div().ml_3().child(legend(theme::tool(), "tools"))),
    )
}

/// The parent of a subagent's session and the children this one started.
fn links(
    t: &Transcript,
    summary: &Summary,
    machine: &str,
    view: &Entity<SessionView>,
) -> Option<Div> {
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
            view,
            "parent",
            on(&parent.machine),
            parent.session.clone(),
            "started this session",
        ));
    }
    for (index, (child_machine, session, status)) in summary.children.iter().enumerate() {
        let id = format!("child-{index}");
        rows.push(link(
            view,
            &id,
            on(child_machine),
            session.clone(),
            &format!("subagent · {status}"),
        ));
    }
    (!rows.is_empty()).then(|| section("Linked sessions").children(rows))
}

fn link(
    view: &Entity<SessionView>,
    id: &str,
    machine: String,
    session: String,
    note: &str,
) -> impl IntoElement + use<> {
    let view = view.clone();
    let text = format!("{} · {machine}", short(&session));
    div()
        .id(ElementId::Name(id.to_string().into()))
        .flex()
        .flex_col()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(theme::border())
        .cursor_pointer()
        .hover(|link| link.bg(theme::raised()))
        .on_click(move |_, _, cx| {
            let (machine, session) = (machine.clone(), session.clone());
            view.update(cx, |_, cx| cx.emit(OpenSession { machine, session }));
        })
        .child(div().font_family(theme::MONO).text_sm().child(text))
        .child(
            div()
                .text_xs()
                .text_color(theme::muted())
                .child(note.to_string()),
        )
}

fn tools(summary: &Summary) -> Div {
    section("Tools").children(summary.tools.iter().map(|(name, count)| {
        div()
            .flex()
            .justify_between()
            .text_sm()
            .child(div().font_family(theme::MONO).child(name.clone()))
            .child(div().text_color(theme::muted()).child(count.to_string()))
    }))
}

fn files(summary: &Summary, cwd: &str) -> Div {
    let section = section("Files touched");
    if summary.files.is_empty() {
        return section.child(div().text_sm().text_color(theme::muted()).child("none"));
    }
    section.children(summary.files.iter().map(|(path, touch)| {
        div()
            .flex()
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::MONO)
                    .child(relative_path(path, cwd)),
            )
            .child(
                div()
                    .flex_none()
                    .ml_2()
                    .text_color(theme::muted())
                    .child(touch.label()),
            )
    }))
}

fn relative_path(path: &str, cwd: &str) -> String {
    path.strip_prefix(cwd)
        .map_or(path, |rest| rest.trim_start_matches('/'))
        .to_string()
}
