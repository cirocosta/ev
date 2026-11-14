//! The right pane: details of the selected session.

pub(crate) mod milestones;

use std::collections::{HashMap, HashSet};

use ev_gui::{
    AnyElement, App, AvailableSpace, Bounds, Div, ElementId, Entity, FontWeight, IntoElement,
    ParentElement, Pixels, SharedString, Styled, Window, div, point, prelude::*, px, relative,
    size,
};
use ev_protocol::Transcript;

use crate::attention::{self, Status};
use crate::cards::{self, clickable, row_button};
use crate::composer::Stand;
use crate::icons::{self, Icon};
use crate::session::labelling::SUMMARY;
use crate::session::{Described, Field, Naming, OpenSession, SessionView, Surface, short};
use crate::summary::{Activity, Bar, Summary};
use crate::{markdown, theme};

/// The sections that start folded. The rest read top down: what the
/// session is for, where it stands and runs, then its plan.
pub const FOLDED: [&str; 4] = ["Linked sessions", "Tools", "Files", "Skills"];

/// The skills one group lists before it counts the rest, so a huge
/// catalog stays a short panel.
const SKILLS_SHOWN: usize = 50;

/// How high a tool's call is in its list.
const CALL_ROW: f32 = 22.;

/// A section the reader can fold: a small header with its count and a
/// disclosure at the right, then its rows.
struct Section<'a> {
    closed: &'a HashSet<&'static str>,
    view: &'a Entity<SessionView>,
    /// Whether the Plan (or Summary) header shows its refresh control, and whether
    /// a refresh runs.
    summary_refresh: Option<bool>,
    /// Whether a person set the title, which a Summary refresh keeps.
    custom_title: bool,
}

