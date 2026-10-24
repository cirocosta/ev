//! The sidebar's Routines: each routine of every machine with when it
//! runs next and how it last went, its runs under it, and the editor
//! that writes one.

use std::collections::HashSet;

use ev_client::{Client, Routine, RoutineSpec};
use gpui::{AnyElement, Context, Entity, Subscription, Window, div, prelude::*, px};

use super::Root;
use super::listing::{Entry, Keys, entries};
use super::rows::{dashed_row, section_row};
use super::sidebar::{INDENT, Located, Side, SideRow, toggle};
use crate::attention::{self, Mark};
use crate::cards::{chevron, clickable};
use crate::icons::{self, Icon};
use crate::routines::{EditorDone, Place, RoutineEditor, last_session, next_label};
use crate::theme;

/// The most runs a routine shows under it.
const RUNS: usize = 8;

/// What the reader opened of the Routines section.
#[derive(Debug, Default)]
pub struct Folds {
    pub folded: bool,
    /// Routines whose runs show under them, by machine and id.
    pub open: HashSet<(String, String)>,
}

/// The open editor and what the window hears from it.
pub struct Editing {
    pub editor: Entity<RoutineEditor>,
    _done: Subscription,
}

impl Root {
    /// The Routines section: its header, a row that writes a routine,
    /// then each routine and, when open, its latest runs.
    pub(super) fn routine_rows(&self, all: &[Entry], at: &Located, out: &mut Vec<SideRow>) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let count: usize = machines.iter().map(|m| m.routines.len()).sum();
        out.push(SideRow::new(
            0.,
            Side::Routines {
                open: !self.routine_folds.folded,
                count,
            },
        ));
        if self.routine_folds.folded {
            return;
        }
        out.push(SideRow::new(INDENT, Side::NewRoutine));
        for (mi, m) in machines.iter().enumerate() {
            for (ri, r) in m.routines.iter().enumerate() {
                let key = (m.server.machine.clone(), r.id.clone());
                let open = self.routine_folds.open.contains(&key);
                out.push(SideRow::new(INDENT, Side::Routine { mi, ri, open }));
                if !open {
                    continue;
                }
                let runs = all
                    .iter()
                    .copied()
                    .filter(|(machine, s)| {
                        *machine == m.server.machine
                            && s.routine.as_ref().is_some_and(|run| run.id == r.id)
                    })
                    .take(RUNS);
                for run in runs {
                    self.session_tree(run, None, 2. * INDENT, at, out);
                }
            }
        }
    }

    pub(super) fn routines_header(open: bool, count: usize, cx: &mut Context<Self>) -> AnyElement {
        section_row("Workflows")
            .on_click(cx.listener(|root, _, _, cx| {
                root.routine_folds.folded = !root.routine_folds.folded;
                cx.notify();
            }))
            .children((count > 0 && !open).then(|| div().ml_1p5().child(count.to_string())))
            .child(div().flex_1())
            .child(chevron(open))
            .into_any_element()
    }

    /// A delicate row that writes a routine, as "New session" starts one.
    pub(super) fn new_routine_row(cx: &mut Context<Self>) -> AnyElement {
        dashed_row("new-routine".into(), "New workflow")
            .on_click(cx.listener(|root, _, window, cx| root.open_editor(None, window, cx)))
            .into_any_element()
    }

    /// A routine's row: how it last went, its name, and when it runs
    /// next; under the pointer, Run now and Edit. A click shows its runs.
    pub(super) fn routine_row(
        &self,
        mi: usize,
        ri: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((machine, r)) = self.routine_at(mi, ri) else {
            return div().into_any_element();
        };
        let now = chrono::Utc::now().fixed_offset();
        let when = workflow_when(r, now);
        let mark = self.last_mark(machine, r);
        let key = (machine.to_string(), r.id.clone());
        let toggled = key.clone();
        let enabled = r.enabled;
        let tip = workflow_description(r);
        let failure = workflow_failure(r);
        let source = last_session(r)
            .and_then(|id| self.listed(&(machine.to_string(), id.to_string())))
            .and_then(|session| session.routine.as_ref())
            .and_then(|run| run.source.as_ref());
        clickable(gpui::ElementId::Name(
            format!("routine/{machine}/{}", r.id).into(),
        ))
        .group("routine-row")
        .relative()
        .flex()
        .items_start()
        .px_2()
        .py_1p5()
        .min_h(px(super::sidebar::ROW_HEIGHT))
        .rounded_md()
        .hover(|row| row.bg(theme::hover()))
        .on_click(cx.listener(move |root, _, _, cx| {
            toggle(&mut root.routine_folds.open, toggled.clone());
            cx.notify();
        }))
        .child(attention::dot(mark, None))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.))
                        .when(!r.enabled, |t| t.text_color(theme::faint()))
                        .child(r.name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(theme::faint())
                        .child(tip),
                )
                .children(failure.map(|error| {
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(theme::danger())
                        .child(error.to_string())
                }))
                .children(source.map(|source| Self::routine_source(machine, &r.id, source, cx))),
        )
        .child(
            div()
                .relative()
                .map(|mut d| {
                    d.style().align_self = Some(gpui::AlignSelf::Center);
                    d
                })
                .ml_2()
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .text_xs()
                .text_color(theme::faint())
                .child(
                    div()
                        .group_hover("routine-row", gpui::StyleRefinement::invisible)
                        .child(when),
                )
                .child(Self::routine_actions(
                    &key,
                    enabled,
                    r.trigger.is_schedule(),
                    cx,
                ))
                .child(chevron(open).ml_1()),
        )
        .into_any_element()
    }

    fn routine_source(
        machine: &str,
        routine_id: &str,
        source: &ev_client::WorkflowSource,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let url = source_url(&source.url);
        let archive = (source.kind == "archive" && !source.id.is_empty())
            .then(|| (machine.to_string(), source.id.clone()));
        let label = if source.title.is_empty() {
            source.id.clone()
        } else {
            source.title.clone()
        };
        clickable(gpui::ElementId::Name(
            format!("workflow-source/{machine}/{routine_id}").into(),
        ))
        .text_size(px(11.5))
        .text_color(theme::muted())
        .truncate()
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            if let Some(key) = &archive {
                root.show_archive(Some(key.clone()), cx);
            } else if let Some(url) = &url {
                cx.open_url(url);
            }
        }))
        .child(format!("{}: {label}", source.kind))
    }

    /// A routine row's buttons, under the pointer: Run now, on or off,
    /// and Edit.
    fn routine_actions(
        key: &(String, String),
        enabled: bool,
        scheduled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (run, power, edit) = (key.clone(), key.clone(), key.clone());
        let id = format!("{}/{}", key.0, key.1);
        div()
            .absolute()
            .right_0()
            .flex()
            .items_center()
            .gap_0p5()
            .bg(theme::hover())
            .rounded_sm()
            .invisible()
            .group_hover("routine-row", gpui::StyleRefinement::visible)
            .children(scheduled.then(|| {
                icon_button(
                    format!("routine-run/{id}"),
                    Icon::Play,
                    cx.listener(move |root, _, _, cx| {
                        cx.stop_propagation();
                        root.run_routine(&run, cx);
                    }),
                )
            }))
            .child(icon_button(
                format!("routine-power/{id}"),
                if enabled {
                    Icon::CircleCheck
                } else {
                    Icon::Circle
                },
                cx.listener(move |root, _, _, cx| {
                    cx.stop_propagation();
                    root.set_enabled(&power, !enabled, cx);
                }),
            ))
            .child(icon_button(
                format!("routine-edit/{id}"),
                Icon::Pencil,
                cx.listener(move |root, _, window, cx| {
                    cx.stop_propagation();
                    let routine = root.routine(&edit).cloned().map(|r| (edit.0.clone(), r));
                    root.open_editor(routine.as_ref(), window, cx);
                }),
            ))
    }

    fn routine_at(&self, mi: usize, ri: usize) -> Option<(&str, &Routine)> {
        let m = self.machines.as_ref().ok()?.get(mi)?;
        Some((m.server.machine.as_str(), m.routines.get(ri)?))
    }

    fn routine_mut(&mut self, (machine, id): &(String, String)) -> Option<&mut Routine> {
        self.machines
            .as_mut()
            .ok()?
            .iter_mut()
            .find(|m| m.server.machine == *machine)?
            .routines
            .iter_mut()
            .find(|r| r.id == *id)
    }

    fn routine(&self, (machine, id): &(String, String)) -> Option<&Routine> {
        self.machines
            .as_ref()
            .ok()?
            .iter()
            .find(|m| m.server.machine == *machine)?
            .routines
            .iter()
            .find(|r| r.id == *id)
    }

    /// How a routine last went, as its last run's session shows it: red
    /// when it could not start one.
    fn last_mark(&self, machine: &str, r: &Routine) -> Mark {
        if !r.error.is_empty() {
            return Mark::Failed;
        }
        if r.last.as_ref().is_some_and(|l| !l.error.is_empty()) {
            return Mark::Failed;
        }
        let Some(id) = last_session(r) else {
            return Mark::Quiet;
        };
        self.listed(&(machine.to_string(), id.to_string()))
            .map_or(Mark::Quiet, |s| {
                attention::mark(machine, s, Some(&self.seen))
            })
    }

    /// Runs a routine now; its session shows within a moment.
    fn run_routine(&mut self, key: &(String, String), cx: &mut Context<Self>) {
        if self.routine(key).is_none_or(|r| !r.trigger.is_schedule()) {
            return;
        }
        let Some(client) = self.client(&key.0) else {
            return;
        };
        let id = key.1.clone();
        self.routine_folds.open.insert(key.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let ran = cx
                .background_executor()
                .spawn(async move { client.run_routine(&id) })
                .await;
            if let Err(err) = ran {
                let _ = this.update(cx, |root, cx| {
                    root.report("failed", "Could not run workflow", err.to_string(), cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Opens the editor of a routine on its machine, or of a new one
    /// that runs where the open session's project runs.
    pub(super) fn open_editor(
        &mut self,
        routine: Option<&(String, Routine)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let places = match routine {
            Some((machine, r)) => self
                .client(machine)
                .map(|client| Place {
                    machine: machine.clone(),
                    cwd: r.cwd.clone(),
                    client,
                })
                .into_iter()
                .collect(),
            None => self.places(),
        };
        let client = places.first().map(|p| p.client.clone());
        let editor = cx
            .new(|cx| RoutineEditor::new(routine.as_ref().map(|(_, r)| r), places, Vec::new(), cx));
        editor.read(cx).focus_name(window, cx);
        if let Some(client) = client {
            Self::fetch_models(client, editor.downgrade(), cx);
        }
        let done = cx.subscribe(&editor, |root, _, done: &EditorDone, cx| {
            root.editor_done(done.clone(), cx);
        });
        self.editing = Some(Editing {
            editor,
            _done: done,
        });
        cx.notify();
    }

    fn fetch_models(
        client: Client,
        editor: gpui::WeakEntity<RoutineEditor>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |_, cx| {
            let models = cx
                .background_executor()
                .spawn(async move { client.models().unwrap_or_default() })
                .await;
            let _ = editor.update(cx, |editor, cx| editor.set_models(models.models, cx));
        })
        .detach();
    }

    /// Where a new routine may run: where the open session's project
    /// runs, Auto first; or else where each machine last ran a session.
    fn places(&self) -> Vec<Place> {
        let project = self.selected.as_ref().and_then(|key| {
            let s = self.listed(key)?;
            let machines = self.machines.as_ref().ok()?;
            let all = entries(machines);
            Some(Keys::new(&all).of(s))
        });
        let mut out = Vec::new();
        if let Some(placement) = project.and_then(|p| self.placements.projects.get(&p)) {
            for c in placement.choices.iter().filter(|c| c.usable()) {
                if let (Some(client), Some(cwd)) = (self.client(&c.machine), &c.cwd) {
                    out.push(Place {
                        machine: c.machine.clone(),
                        cwd: cwd.clone(),
                        client,
                    });
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
        let Ok(machines) = &self.machines else {
            return out;
        };
        for m in machines.iter().filter(|m| m.stale.is_none()) {
            let newest = m.sessions.iter().flatten().next();
            if let Some(s) = newest {
                out.push(Place {
                    machine: m.server.machine.clone(),
                    cwd: s.cwd.clone(),
                    client: m.server.client.clone(),
                });
            }
        }
        out
    }

    /// Closes the editor and shows what it saved or deleted before the
    /// next listing says so.
    fn editor_done(&mut self, done: EditorDone, cx: &mut Context<Self>) {
        self.editing = None;
        self.restore_workflow_focus(cx);
        if let Ok(machines) = &mut self.machines {
            match done {
                EditorDone::Saved(machine, routine) => {
                    if let Some(m) = machines.iter_mut().find(|m| m.server.machine == machine) {
                        match m.routines.iter_mut().find(|r| r.id == routine.id) {
                            Some(old) => *old = *routine,
                            None => m.routines.push(*routine),
                        }
                    }
                }
                EditorDone::Deleted(machine, id) => {
                    if let Some(m) = machines.iter_mut().find(|m| m.server.machine == machine) {
                        m.routines.retain(|r| r.id != id);
                    }
                }
                EditorDone::Closed => {}
            }
        }
        cx.notify();
    }

    fn restore_workflow_focus(&mut self, cx: &mut Context<Self>) {
        if self.page.is_none() && self.session.is_some() {
            self.focus_composer(cx);
        } else {
            let focus = self.focus.clone();
            cx.defer(move |cx| {
                if let Some(window) = cx.active_window() {
                    let _ = window.update(cx, |_, window, _| window.focus(&focus));
                }
            });
        }
    }

    /// Turns a routine on or off on its machine, showing it at once.
    fn set_enabled(&mut self, key: &(String, String), enabled: bool, cx: &mut Context<Self>) {
        let (Some(r), Some(client)) = (self.routine(key).cloned(), self.client(&key.0)) else {
            return;
        };
        if let Some(listed) = self.routine_mut(key) {
            listed.enabled = enabled;
        }
        cx.notify();
        let spec = RoutineSpec {
            id: r.id,
            name: r.name,
            prompt: r.prompt,
            schedule: r.schedule,
            trigger: r.trigger,
            cwd: r.cwd,
            model: r.model,
            effort: r.effort,
            enabled,
        };
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.put_routine(&spec) })
                .await;
            let _ = this.update(cx, |root, cx| {
                match result {
                    Ok(saved) => {
                        if let Some(listed) = root.routine_mut(&key) {
                            *listed = saved;
                        }
                    }
                    Err(error) => {
                        if let Some(listed) = root.routine_mut(&key) {
                            listed.enabled = !enabled;
                        }
                        root.report("failed", "Could not update workflow", error.to_string(), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn source_url(text: &str) -> Option<String> {
    if text.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return None;
    }
    let url = reqwest::Url::parse(text).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.to_string())
}

fn workflow_when(routine: &Routine, now: ev_protocol::Time) -> String {
    if !routine.enabled {
        return "Off".into();
    }
    match routine.trigger.kind.as_str() {
        "archive" => "On archive".into(),
        "github" => "Watching PRs".into(),
        "jira" => "Watching Jira".into(),
        _ => routine
            .next
            .map_or_else(|| "No next run".into(), |next| next_label(next, now)),
    }
}

fn workflow_description(routine: &Routine) -> String {
    match routine.trigger.kind.as_str() {
        "archive" => "Approved session archives".into(),
        "github" => format!("PR changes in {}", routine.trigger.repository),
        "jira" => format!("Jira: {}", routine.trigger.jql),
        _ => crate::cards::capitalize(&routine.describe),
    }
}

fn workflow_failure(routine: &Routine) -> Option<&str> {
    if !routine.error.is_empty() {
        return Some(&routine.error);
    }
    routine
        .last
        .as_ref()
        .map(|last| last.error.as_str())
        .filter(|error| !error.is_empty())
}

fn icon_button(
    id: String,
    icon: Icon,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    clickable(gpui::ElementId::Name(id.into()))
        .size(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .hover(|b| b.bg(theme::selected()))
        .on_click(on_click)
        .child(icons::icon(icon, 11., theme::muted()))
}

#[cfg(test)]
mod workflow_tests {
    use super::*;

    #[gpui::test]
    fn closing_workflow_without_a_session_restores_root_focus(cx: &mut gpui::TestAppContext) {
        assert_workflow_close_restores_root_focus(cx, false);
    }

    #[gpui::test]
    fn closing_workflow_over_a_page_restores_root_focus(cx: &mut gpui::TestAppContext) {
        assert_workflow_close_restores_root_focus(cx, true);
    }

    fn assert_workflow_close_restores_root_focus(cx: &mut gpui::TestAppContext, page: bool) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            window.activate_window();
            root
        });
        if page {
            root.update(cx, Root::show_projects);
        }
        cx.run_until_parked();
        cx.update(|window, cx| {
            root.update(cx, |root, cx| root.open_editor(None, window, cx));
        });
        cx.run_until_parked();
        let editor_focus = cx.update(|window, cx| {
            assert!(!root.read(cx).focus.is_focused(window));
            window.focused(cx).expect("workflow editor takes focus")
        });
        root.update(cx, |root, cx| {
            assert!(root.session.is_none());
            assert_eq!(root.page.is_some(), page);
            assert!(root.editing.is_some());
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(gpui::point(px(1.), px(1.)), gpui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let root = root.read(cx);
            assert!(root.editing.is_none());
            assert_eq!(root.page.is_some(), page);
            assert!(root.focus.is_focused(window));
            assert!(!editor_focus.is_focused(window));
        });
    }

    #[test]
    fn source_links_require_valid_https_without_credentials() {
        for invalid in [
            "https://",
            "https:///",
            "http://example.com",
            "javascript:alert(1)",
            "https://user:pass@example.com",
            "https://example.com/\npath",
            "https://bad host",
        ] {
            assert!(source_url(invalid).is_none(), "{invalid:?}");
        }
        assert_eq!(
            source_url("https://github.com/owner/repo/pull/1").as_deref(),
            Some("https://github.com/owner/repo/pull/1")
        );
    }

    #[test]
    fn event_workflows_show_watching_state_not_poll_time() {
        let now = chrono::Utc::now().fixed_offset();
        for (kind, label) in [
            ("archive", "On archive"),
            ("github", "Watching PRs"),
            ("jira", "Watching Jira"),
        ] {
            let mut routine = Routine {
                enabled: true,
                next: Some(now),
                ..Routine::default()
            };
            routine.trigger.kind = kind.into();
            assert_eq!(workflow_when(&routine, now), label);
            routine.enabled = false;
            assert_eq!(workflow_when(&routine, now), "Off");
        }
    }

    #[test]
    fn workflow_failures_do_not_replace_trigger_description() {
        let mut routine = Routine::default();
        routine.trigger.kind = "github".into();
        routine.trigger.repository = "owner/repo".into();
        routine.error = "Run gh auth login".into();
        assert_eq!(workflow_failure(&routine), Some("Run gh auth login"));
        assert_eq!(workflow_description(&routine), "PR changes in owner/repo");
    }
}
