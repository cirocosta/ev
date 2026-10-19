//! The right pane: details of the selected session.

use std::collections::{HashMap, HashSet};

use ev_protocol::Transcript;
use gpui::{
    AnyElement, Div, ElementId, Entity, FontWeight, IntoElement, ParentElement, SharedString,
    Styled, div, prelude::*, px, relative,
};

use crate::attention::{self, Status};
use crate::cards::{self, clickable, drag_region};
use crate::icons::{self, Icon};
use crate::session::{Described, Field, Naming, OpenSession, SessionView, short};
use crate::summary::{Activity, Summary};
use crate::theme;

/// The sections that start folded. The rest read top down: what the
/// session is for, where it stands and runs, then its plan and summary.
pub const FOLDED: [&str; 3] = ["Linked sessions", "Tools", "Files"];

/// A section the reader can fold: a small header with its count and a
/// disclosure at the right, then its rows.
struct Section<'a> {
    closed: &'a HashSet<&'static str>,
    view: &'a Entity<SessionView>,
}

impl Section<'_> {
    fn make(&self, title: &'static str, count: Option<usize>, rows: Vec<AnyElement>) -> Div {
        let open = !self.closed.contains(title);
        let view = self.view.clone();
        let icon = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let header = clickable(ElementId::Name(format!("section-{title}").into()))
            .flex()
            .items_center()
            .h(px(24.))
            .px_2()
            .mx(px(-8.))
            .rounded_md()
            .text_xs()
            .text_color(theme::muted())
            .hover(|h| h.bg(theme::hover()))
            .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_section(title, cx)))
            .child(div().font_weight(FontWeight::MEDIUM).child(title))
            .children(count.map(|n| {
                div()
                    .ml_1p5()
                    .text_color(theme::faint())
                    .child(n.to_string())
            }))
            .child(div().flex_1())
            .child(icons::icon(icon, 12., theme::faint()));
        let section = div().flex().flex_col().child(header);
        if open {
            section.child(
                div()
                    .pt_0p5()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(13.))
                    .children(rows),
            )
        } else {
            section
        }
    }
}

/// A row with a small icon and its text.
fn fact(icon: Icon, text: impl Into<SharedString>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .child(icons::icon(icon, 13., theme::faint()))
        .child(
            div()
                .ml_2()
                .min_w_0()
                .truncate()
                .text_color(theme::muted())
                .child(text.into()),
        )
        .into_any_element()
}

/// The state as a fact: its dot in the icon column, a faint ring when
/// the tone has none, then the word in its color and the detail.
fn state(status: &Status) -> AnyElement {
    let (dot, word) = attention::tone_colors(status.tone);
    let mark = div().size(px(7.)).rounded_full();
    let mark = match dot {
        Some(color) => mark.bg(color),
        None => mark.border_1().border_color(theme::faint()),
    };
    // one text, so the detail follows the word and wraps under it.
    let mut line = status.word.to_string();
    if !status.detail.is_empty() {
        line = format!("{line}  {}", status.detail);
    }
    let word = (
        0..status.word.len(),
        gpui::HighlightStyle {
            color: Some(word.into()),
            font_weight: Some(FontWeight::MEDIUM),
            ..Default::default()
        },
    );
    let text = div()
        .ml_2()
        .flex_1()
        .min_w_0()
        .line_clamp(3)
        .text_color(theme::muted())
        .child(gpui::StyledText::new(line).with_highlights([word]));
    div()
        .flex()
        .items_start()
        .min_w_0()
        .child(
            div()
                .w(px(13.))
                .h(px(13. * 1.4))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(mark),
        )
        .child(text)
        .into_any_element()
}

/// A faint line of secondary facts.
fn note(text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_xs()
        .text_color(theme::faint())
        .child(text.into())
        .into_any_element()
}

/// What the inspector shows of one session.
pub struct Details<'a> {
    pub transcript: &'a Transcript,
    pub summary: &'a Summary,
    /// The state, first of the session's facts.
    pub status: &'a Status,
    /// What the session is for, and its editor while it is edited.
    pub description: Option<Described>,
    pub describing: Option<&'a Naming>,
    pub label: Option<&'a ev_client::Label>,
    pub machine: &'a str,
    /// Session titles by id, for linked sessions.
    pub titles: &'a HashMap<String, String>,
    /// Tools whose calls show, by name.
    pub open_tools: &'a HashSet<String>,
    pub closed: &'a HashSet<&'static str>,
    /// The facts the session met and its own; `None` until the replay
    /// is in.
    pub memory: Option<&'a Entity<crate::memory::MemoryPanel>>,
}