impl Section<'_> {
    /// Builds the rows only when the section is open.
    fn make(
        &self,
        title: &'static str,
        count: Option<usize>,
        rows: impl FnOnce() -> Vec<AnyElement>,
    ) -> Div {
        let open = !self.closed.contains(title);
        let view = self.view.clone();
        let header = row_button(ElementId::Name(format!("section-{title}").into()), 24.)
            .debug_selector(move || format!("section-{title}"))
            .text_xs()
            .text_color(theme::muted())
            .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_section(title, cx)))
            .child(div().font_weight(FontWeight::MEDIUM).child(title))
            .children(count.map(|n| {
                div()
                    .ml_1p5()
                    .text_color(theme::faint())
                    .child(n.to_string())
            }))
            .child(div().flex_1())
            .when(title == "Plan" || title == "Summary", |header| {
                header
                    .on_hover(SessionView::hover_refresh(SUMMARY, self.view))
                    .children(self.summary_refresh.map(|pending| {
                        SessionView::refresh_label_button(
                            SUMMARY,
                            pending,
                            self.custom_title,
                            false,
                            self.view,
                        )
                    }))
            })
            .child(icons::icon(Icon::chevron(open), 12., theme::faint()));
        let section = div().flex().flex_col().child(header);
        if open {
            section.child(
                div()
                    .pt_1p5()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .text_size(px(13.))
                    .children(rows()),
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
        ev_gui::HighlightStyle {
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
        .child(ev_gui::StyledText::new(line).with_highlights([word]));
    div()
        .debug_selector(|| "session-state".into())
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
    pub goal_blocks: &'a [markdown::Block],
    pub plan_draft: Option<AnyElement>,
    pub transcript: &'a Transcript,
    pub summary: &'a Summary,
    /// The state, first of the session's facts.
    pub status: &'a Status,
    /// The resolved title and description, and the active editor.
    pub title: Described,
    pub description: Option<Described>,
    pub naming: Option<&'a Naming>,
    pub label: Option<&'a ev_client::Label>,
    pub summary_refresh: Option<bool>,
    pub machine: &'a str,
    /// Session titles by id, for linked sessions.
    pub titles: &'a HashMap<String, String>,
    /// Tools whose calls show, by name.
    pub open_tools: &'a HashSet<String>,
    pub closed: &'a HashSet<&'static str>,
    /// The facts the session met and its own; `None` until the replay
    /// is in.
    pub memory: Option<&'a Entity<crate::memory::MemoryPanel>>,
    /// The voice's line, while the voice is on this session.
    pub voice: Option<AnyElement>,
}

/// An explicit session goal is not generated progress or a plan's goal.
pub(crate) fn goal_objective(transcript: &Transcript) -> Option<&str> {
    transcript
        .state
        .goal
        .as_ref()
        .filter(|goal| goal.status != "cleared" && !goal.objective.trim().is_empty())
        .map(|goal| goal.objective.as_str())
}

/// parsed scope follows the goal's identity and content, not its turn status.
#[derive(Default)]
pub(crate) struct GoalMarkdown {
    key: Option<(String, u64, String)>,
    blocks: Vec<markdown::Block>,
    #[cfg(test)]
    parses: usize,
}

impl GoalMarkdown {
    pub(crate) fn blocks(&mut self, goal: Option<&ev_protocol::Goal>) -> &[markdown::Block] {
        let goal = goal.filter(|g| g.status != ev_protocol::GOAL_CLEARED);
        if let Some(goal) = goal {
            if !self.key.as_ref().is_some_and(|(id, since, content)| {
                id == &goal.id && *since == goal.since && content == &goal.objective
            }) {
                self.blocks = markdown::parse(&goal.objective);
                self.key = Some((goal.id.clone(), goal.since, goal.objective.clone()));
                #[cfg(test)]
                {
                    self.parses += 1;
                }
            }
        } else {
            self.key = None;
            self.blocks.clear();
        }
        &self.blocks
    }
}

/// a formal objective wins over editable purpose metadata.
fn goal(d: &Details, view: &Entity<SessionView>) -> Vec<AnyElement> {
    let Some(goal) = d
        .transcript
        .state
        .goal
        .as_ref()
        .filter(|_| goal_objective(d.transcript).is_some())
    else {
        return metadata(Field::Description, d.description.as_ref(), d.naming, view);
    };
    let stand = Stand::of(goal, d.transcript.state.turn.is_some());
    let (word, color) = stand.look();
    let controls = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .when(stand.active() || stand == Stand::Paused, |row| {
            let (action, label) = if stand == Stand::Paused {
                ("resume", "Resume")
            } else {
                ("pause", "Pause")
            };
            row.child(action_button(action, label, view))
                .child(action_button("edit", "Edit", view))
        })
        .child(action_button("clear", "Clear", view));
    vec![
        div()
            .debug_selector(|| "inspector-goal-status".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .min_w_0()
            .child(
                div()
                    .text_color(color)
                    .font_weight(FontWeight::MEDIUM)
                    .child(word),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(format!("Turn {} of {}", goal.used, goal.budget)),
            )
            .into_any_element(),
        controls.into_any_element(),
        div()
            .debug_selector(|| "inspector-goal-objective".into())
            .min_w_0()
            .text_color(theme::text())
            .child(markdown::render(
                d.goal_blocks,
                &markdown::Diagrams::default(),
            ))
            .into_any_element(),
    ]
}

pub(crate) fn action_button(
    action: &'static str,
    label: &'static str,
    view: &Entity<SessionView>,
) -> ev_gui::Stateful<Div> {
    let view = view.clone();
    clickable(ElementId::Name(format!("goal/{action}").into()))
        .debug_selector(move || format!("goal-{action}"))
        .focusable()
        .tab_index(0)
        .focus(|s| s.bg(theme::hover()).text_color(theme::text()))
        .on_key_down(ev_view_ui::controls::plain_tab_navigation)
        .h(px(22.))
        .px_2()
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(12.))
        .text_color(theme::muted())
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
        .on_click(move |_, window, cx| {
            view.update(cx, |view, cx| view.goal_action(action, window, cx));
        })
        .child(label)
}

/// The scrollable Details body; the session owns the tab bar and resize edge.
pub fn render(mut d: Details, view: &Entity<SessionView>) -> AnyElement {
    let voice = d.voice.take();
    let plan_draft = d.plan_draft.take();
    let d = &d;
    let section = Section {
        closed: d.closed,
        view,
        summary_refresh: d.summary_refresh,
        custom_title: d.title.edited,
    };
    let summary = d.summary;
    let mut body = div()
        .px_5()
        .pb_8()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_5()
        .child(
            div()
                .debug_selector(|| "inspector-overview".into())
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1p5()
                .text_size(px(13.))
                .children(metadata(Field::Title, Some(&d.title), d.naming, view))
                .children(session_primary(d, voice))
                .children(session_details(d, view)),
        )
        .child(section.make("Goal", None, || goal(d, view)))
        .children({
            d.label
                .filter(|l| !l.summary.is_empty() || !l.next.is_empty())
                .map(|label| {
                    section.make("Summary", None, || {
                        about(label, d.transcript.state.source_seq())
                    })
                })
        })
        .children(d.label.and_then(|label| {
            milestones::render(
                label,
                d.transcript,
                d.closed.contains(milestones::HISTORY),
                view,
            )
        }))
        .children(
            (d.transcript.state.plan.is_some() || d.transcript.state.planning.is_some())
                .then(|| section.make("Plan", None, || planning_rows(d, plan_draft))),
        )
        .child(section.make(
            "Instructions",
            Some(d.transcript.instructions().1.len()).filter(|n| *n > 0),
            || vec![instruction_button(view)],
        ));
    if let Some(memory) = d.memory {
        let count = Some(d.transcript.memory.len()).filter(|n| *n > 0);
        body = body.child(section.make("Memory", count, || {
            vec![
                div()
                    .text_size(px(13.))
                    .child(memory.clone())
                    .into_any_element(),
            ]
        }));
    }
    if !summary.activity.is_empty() {
        body = body.child(section.make("Activity", None, || vec![activity(summary)]));
    }
    let children = summary.children.len();
    if children > 0 {
        body = body.child(section.make("Linked sessions", Some(children), || links(d, view)));
    }
    if !summary.tools.is_empty() {
        body = body.child(section.make("Tools", Some(summary.tools.len()), || tools(d, view)));
    }
    if !summary.files.is_empty() {
        body = body.child(section.make("Files", Some(summary.files.len()), || {
            files(summary, &d.transcript.state.session.cwd)
        }));
    }
    let (root, catalog) = d.transcript.skills();
    if !catalog.is_empty() {
        body = body.child(section.make("Skills", Some(catalog.len()), || skills(root, catalog)));
    }
    div()
        .id("inspector-details")
        .debug_selector(|| "inspector-details".into())
        .size_full()
        .overflow_y_scroll()
        .pt_3()
        .child(body)
        .into_any_element()
}

fn instruction_button(view: &Entity<SessionView>) -> AnyElement {
    let owner = view.clone();
    row_button("inspect-session-prompt", 24.)
        .text_color(theme::muted())
        .on_click(move |_, window, cx| {
            owner.update(cx, |v, cx| {
                v.inspect_prompt(None, crate::session::prompts::Page::Sources, window, cx);
            });
        })
        .child("Inspect loaded context and prompt")
        .into_any_element()
}

/// What a drag of the inspector's edge carries: the width it started
/// from, which a fold keeps. It draws nothing under the pointer.
#[derive(Clone)]
pub struct Resizing {
    pub from: f32,
}

impl Render for Resizing {
    fn render(
        &mut self,
        _: &mut ev_gui::Window,
        _: &mut ev_gui::Context<Self>,
    ) -> impl IntoElement {
        ev_gui::Empty
    }
}

fn planning_rows(d: &Details, draft: Option<AnyElement>) -> Vec<AnyElement> {
    let mut rows = d
        .transcript
        .state
        .plan
        .as_ref()
        .map(plan_rows)
        .unwrap_or_default();
    rows.extend(draft);
    rows
}

/// The session's latest plan: its title, progress, goal, and steps.
fn plan_rows(plan: &ev_protocol::Plan) -> Vec<AnyElement> {
    let mut rows = vec![
        div()
            .debug_selector(|| "plan-title".into())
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
    rows.push(
        div()
            .debug_selector(|| "plan-steps".into())
            .flex()
            .flex_col()
            .children(steps)
            .into_any_element(),
    );
    rows
}

/// A title or description, its origin and reset, or its in-place editor.
fn metadata(
    field: Field,
    value: Option<&Described>,
    naming: Option<&Naming>,
    view: &Entity<SessionView>,
) -> Vec<AnyElement> {
    if let Some(naming) = naming.filter(|n| n.field == field && n.surface == Surface::Inspector) {
        return naming_editor(naming);
    }
    let edit = {
        let view = view.clone();
        move |_: &ev_gui::ClickEvent, _: &mut ev_gui::Window, cx: &mut ev_gui::App| {
            view.update(cx, |view, cx| {
                view.start_naming(field, Surface::Inspector, cx);
            });
        }
    };
    let Some(described) = value else {
        return vec![
            clickable(ElementId::Name(format!("add-{}", field.noun()).into()))
                .mx(px(-6.))
                .px(px(6.))
                .py_0p5()
                .rounded_md()
                .text_color(theme::faint())
                .hover(|t| t.bg(theme::hover()).text_color(theme::muted()))
                .on_click(edit)
                .child(if field == Field::Description {
                    "Set a goal".to_string()
                } else {
                    format!("Add a {}", field.noun())
                })
                .into_any_element(),
        ];
    };
    let text = clickable(field.noun())
        .min_w_0()
        .overflow_hidden()
        .debug_selector(move || format!("inspector-{}", field.noun()))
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
                clickable(ElementId::Name(format!("reset-{}", field.noun()).into()))
                    .text_color(theme::faint())
                    .hover(|t| t.text_color(theme::text()))
                    .on_click(move |_, _, cx| {
                        view.update(cx, |view, cx| view.reset_meta(field, cx));
                    })
                    .child("Reset to auto"),
            )
            .into_any_element()
    } else {
        note(if field == Field::Title {
            "Automatic"
        } else {
            "Auto-generated"
        })
    };
    vec![text, origin]
}

/// The metadata editor, with its keys and why a save failed.
fn naming_editor(naming: &Naming) -> Vec<AnyElement> {
    let border = if naming.error.is_some() {
        theme::danger()
    } else {
        theme::border()
    };
    let mut rows = vec![
        div()
            .debug_selector(|| "inspector-naming".into())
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
fn about(label: &ev_client::Label, source_seq: u64) -> Vec<AnyElement> {
    let mut rows = vec![
        div()
            .debug_selector(|| "plan-summary".into())
            .text_color(theme::text())
            .child(label.summary.clone())
            .into_any_element(),
    ];
    if !label.next.is_empty() {
        rows.push(note(format!("Next: {}", label.next)));
    }
    if label.through > 0 && source_seq > label.through {
        rows.push(
            div()
                .debug_selector(|| "companion-stale".into())
                .text_xs()
                .text_color(theme::faint())
                .child("Auto-generated · New activity since summary")
                .into_any_element(),
        );
    } else {
        rows.push(note("Auto-generated"));
    }
    rows
}

/// Source order is authoritative, even when host clocks move backwards.
pub(crate) fn recent_milestones(
    label: &ev_client::Label,
    expanded: bool,
) -> Vec<&ev_protocol::Milestone> {
    let mut milestones: Vec<_> = label.timeline.iter().collect();
    milestones.sort_by_key(|m| std::cmp::Reverse(m.seq));
    if !expanded {
        milestones.truncate(4);
    }
    milestones
}

fn session_primary(d: &Details, voice: Option<AnyElement>) -> Vec<AnyElement> {
    let s = &d.transcript.state;
    let settings = &s.session.settings;
    let mut rows = vec![state(d.status)];
    rows.extend(voice);
    rows.extend([
        fact(Icon::Server, d.machine.to_string()),
        workspace(
            s.session
                .pod
                .as_ref()
                .map_or(s.session.cwd.as_str(), |pod| pod.workspace(&s.session.cwd)),
            d.machine,
        ),
        div()
            .debug_selector(|| "session-settings".into())
            .min_w_0()
            .line_clamp(3)
            .text_xs()
            .text_color(theme::faint())
            .child(
                [
                    settings.provider.as_str(),
                    settings.model.as_str(),
                    settings.effort.as_str(),
                ]
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
            )
            .into_any_element(),
        div()
            .debug_selector(|| "session-permissions".into())
            .text_xs()
            .text_color(theme::faint())
            .child(format!("Permissions: {}", settings.permissions))
            .into_any_element(),
    ]);
    rows
}

fn session_details(d: &Details, view: &Entity<SessionView>) -> Vec<AnyElement> {
    let s = &d.transcript.state;
    let view = view.clone();
    let mut rows = vec![session_identity(&s.session, move |cx| {
        view.update(cx, SessionView::open_session_journal);
    })];
    // usage stays secondary to the session's live context.
    let turns = d.transcript.turn_count();
    if turns > 0 {
        let mut line = format!(
            "{turns} {} · {} in · {} out",
            if turns == 1 { "turn" } else { "turns" },
            theme::tokens(s.usage.input_tokens),
            theme::tokens(s.usage.output_tokens)
        );
        if let Some(cost) = theme::cost(s.usage.cost_usd) {
            line = format!("{line} · {cost}");
        }
        rows.push(
            div()
                .debug_selector(|| "session-usage".into())
                .child(note(line))
                .into_any_element(),
        );
    }
    // what the label companion's calls used, which the totals leave out.
    let companion = crate::cards::companion_usage(&s.companion_usage, theme::tokens);
    if !companion.is_empty() {
        rows.push(
            div()
                .debug_selector(|| "session-companion-usage".into())
                .flex()
                .flex_col()
                .children(companion.into_iter().map(note))
                .into_any_element(),
        );
    }
    rows
}

/// when the session started, then its short id: one text whose id
/// alone opens the backing journal in the regular file editor.
fn session_identity(
    session: &ev_protocol::Session,
    open: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let short = short(&session.id);
    let line = match session.created {
        Some(created) => format!(
            "Started {} \u{b7} {short}",
            theme::local(created, "%b %-d, %H:%M")
        ),
        None => short.to_string(),
    };
    let ids = line.len() - short.len()..line.len();
    let tint = ev_gui::HighlightStyle {
        color: Some(theme::muted().into()),
        ..Default::default()
    };
    let text = ev_gui::StyledText::new(line).with_highlights([(ids.clone(), tint)]);
    div()
        .debug_selector(|| "session-id".into())
        .text_xs()
        .text_color(theme::faint())
        .child(ev_gui::InteractiveText::new("session-id", text).on_click(
            vec![ids],
            move |_, _, cx| {
                open(cx);
            },
        ))
        .into_any_element()
}

/// a compact workspace label that copies the full path.
fn workspace(cwd: &str, machine: &str) -> AnyElement {
    let path = cwd.to_string();
    let available = !cwd.is_empty();
    let hint = if available {
        format!("Copy {cwd} on {machine}")
    } else {
        "Session directory unavailable".into()
    };
    clickable("session-workspace")
        .debug_selector(|| "session-workspace".into())
        .min_w_0()
        .rounded_md()
        .tooltip(move |_, cx| cx.new(|_| TextTip(hint.clone())).into())
        .when(!available, |row| row.opacity(0.5).cursor_default())
        .when(available, |row| {
            row.hover(|row| row.bg(theme::hover()))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(path.clone()));
                })
        })
        .child(fact(
            Icon::Folder,
            if available {
                tilde(cwd)
            } else {
                "Directory unavailable".into()
            },
        ))
        .into_any_element()
}

/// A UI path relative to its owning session, with home shortening outside
/// it. Plain string work: it runs for every labelled path of a frame.
pub fn workspace_path(path: &str, cwd: &str) -> String {
    if !cwd.starts_with('/') || path.is_empty() {
        return tilde(path);
    }
    if !path.starts_with('/') {
        let kept =
            matches!(path, "." | "..") || ["./", "../", "~/"].iter().any(|p| path.starts_with(p));
        return if kept {
            path.to_string()
        } else {
            format!("./{path}")
        };
    }
    // a prefix counts only at a directory boundary.
    match path.strip_prefix(cwd.trim_end_matches('/')) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => match rest.trim_matches('/') {
            "" => ".".to_string(),
            rest => format!("./{rest}"),
        },
        _ => tilde(path),
    }
}

/// A path under the home directory, written from `~`.
pub fn tilde(path: &str) -> String {
    static HOME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let home = HOME.get_or_init(|| std::env::var("HOME").unwrap_or_default());
    tilde_in(path, home)
}

fn tilde_in(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some(rest) if home.starts_with('/') && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_string(),
    }
}

fn activity(summary: &Summary) -> AnyElement {
    let Bar {
        segments,
        model_ms,
        tools_ms,
    } = summary.bar();
    let total = model_ms + tools_ms;
    let mut bar = div()
        .flex()
        .h(px(4.))
        .rounded_full()
        .overflow_hidden()
        .bg(theme::hover());
    for &(kind, part) in segments {
        let color = match kind {
            Activity::Model => theme::model(),
            Activity::Tools => theme::tool(),
        };
        bar = bar.child(div().h_full().w(relative(part)).bg(color));
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )] // a percentage
    let percent = |part: i64| (part as f32 / total.max(1) as f32 * 100.).round() as u32;
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .pt_1()
        .child(bar)
        .child(note(format!(
            "Model {}% · tools {}% · {}",
            percent(*model_ms),
            percent(*tools_ms),
            theme::duration(total)
        )))
        .into_any_element()
}