/// The inspector `width` wide, with a handle on its left edge that
/// resizes it.
pub fn render(d: &Details, view: &Entity<SessionView>, width: f32) -> AnyElement {
    let section = Section {
        closed: d.closed,
        view,
    };
    let summary = d.summary;
    let mut body = div()
        .px_5()
        .pb_6()
        .flex()
        .flex_col()
        .gap_4()
        .child(section.make("Description", None, description(d, view)))
        .child(section.make("Session", None, session(d.status, d.transcript, d.machine)))
        .children(
            d.transcript
                .state
                .plan
                .as_ref()
                .map(|p| section.make("Plan", None, plan(p))),
        )
        .children(
            d.label
                .filter(|l| !l.summary.is_empty() || !l.next.is_empty())
                .map(|l| section.make("Summary", None, about(l))),
        );
    if let Some(memory) = d.memory {
        let count = Some(d.transcript.memory.len()).filter(|n| *n > 0);
        let panel = div()
            .text_size(px(13.))
            .child(memory.clone())
            .into_any_element();
        body = body.child(section.make("Memory", count, vec![panel]));
    }
    if summary.activity.iter().any(|(_, ms)| *ms > 0) {
        body = body.child(section.make("Activity", None, vec![activity(summary)]));
    }
    if let Some(rows) = links(d, view) {
        let n = rows.len();
        body = body.child(section.make("Linked sessions", Some(n), rows));
    }
    if !summary.tools.is_empty() {
        body = body.child(section.make("Tools", Some(summary.tools.len()), tools(d, view)));
    }
    if !summary.files.is_empty() {
        body = body.child(section.make(
            "Files",
            Some(summary.files.len()),
            files(summary, &d.transcript.state.session.cwd),
        ));
    }
    let pane = div()
        .id("inspector")
        .size_full()
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .bg(theme::panel())
        .border_l_1()
        .border_color(theme::border())
        .child(drag_region("inspector-bar").h(px(theme::BAR)).flex_none())
        .child(body);
    div()
        .relative()
        .w(px(width))
        .h_full()
        .flex_none()
        .child(pane)
        .child(handle(width))
        .into_any_element()
}

/// What a drag of the inspector's edge carries: the width it started
/// from, which a fold keeps. It draws nothing under the pointer.
pub struct Resizing {
    pub from: f32,
}

impl Render for Resizing {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// The strip along the inspector's left edge: dragged, it resizes the
/// inspector, past a point hides it, and a double click sets it back.
fn handle(width: f32) -> impl IntoElement {
    div()
        .id("inspector-handle")
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(-3.))
        .w(px(6.))
        .flex()
        .justify_center()
        .cursor_col_resize()
        .group("inspector-handle")
        .on_mouse_down(gpui::MouseButton::Left, |e, _, cx| {
            cx.stop_propagation();
            if e.click_count == 2 {
                crate::layout::Panes::reset(cx);
                crate::layout::Panes::save(cx);
            }
        })
        .on_drag(Resizing { from: width }, |r, _, _, cx| {
            let from = r.from;
            cx.new(|_| Resizing { from })
        })
        .child(
            div()
                .w(px(2.))
                .h_full()
                .group_hover("inspector-handle", |b| b.bg(theme::border())),
        )
}

/// The session's latest plan: its title and progress, its goal, and its
/// steps.
fn plan(plan: &ev_protocol::Plan) -> Vec<AnyElement> {
    let mut rows = vec![
        div()
            .flex()
            .items_baseline()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::text())
                    .child(plan.title.clone()),
            )
            .child(
                div()
                    .ml_2()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(format!("{}/{}", plan.done(), plan.steps.len())),
            )
            .into_any_element(),
    ];
    if !plan.goal.is_empty() {
        rows.push(note(plan.goal.clone()));
    }
    let steps = plan
        .steps
        .iter()
        .map(|s| cards::plan_step(s).text_size(px(13.)));
    rows.push(div().flex().flex_col().children(steps).into_any_element());
    rows
}