/// The children this session started, by title.
fn links(d: &Details, view: &Entity<SessionView>) -> Vec<AnyElement> {
    let on = |m: &str| {
        if m.is_empty() {
            d.machine.to_string()
        } else {
            m.to_string()
        }
    };
    // the parent shows in the breadcrumbs.
    d.summary
        .children
        .iter()
        .enumerate()
        .map(|(index, (child_machine, session, status))| {
            let id = format!("child-{index}");
            link(d, view, &id, (on(child_machine), session.clone()), status)
        })
        .collect()
}

fn link(
    d: &Details,
    view: &Entity<SessionView>,
    id: &str,
    (machine, session): crate::SessionKey,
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
    row_button(ElementId::Name(id.to_string().into()), 24.)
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
            row_button(ElementId::Name(format!("tool-{name}").into()), 24.)
                .on_click(move |_, _, cx| {
                    let tool = tool.clone();
                    toggle.update(cx, |v, cx| v.toggle_tool(tool, cx));
                })
                .child(
                    div()
                        .text_color(theme::muted())
                        .child(crate::tools::tool_label(name)),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .mr_1p5()
                        .text_color(theme::faint())
                        .child(count.to_string()),
                )
                .child(icons::icon(Icon::chevron(open), 12., theme::faint()))
                .into_any_element(),
        );
        if open {
            rows.push(calls(d, view, name));
        }
    }
    rows
}

/// The calls of one tool, in order, each a jump into the transcript. A
/// long session has thousands and a wheel event renders the inspector, so
/// the list takes its full height and builds only the rows in view.
fn calls(d: &Details, view: &Entity<SessionView>, name: &str) -> AnyElement {
    let count = d
        .transcript
        .entries
        .iter()
        .filter_map(|entry| match entry {
            ev_protocol::Entry::Turn(turn) => Some(&turn.items),
            _ => None,
        })
        .flatten()
        .filter(|item| matches!(item, ev_protocol::Item::Tool(tool) if tool.call.name == name))
        .count();
    let (view, name) = (view.clone(), name.to_owned());
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)] // whole rows
    #[allow(clippy::cast_sign_loss)] // clamped at zero
    let prepaint = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
        let mask = window.content_mask().bounds;
        let first = (((mask.top() - bounds.top()) / px(CALL_ROW)).floor().max(0.)) as usize;
        let end = (((mask.bottom() - bounds.top()) / px(CALL_ROW))
            .ceil()
            .max(0.)) as usize;
        let transcript = view.read(cx).inspected_transcript();
        let rows = call_rows(transcript, &view, &name, first..end);
        let mut rows = div()
            .w_full()
            .flex()
            .flex_col()
            .children(rows)
            .into_any_element();
        rows.layout_as_root(
            size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::MinContent,
            ),
            window,
            cx,
        );
        let top = bounds.top() + px(CALL_ROW * first as f32);
        rows.prepaint_at(point(bounds.left(), top), window, cx);
        rows
    };
    #[allow(clippy::cast_precision_loss)] // whole rows
    let height = px(CALL_ROW * count as f32);
    div()
        .ml(px(2.))
        .pl(px(10.))
        .border_l_1()
        .border_color(theme::border())
        .child(
            ev_gui::canvas(prepaint, |_, mut rows, window, cx| rows.paint(window, cx))
                .w_full()
                .h(height),
        )
        .into_any_element()
}