/// What the session is for: a person's words or the label's, which a
/// click opens for editing, with where they came from; or the editor.
fn description(d: &Details, view: &Entity<SessionView>) -> Vec<AnyElement> {
    if let Some(naming) = d.describing {
        return describing(naming);
    }
    let edit = {
        let view = view.clone();
        move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
            view.update(cx, |view, cx| view.start_naming(Field::Description, cx));
        }
    };
    let Some(described) = &d.description else {
        return vec![
            clickable("describe")
                .mx(px(-6.))
                .px(px(6.))
                .py_0p5()
                .rounded_md()
                .text_color(theme::faint())
                .hover(|t| t.bg(theme::hover()).text_color(theme::muted()))
                .on_click(edit)
                .child("Add a description")
                .into_any_element(),
        ];
    };
    let text = clickable("description")
        .mx(px(-6.))
        .px(px(6.))
        .py_0p5()
        .rounded_md()
        .cursor_text()
        .text_color(theme::text())
        .hover(|t| t.bg(theme::hover()))
        .on_click(edit)
        .child(described.text.clone())
        .into_any_element();
    let origin = if described.edited {
        let view = view.clone();
        div()
            .flex()
            .items_center()
            .text_xs()
            .text_color(theme::faint())
            .child("Edited")
            .child(div().mx_1().child("\u{b7}"))
            .child(
                clickable("reset-description")
                    .text_color(theme::faint())
                    .hover(|t| t.text_color(theme::text()))
                    .on_click(move |_, _, cx| {
                        view.update(cx, |view, cx| view.reset_meta(Field::Description, cx));
                    })
                    .child("Reset to auto"),
            )
            .into_any_element()
    } else {
        note("Auto-generated")
    };
    vec![text, origin]
}

/// The description's editor, with its keys and why a save failed.
fn describing(naming: &Naming) -> Vec<AnyElement> {
    let border = if naming.error.is_some() {
        theme::danger()
    } else {
        theme::border()
    };
    let mut rows = vec![
        div()
            .mx(px(-6.))
            .px(px(6.))
            .py_1()
            .rounded_md()
            .bg(theme::raised())
            .border_1()
            .border_color(border)
            .text_color(theme::text())
            .when(naming.saving, |d| d.opacity(0.6))
            .child(naming.editor.clone())
            .into_any_element(),
        note(if naming.saving {
            "Saving"
        } else {
            "Enter to save \u{b7} Esc to cancel"
        }),
    ];
    if let Some(error) = &naming.error {
        rows.push(
            div()
                .text_xs()
                .text_color(theme::danger())
                .child(error.clone())
                .into_any_element(),
        );
    }
    rows
}

/// What the label routine wrote: the summary, then what is left.
fn about(label: &ev_client::Label) -> Vec<AnyElement> {
    let mut rows = vec![
        div()
            .text_color(theme::text())
            .child(label.summary.clone())
            .into_any_element(),
    ];
    if !label.next.is_empty() {
        rows.push(note(format!("Next: {}", label.next)));
    }
    rows.push(note("Auto-generated"));
    rows
}

fn session(status: &Status, t: &Transcript, machine: &str) -> Vec<AnyElement> {
    let s = &t.state;
    let settings = &s.session.settings;
    let mut rows = vec![
        state(status),
        fact(Icon::Server, machine.to_string()),
        fact(Icon::Folder, tilde(&s.session.cwd)),
        note(
            [
                settings.model.as_str(),
                settings.effort.as_str(),
                "·",
                settings.permissions.as_str(),
            ]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        ),
    ];
    let mut detail = Vec::new();
    if let Some(created) = s.session.created {
        detail.push(format!(
            "Started {}",
            theme::local(created, "%b %-d, %H:%M")
        ));
    }
    detail.push(short(&s.session.id).to_string());
    rows.push(note(detail.join(" · ")));
    rows
}