/// The rows of the `shown` calls of tool `name`.
fn call_rows(
    transcript: &Transcript,
    view: &Entity<SessionView>,
    name: &str,
    shown: std::ops::Range<usize>,
) -> Vec<AnyElement> {
    let mut rows = Vec::new();
    let mut at = 0;
    let mut scope = transcript.state.session.cwd.as_str();
    for (entry, e) in transcript.entries.iter().enumerate() {
        let ev_protocol::Entry::Turn(turn) = e else {
            continue;
        };
        for (item, it) in turn.items.iter().enumerate() {
            let ev_protocol::Item::Tool(tool) = it else {
                continue;
            };
            // a general session can inspect a checkout outside its own directory.
            // use only an explicit recorded scope, never a guessed checkout root.
            if tool.call.name == "shell"
                && tool
                    .call
                    .arguments
                    .get("action")
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|action| action.is_empty() || action == "run")
                && let Some(cwd) = tool
                    .call
                    .arguments
                    .get("cwd")
                    .and_then(serde_json::Value::as_str)
                && cwd.starts_with('/')
            {
                scope = cwd;
            }
            if tool.call.name != name {
                continue;
            }
            at += 1;
            if at > shown.end {
                return rows;
            }
            if at <= shown.start {
                continue;
            }
            let failed = tool.result.as_ref().is_some_and(|r| r.failed);
            let hint = scoped_call_hint(tool, &transcript.state.session.cwd, scope);
            let original = crate::tools::exact_hint(&tool.call);
            let view = view.clone();
            rows.push(
                row_button(
                    ElementId::Name(format!("call-{entry}-{item}").into()),
                    CALL_ROW,
                )
                .debug_selector(move || format!("call-{entry}-{item}"))
                .text_xs()
                .tooltip(move |_, cx| cx.new(|_| TextTip(original.clone())).into())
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
                        .child(hint),
                )
                .child(
                    div()
                        .ml_2()
                        .flex_none()
                        .text_color(theme::faint())
                        .child(theme::local(tool.time, "%H:%M")),
                )
                .into_any_element(),
            );
        }
    }
    rows
}

struct TextTip(String);

impl ev_gui::Render for TextTip {
    fn render(
        &mut self,
        _: &mut ev_gui::Window,
        _: &mut ev_gui::Context<Self>,
    ) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .max_w(px(640.))
            .rounded_sm()
            .bg(theme::raised())
            .text_xs()
            .text_color(theme::text())
            .child(self.0.clone())
    }
}

fn scoped_call_hint(tool: &ev_protocol::ToolCallItem, session: &str, scope: &str) -> String {
    let path = tool
        .call
        .arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let own = tool
        .call
        .arguments
        .get("cwd")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let root = [session, own, scope]
        .into_iter()
        .find(|root| root.starts_with('/') && std::path::Path::new(path).starts_with(root))
        .unwrap_or(session);
    crate::tools::display_hint_in(tool, root)
}

/// Each file as its directory, faint, then its name, so that the name
/// stays in view when the path is long.
fn files(summary: &Summary, cwd: &str) -> Vec<AnyElement> {
    summary
        .files
        .iter()
        .map(|(path, touch)| {
            let path = workspace_path(path, cwd);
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

/// The catalog the agent was offered, not what it used: the project's
/// skills, then the global ones, each a name and its description that
/// copies the skill's path.
fn skills(root: &str, catalog: &[ev_protocol::Skill]) -> Vec<AnyElement> {
    let mut rows = Vec::new();
    for (group, entries) in crate::skills::split(root, catalog) {
        if entries.is_empty() {
            continue;
        }
        rows.push(
            div()
                .pt_1()
                .flex()
                .text_xs()
                .text_color(theme::faint())
                .child(group.label())
                .child(div().ml_1p5().child(entries.len().to_string()))
                .into_any_element(),
        );
        let more = entries.len().saturating_sub(SKILLS_SHOWN);
        rows.extend(
            entries
                .into_iter()
                .take(SKILLS_SHOWN)
                .enumerate()
                .map(|(ix, entry)| skill(cards::hashed(group.label(), ix), entry)),
        );
        if more > 0 {
            rows.push(note(format!("{more} more")));
        }
    }
    rows
}

fn skill(id: ElementId, skill: &ev_protocol::Skill) -> AnyElement {
    let path = skill.path.clone();
    // one text, so the line ends in an ellipsis at the pane's edge.
    let mut line = String::with_capacity(skill.name.len() + 2 + skill.description.len());
    line.push_str(&skill.name);
    if !skill.description.is_empty() {
        line.push_str("  ");
        line.push_str(&skill.description);
    }
    let name = (
        0..skill.name.len(),
        ev_gui::HighlightStyle {
            color: Some(theme::muted().into()),
            ..Default::default()
        },
    );
    clickable(id)
        .min_w_0()
        .truncate()
        .rounded_md()
        .text_color(theme::faint())
        .hover(|row| row.bg(theme::hover()))
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(path.clone()));
        })
        .child(ev_gui::StyledText::new(line).with_highlights([name]))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Progress {
        plan: Option<ev_protocol::Plan>,
        label: Option<ev_client::Label>,
    }

    impl Render for Progress {
        fn render(
            &mut self,
            _: &mut ev_gui::Window,
            _: &mut ev_gui::Context<Self>,
        ) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .w(px(320.))
                .children(
                    self.label
                        .as_ref()
                        .map(|label| about(label, 0))
                        .unwrap_or_default(),
                )
                .children(self.plan.as_ref().map(plan_rows).unwrap_or_default())
        }
    }

    #[ev_gui::test]
    fn summary_precedes_steps_and_either_can_stand_alone(cx: &mut ev_gui::TestAppContext) {
        for (has_plan, has_label) in [(true, true), (true, false), (false, true), (false, false)] {
            let (_, cx) = cx.add_window_view(|_, _| Progress {
                plan: has_plan.then(|| ev_protocol::Plan {
                    title: "Plan title".into(),
                    goal: "Goal".into(),
                    steps: vec![ev_protocol::Step {
                        text: "First step".into(),
                        status: "pending".into(),
                    }],
                }),
                label: has_label.then(|| ev_client::Label {
                    summary: "Current summary".into(),
                    next: "Next action".into(),
                    ..Default::default()
                }),
            });
            cx.update(|window, cx| {
                window.draw(cx).clear();
            });
            let summary = cx.debug_bounds("plan-summary");
            let title = cx.debug_bounds("plan-title");
            let steps = cx.debug_bounds("plan-steps");
            assert_eq!(summary.is_some(), has_label);
            assert_eq!(title.is_some(), has_plan);
            assert_eq!(steps.is_some(), has_plan);
            if has_plan && has_label {
                assert!(summary.unwrap().bottom() <= title.unwrap().top());
                assert!(title.unwrap().bottom() <= steps.unwrap().top());
            }
        }
    }

    #[test]
    fn goal_markdown_parses_only_changed_scope_and_drops_cleared_goals() {
        let mut parsed = GoalMarkdown::default();
        let mut goal = ev_protocol::Goal::set(
            &ev_protocol::GoalChange {
                id: "g".into(),
                objective: "# Scope\n\n- **Requirement**".into(),
                ..Default::default()
            },
            1,
        );
        for _ in 0..30 {
            assert_eq!(parsed.blocks(Some(&goal)).len(), 2);
        }
        assert_eq!(parsed.parses, 1);
        goal.status = ev_protocol::GOAL_PAUSED.into();
        parsed.blocks(Some(&goal));
        assert_eq!(parsed.parses, 1, "status changes do not parse scope again");
        goal.objective = "Revised scope".into();
        parsed.blocks(Some(&goal));
        assert_eq!(parsed.parses, 2);
        goal.id = "replacement".into();
        parsed.blocks(Some(&goal));
        assert_eq!(parsed.parses, 3);
        goal.status = ev_protocol::GOAL_CLEARED.into();
        assert_eq!(parsed.blocks(Some(&goal)).len(), 0);
        assert!(parsed.key.is_none());
        goal.status = ev_protocol::GOAL_WORKING.into();
        parsed.blocks(Some(&goal));
        assert_eq!(parsed.parses, 4);
        assert_eq!(parsed.blocks(None).len(), 0);
        assert!(parsed.key.is_none());
    }

    #[test]
    fn skills_list_project_then_global_and_cap_each_group() {
        let catalog: Vec<_> = (0..130)
            .map(|i| ev_protocol::Skill {
                name: format!("skill-{i}"),
                description: String::new(),
                path: if i < 10 {
                    format!("/work/.claude/skills/skill-{i}/SKILL.md")
                } else {
                    format!("/home/x/.ev/skills/skill-{i}/SKILL.md")
                },
            })
            .collect();
        // a label and 10 rows, then a label, 50 rows and the rest counted.
        assert_eq!(
            skills("/work", &catalog).len(),
            1 + 10 + 1 + SKILLS_SHOWN + 1
        );
        assert_eq!(skills("/elsewhere", &catalog[..3]).len(), 1 + 3);
        assert!(FOLDED.contains(&"Skills"), "the catalog starts folded");
    }
    use ev_gui::{ClipboardItem, TestAppContext};

    struct Identity(String, std::rc::Rc<std::cell::Cell<bool>>);

    impl Render for Identity {
        fn render(
            &mut self,
            _: &mut ev_gui::Window,
            _: &mut ev_gui::Context<Self>,
        ) -> impl IntoElement {
            // a row, so the line is as wide as its text.
            let opened = self.1.clone();
            div().flex().child(session_identity(
                &ev_protocol::Session {
                    id: self.0.clone(),
                    created: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").ok(),
                    ..Default::default()
                },
                move |_| opened.set(true),
            ))
        }
    }

    #[ev_gui::test]
    fn session_id_click_opens_journal(cx: &mut TestAppContext) {
        let id = "6299687de3c2110123456789abcdef0123";
        assert_ne!(short(id), id);
        let opened = std::rc::Rc::new(std::cell::Cell::new(false));
        let (_, cx) = cx.add_window_view(|_, _| Identity(id.into(), opened.clone()));
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
            window.draw(cx).clear();
        });
        let bounds = cx.debug_bounds("session-id").expect("session ID rendered");
        // the start time before the id is plain text.
        let date = ev_gui::point(bounds.origin.x + px(2.), bounds.center().y);
        cx.simulate_click(date, ev_gui::Modifiers::default());
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("unchanged".into())
            );
        });
        assert!(!opened.get());
        let last = ev_gui::point(bounds.right() - px(2.), bounds.center().y);
        cx.simulate_click(last, ev_gui::Modifiers::default());
        assert!(opened.get());
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("unchanged".into())
            );
        });
    }

    struct Workspace(String);

    impl Render for Workspace {
        fn render(
            &mut self,
            _: &mut ev_gui::Window,
            _: &mut ev_gui::Context<Self>,
        ) -> impl IntoElement {
            div()
                .w(px(180.))
                .font_family(theme::SANS)
                .text_size(px(13.))
                .line_height(px(20.))
                .child(workspace(&self.0, "remote"))
        }
    }

    #[test]
    fn workspace_paths_use_directory_boundaries_and_keep_external_paths() {
        let cwd = "/work/project";
        for (path, expected) in [
            ("/work/project/go.sum", "./go.sum"),
            ("/work/project/space dir/東京.rs", "./space dir/東京.rs"),
            ("/work/project", "."),
            ("/work/project/", "."),
            ("/work/project-other/a", "/work/project-other/a"),
            ("/elsewhere/a", "/elsewhere/a"),
            ("go.sum", "./go.sum"),
            ("./go.sum", "./go.sum"),
            ("../other/a", "../other/a"),
            ("", ""),
        ] {
            assert_eq!(workspace_path(path, cwd), expected, "{path}");
            assert_eq!(
                workspace_path(path, "/work/project/"),
                expected,
                "trailing slash: {path}"
            );
        }
        assert_eq!(workspace_path("/etc/hosts", "/"), "./etc/hosts");
        assert_eq!(workspace_path("/", "/"), ".");
        assert_eq!(workspace_path("relative/file", ""), "relative/file");
        assert_eq!(
            workspace_path("/work/project/a", "relative"),
            "/work/project/a"
        );
        let home = std::env::var("HOME").expect("test has a home directory");
        assert_eq!(
            workspace_path(&format!("{home}/outside/a"), cwd),
            "~/outside/a"
        );
        assert_eq!(
            workspace_path(&format!("{home}/project/a"), &format!("{home}/project")),
            "./a"
        );
    }

    #[test]
    fn tilde_does_not_contract_a_sibling_of_home() {
        let home = std::env::var("HOME").expect("test has a home directory");
        let sibling = format!("{home}-other/file.rs");
        assert_eq!(tilde(&sibling), sibling);
        assert_eq!(tilde(&home), "~");
        assert_eq!(tilde(&format!("{home}/file.rs")), "~/file.rs");
        assert_eq!(tilde("relative/file.rs"), "relative/file.rs");
    }

    #[test]
    fn tilde_handles_missing_or_nonstandard_home_without_changing_other_paths() {
        for home in ["", "/", "relative"] {
            for path in ["", "relative/file", "/other/file"] {
                assert_eq!(tilde_in(path, home), path);
            }
        }
        assert_eq!(tilde_in("/home/me/file", "/home/me/"), "~/file");
        assert_eq!(tilde_in("/home/me", "/home/me/"), "~");
        assert_eq!(
            tilde_in("/home/me-too/file", "/home/me/"),
            "/home/me-too/file"
        );
        assert_eq!(
            tilde_in("/elsewhere/home/me/file", "/home/me"),
            "/elsewhere/home/me/file"
        );
    }

    #[ev_gui::test]
    fn unavailable_workspace_does_not_clear_clipboard(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Workspace(String::new()));
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
            window.draw(cx).clear();
        });
        let bounds = cx
            .debug_bounds("session-workspace")
            .expect("unavailable row stays visible");
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("unchanged")
            );
        });
    }

    #[ev_gui::test]
    fn workspace_click_copies_full_path(cx: &mut TestAppContext) {
        let home = std::env::var("HOME").expect("test has a home directory");
        for suffix in [
            "project with spaces/東京".to_string(),
            "long workspace/é/".repeat(40),
        ] {
            let cwd = format!("{home}/{suffix}");
            assert_eq!(tilde(&cwd), format!("~/{suffix}"));
            let (_, cx) = cx.add_window_view(|_, _| Workspace(cwd.clone()));
            cx.update(|window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
                window.draw(cx).clear();
            });
            let bounds = cx
                .debug_bounds("session-workspace")
                .expect("workspace rendered");
            assert!(bounds.size.width <= px(180.));
            assert!(bounds.size.height <= px(20.));
            cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
            cx.update(|_, cx| {
                assert_eq!(
                    cx.read_from_clipboard().and_then(|item| item.text()),
                    Some(cwd)
                );
            });
        }
    }
}

#[cfg(test)]
mod call_scope_tests {
    use super::*;

    #[test]
    fn external_checkout_paths_use_recorded_scope_without_changing_arguments() {
        let tool = ev_protocol::ToolCallItem {
            time: "2026-10-25T14:56:00Z".parse().unwrap(),
            call: ev_protocol::ToolCall {
                id: "read".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({
                "path":"/work/project/crates/view/src/feed.rs", "start_line":12}),
            },
            result: None,
            child: None,
        };
        assert_eq!(
            scoped_call_hint(&tool, "/sessions/general/id", "/work/project/"),
            "./crates/view/src/feed.rs:12"
        );
        assert_eq!(
            scoped_call_hint(&tool, "/work/project", "/elsewhere"),
            "./crates/view/src/feed.rs:12"
        );
        assert_eq!(
            scoped_call_hint(&tool, "/sessions/general/id", "/work/proj"),
            "/work/project/crates/view/src/feed.rs:12"
        );
        assert_eq!(
            crate::tools::exact_hint(&tool.call),
            "/work/project/crates/view/src/feed.rs:12"
        );
        assert_eq!(
            tool.call.arguments["path"],
            "/work/project/crates/view/src/feed.rs"
        );
    }
}