/// A path under the home directory, written from `~`.
pub fn tilde(path: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match path.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// The most segments the activity bar draws; a long session has
/// thousands of stretches, far more than the bar has pixels.
const SEGMENTS: usize = 120;

/// Stretches of time folded into at most `n` equal slices of the whole,
/// each the kind that took most of it, with neighbors of one kind joined:
/// shares of the bar that add up to one.
fn segments(stretches: &[(Activity, i64)], n: usize) -> Vec<(Activity, f32)> {
    let total: i64 = stretches.iter().map(|(_, ms)| *ms).sum();
    if total <= 0 || n == 0 {
        return Vec::new();
    }
    #[allow(clippy::cast_precision_loss)] // shares of a bar need no precision
    let slice = total as f64 / n as f64;
    let mut out: Vec<(Activity, f32)> = Vec::new();
    let (mut stretch, mut used) = (0, 0.0_f64);
    for _ in 0..n {
        // time of each kind within this slice.
        let (mut model, mut tools, mut left) = (0.0_f64, 0.0_f64, slice);
        while left > 1e-9 && stretch < stretches.len() {
            let (kind, ms) = stretches[stretch];
            #[allow(clippy::cast_precision_loss)]
            let rest = ms as f64 - used;
            let take = rest.min(left);
            match kind {
                Activity::Model => model += take,
                Activity::Tools => tools += take,
            }
            left -= take;
            used += take;
            #[allow(clippy::cast_precision_loss)]
            if used >= ms as f64 - 1e-9 {
                stretch += 1;
                used = 0.0;
            }
        }
        let kind = if tools > model {
            Activity::Tools
        } else {
            Activity::Model
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let share = 1.0 / n as f32;
        match out.last_mut() {
            Some((last, part)) if *last == kind => *part += share,
            _ => out.push((kind, share)),
        }
    }
    out
}

fn activity(summary: &Summary) -> AnyElement {
    let total: i64 = summary.activity.iter().map(|(_, ms)| ms).sum();
    let share = |kind: Activity| -> f32 {
        let part: i64 = summary
            .activity
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, ms)| ms)
            .sum();
        #[allow(clippy::cast_precision_loss)] // a share of a bar needs no precision
        let share = part as f32 / total.max(1) as f32;
        share
    };
    let mut bar = div()
        .flex()
        .h(px(4.))
        .rounded_full()
        .overflow_hidden()
        .bg(theme::hover());
    for (kind, part) in segments(&summary.activity, SEGMENTS) {
        let color = match kind {
            Activity::Model => theme::model(),
            Activity::Tools => theme::tool(),
        };
        bar = bar.child(div().h_full().w(relative(part)).bg(color));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a percentage
    let percent = |kind| (share(kind) * 100.).round() as u32;
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .pt_1()
        .child(bar)
        .child(note(format!(
            "Model {}% · tools {}% · {}",
            percent(Activity::Model),
            percent(Activity::Tools),
            theme::duration(total)
        )))
        .into_any_element()
}

/// The children this session started, by title.
fn links(d: &Details, view: &Entity<SessionView>) -> Option<Vec<AnyElement>> {
    let on = |m: &str| {
        if m.is_empty() {
            d.machine.to_string()
        } else {
            m.to_string()
        }
    };
    // the parent shows in the breadcrumbs.
    let mut rows = Vec::new();
    for (index, (child_machine, session, status)) in d.summary.children.iter().enumerate() {
        let id = format!("child-{index}");
        rows.push(link(
            d,
            view,
            &id,
            (on(child_machine), session.clone()),
            status,
        ));
    }
    (!rows.is_empty()).then_some(rows)
}

fn link(
    d: &Details,
    view: &Entity<SessionView>,
    id: &str,
    (machine, session): (String, String),
    note: &str,
) -> AnyElement {
    let view = view.clone();
    let title = d
        .titles
        .get(&session)
        .filter(|t| !t.is_empty())
        .cloned()
        .unwrap_or_else(|| short(&session).to_string());
    let detail = if machine == d.machine {
        note.to_string()
    } else {
        format!("{machine} · {note}")
    };
    clickable(ElementId::Name(id.to_string().into()))
        .flex()
        .items_center()
        .h(px(24.))
        .px_2()
        .mx(px(-8.))
        .rounded_md()
        .hover(|link| link.bg(theme::hover()))
        .on_click(move |_, _, cx| {
            let (machine, session) = (machine.clone(), session.clone());
            view.update(cx, |_, cx| cx.emit(OpenSession { machine, session }));
        })
        .child(icons::icon(Icon::Users, 13., theme::faint()))
        .child(div().ml_2().flex_1().min_w_0().truncate().child(title))
        .child(
            div()
                .ml_2()
                .flex_none()
                .text_xs()
                .text_color(theme::faint())
                .child(detail),
        )
        .into_any_element()
}

/// Each tool with how often it ran; a click lists its calls, and a call
/// jumps to its place in the transcript.
fn tools(d: &Details, view: &Entity<SessionView>) -> Vec<AnyElement> {
    let mut rows = Vec::new();
    for (name, count) in &d.summary.tools {
        let open = d.open_tools.contains(name);
        let toggle = view.clone();
        let tool = name.clone();
        rows.push(
            clickable(ElementId::Name(format!("tool-{name}").into()))
                .flex()
                .items_center()
                .h(px(24.))
                .px_2()
                .mx(px(-8.))
                .rounded_md()
                .hover(|r| r.bg(theme::hover()))
                .on_click(move |_, _, cx| {
                    let tool = tool.clone();
                    toggle.update(cx, |v, cx| v.toggle_tool(tool, cx));
                })
                .child(div().text_color(theme::muted()).child(name.clone()))
                .child(div().flex_1())
                .child(
                    div()
                        .mr_1p5()
                        .text_color(theme::faint())
                        .child(count.to_string()),
                )
                .child(icons::icon(
                    if open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    12.,
                    theme::faint(),
                ))
                .into_any_element(),
        );
        if open {
            rows.push(calls(d, view, name));
        }
    }
    rows
}

/// The calls of one tool, in order, each a jump into the transcript.
fn calls(d: &Details, view: &Entity<SessionView>, name: &str) -> AnyElement {
    let mut list = div()
        .ml(px(2.))
        .pl(px(10.))
        .border_l_1()
        .border_color(theme::border())
        .flex()
        .flex_col();
    for (entry, e) in d.transcript.entries.iter().enumerate() {
        let ev_protocol::Entry::Turn(turn) = e else {
            continue;
        };
        for (item, it) in turn.items.iter().enumerate() {
            let ev_protocol::Item::Tool(tool) = it else {
                continue;
            };
            if tool.call.name != name {
                continue;
            }
            let failed = tool.result.as_ref().is_some_and(|r| r.failed);
            let view = view.clone();
            list = list.child(
                clickable(ElementId::Name(format!("call-{entry}-{item}").into()))
                    .flex()
                    .items_center()
                    .h(px(22.))
                    .px_2()
                    .mx(px(-8.))
                    .rounded_md()
                    .text_xs()
                    .hover(|r| r.bg(theme::hover()))
                    .on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| v.jump((entry, item), cx));
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(name == "shell", |t| t.font_family(theme::MONO))
                            .text_color(if failed {
                                theme::danger()
                            } else {
                                theme::muted()
                            })
                            .child(crate::tools::hint(&tool.call)),
                    )
                    .child(
                        div()
                            .ml_2()
                            .flex_none()
                            .text_color(theme::faint())
                            .child(theme::local(tool.time, "%H:%M")),
                    ),
            );
        }
    }
    list.into_any_element()
}

/// Each file as its directory, faint, then its name, so that the name
/// stays in view when the path is long.
fn files(summary: &Summary, cwd: &str) -> Vec<AnyElement> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_of_stretches_draw_as_a_few_segments() {
        let stretches: Vec<_> = (0..8000)
            .map(|i| {
                if i % 2 == 0 {
                    (Activity::Model, 900)
                } else {
                    (Activity::Tools, 100)
                }
            })
            .collect();
        let bar = segments(&stretches, 120);
        assert!(bar.len() <= 120);
        let sum: f32 = bar.iter().map(|(_, p)| p).sum();
        assert!((sum - 1.0).abs() < 1e-3, "shares add up to {sum}");
        // one long tool stretch in the middle keeps its place and size.
        let mixed = [
            (Activity::Model, 500),
            (Activity::Tools, 1000),
            (Activity::Model, 500),
        ];
        let bar = segments(&mixed, 100);
        assert_eq!(bar.len(), 3);
        assert!((bar[1].1 - 0.5).abs() < 0.02);
    }
}
