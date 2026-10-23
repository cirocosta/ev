//! Workflows: triggered sessions on a machine or a project.
//! The editor writes one in plain parts (a name, a prompt, a schedule
//! picked from common shapes or written as cron, and where it runs) and
//! shows, as the reader types, how the server reads the schedule.

use std::time::Duration;

use ev_client::{Client, Preview, Routine, RoutineSpec, Schedule, Trigger};
use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, IntoElement,
    ParentElement, Render, SharedString, Stateful, Styled, Subscription, Task, Window, deferred,
    div, prelude::*, px,
};

use crate::cards::clickable;
use crate::editor::{Editor, EditorEvent};
use crate::icons::{self, Icon};
use crate::inspector::tilde;
use crate::theme;

/// The common shapes of a schedule, and cron for the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Hourly,
    Daily,
    Weekdays,
    Weekly,
    Interval,
    Cron,
    Once,
}

const SHAPES: [(Shape, &str); 7] = [
    (Shape::Hourly, "Hourly"),
    (Shape::Daily, "Daily"),
    (Shape::Weekdays, "Weekdays"),
    (Shape::Weekly, "Weekly"),
    (Shape::Interval, "Interval"),
    (Shape::Cron, "Cron"),
    (Shape::Once, "Once"),
];

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// A schedule as the editor holds it: a shape, the time of day, and the
/// days of a weekly one. The text of an interval or a cron stays in its
/// field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub shape: Shape,
    pub hour: u32,
    pub minute: u32,
    pub days: [bool; 7],
}

impl Default for Plan {
    fn default() -> Self {
        let mut days = [false; 7];
        days[1] = true;
        Self {
            shape: Shape::Weekdays,
            hour: 9,
            minute: 0,
            days,
        }
    }
}

impl Plan {
    /// The schedule the plan says, with the text of an interval or cron
    /// field for those shapes.
    pub fn schedule(&self, text: &str) -> Schedule {
        let (h, m) = (self.hour, self.minute);
        let cron = match self.shape {
            Shape::Hourly => format!("{m} * * * *"),
            Shape::Daily => format!("{m} {h} * * *"),
            Shape::Weekdays => format!("{m} {h} * * 1-5"),
            Shape::Weekly => {
                let days: Vec<String> = (0..7)
                    .filter(|d| self.days[*d])
                    .map(|d| d.to_string())
                    .collect();
                let days = if days.is_empty() {
                    "1".to_string()
                } else {
                    days.join(",")
                };
                format!("{m} {h} * * {days}")
            }
            Shape::Once => {
                return Schedule {
                    at: chrono::DateTime::parse_from_rfc3339(text.trim()).ok(),
                    ..Schedule::default()
                };
            }
            Shape::Interval => {
                return Schedule {
                    every: text.trim().to_string(),
                    ..Schedule::default()
                };
            }
            Shape::Cron => text.split_whitespace().collect::<Vec<_>>().join(" "),
        };
        Schedule {
            cron,
            ..Schedule::default()
        }
    }

    /// The plan of a saved schedule; one the shapes cannot hold stays
    /// cron.
    pub fn of(schedule: &Schedule) -> (Self, String) {
        if let Some(at) = schedule.at {
            return (
                Self {
                    shape: Shape::Once,
                    ..Self::default()
                },
                at.to_rfc3339(),
            );
        }
        if !schedule.every.is_empty() {
            let plan = Self {
                shape: Shape::Interval,
                ..Self::default()
            };
            return (plan, schedule.every.clone());
        }
        let fields: Vec<&str> = schedule.cron.split_whitespace().collect();
        Self::shaped(&fields).map_or_else(
            || {
                let plan = Self {
                    shape: Shape::Cron,
                    ..Self::default()
                };
                (plan, schedule.cron.clone())
            },
            |plan| (plan, String::new()),
        )
    }

    fn shaped(f: &[&str]) -> Option<Self> {
        let [minute, hour, "*", "*", dow] = f else {
            return None;
        };
        let minute: u32 = minute.parse().ok().filter(|m| *m < 60)?;
        let mut plan = Self {
            minute,
            ..Self::default()
        };
        if *hour == "*" {
            return (*dow == "*").then_some(Self {
                shape: Shape::Hourly,
                ..plan
            });
        }
        plan.hour = hour.parse().ok().filter(|h| *h < 24)?;
        plan.shape = match *dow {
            "*" => Shape::Daily,
            "1-5" => Shape::Weekdays,
            days => {
                plan.days = [false; 7];
                for d in days.split(',') {
                    let d: usize = d.parse().ok().filter(|d| *d <= 7)?;
                    plan.days[d % 7] = true;
                }
                Shape::Weekly
            }
        };
        Some(plan)
    }
}

/// Reads a time of day such as `9`, `9:30`, or `21:05`.
fn parse_time(text: &str) -> Option<(u32, u32)> {
    let text = text.trim();
    let (h, m) = text.split_once(':').unwrap_or((text, "0"));
    let h: u32 = h.trim().parse().ok().filter(|h| *h < 24)?;
    let m: u32 = m.trim().parse().ok().filter(|m| *m < 60)?;
    Some((h, m))
}

/// When a routine runs next, in the fewest words: `in 12m`, `21:00`,
/// `Mon 9:00`.
pub fn next_label(next: ev_protocol::Time, now: ev_protocol::Time) -> String {
    let left = (next - now).num_minutes();
    if left < 1 {
        return "now".into();
    }
    if left < 60 {
        return format!("in {left}m");
    }
    if left < 20 * 60 {
        return theme::local(next, "%-H:%M");
    }
    theme::local(next, "%a %-H:%M")
}

/// Where a routine may run: a machine and a directory there.
#[derive(Debug, Clone)]
pub struct Place {
    pub machine: String,
    pub cwd: String,
    pub client: Client,
}

/// What the editor tells the window.
#[derive(Debug, Clone, PartialEq)]
pub enum EditorDone {
    /// Saved on a machine, as the server keeps it now.
    Saved(String, Box<Routine>),
    /// Deleted from a machine.
    Deleted(String, String),
    Closed,
}

/// The editor of one routine, new or saved.
pub struct RoutineEditor {
    /// The routine's id, chosen here for a new one.
    id: String,
    editing: bool,
    name: Entity<Editor>,
    prompt: Entity<Editor>,
    /// The time of day, an interval, or a cron expression, as the shape
    /// asks.
    time: Entity<Editor>,
    text: Entity<Editor>,
    plan: Plan,
    trigger: Trigger,
    repository: Entity<Editor>,
    jql: Entity<Editor>,
    labels: Entity<Editor>,
    /// Where it may run, and the place chosen; a saved routine stays on
    /// its machine.
    places: Vec<Place>,
    place: usize,
    models: Vec<String>,
    model: String,
    effort: String,
    enabled: bool,
    preview: Option<Preview>,
    previewing: Option<Task<()>>,
    /// A save on its way, or an armed or in-flight deletion.
    busy: Busy,
    error: Option<String>,
    focus: FocusHandle,
    controls: [FocusHandle; 5],
    _editors: Vec<Subscription>,
}

/// What the editor is doing beyond waiting for the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    Idle,
    Saving,
    /// Delete is armed; stays set while the DELETE is in flight.
    Deleting,
    Removing,
}

impl EventEmitter<EditorDone> for RoutineEditor {}

impl Focusable for RoutineEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The efforts a routine may ask for; empty is the server's.
const EFFORTS: [&str; 5] = ["", "minimal", "low", "medium", "high"];

impl RoutineEditor {
    /// An editor of `routine`, or of a new one; `places` are where it may
    /// run, the first by Auto, and `models` what the server offers.
    pub fn new(
        routine: Option<&Routine>,
        places: Vec<Place>,
        models: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let name =
            cx.new(|cx| Editor::new("Name, such as Review open pull requests", cx).single_line());
        let prompt = cx.new(|cx| Editor::new("What the session should do each time", cx));
        let time = cx.new(|cx| Editor::new("9:00", cx).single_line());
        let text = cx.new(|cx| Editor::new("0 9 * * 1-5", cx).single_line());
        let trigger = routine.map(|r| r.trigger.clone()).unwrap_or_default();
        let repository = cx.new(|cx| Editor::new("owner/repository", cx).single_line());
        let jql = cx.new(|cx| Editor::new("project = TEAM AND status = Open", cx).single_line());
        let labels = cx.new(|cx| Editor::new("Labels, separated by commas", cx).single_line());
        repository.update(cx, |e, cx| e.set_text(&trigger.repository, cx));
        jql.update(cx, |e, cx| e.set_text(&trigger.jql, cx));
        labels.update(cx, |e, cx| e.set_text(&trigger.labels.join(", "), cx));
        for field in [&name, &prompt, &time, &text, &repository, &jql, &labels] {
            field.update(cx, |editor, _| editor.set_tab_stop(true));
        }
        let (plan, schedule_text) = routine.map_or_else(
            || (Plan::default(), String::new()),
            |r| Plan::of(&r.schedule),
        );
        if let Some(r) = routine {
            name.update(cx, |e, cx| e.set_text(&r.name, cx));
            prompt.update(cx, |e, cx| e.set_text(&r.prompt, cx));
        }
        time.update(cx, |e, cx| {
            e.set_text(&format!("{}:{:02}", plan.hour, plan.minute), cx);
        });
        text.update(cx, |e, cx| e.set_text(&schedule_text, cx));
        // Enter in single-line fields saves; Esc in any field closes, as the editor
        // takes Esc before the dialog would.
        let keys = |cx: &mut Context<Self>, editor: &Entity<Editor>, saves: bool| {
            cx.subscribe(
                editor,
                move |this: &mut Self, _, e: &EditorEvent, cx| match e {
                    EditorEvent::Send if saves => this.save(cx),
                    EditorEvent::Queue => this.save(cx),
                    EditorEvent::Interrupt if this.busy == Busy::Idle => {
                        cx.emit(EditorDone::Closed);
                    }
                    _ => {}
                },
            )
        };
        let subscriptions = vec![
            keys(cx, &name, true),
            keys(cx, &prompt, false),
            keys(cx, &time, true),
            keys(cx, &text, true),
            keys(cx, &repository, true),
            keys(cx, &jql, true),
            keys(cx, &labels, true),
            cx.observe(&time, |this, _, cx| this.schedule_edited(cx)),
            cx.observe(&text, |this, _, cx| this.schedule_edited(cx)),
        ];
        let mut editor = Self {
            id: routine.map_or_else(ev_client::new_input_id, |r| r.id.clone()),
            editing: routine.is_some(),
            name,
            prompt,
            time,
            text,
            plan,
            trigger,
            repository,
            jql,
            labels,
            places,
            place: 0,
            models,
            model: routine.map(|r| r.model.clone()).unwrap_or_default(),
            effort: routine.map(|r| r.effort.clone()).unwrap_or_default(),
            enabled: routine.is_none_or(|r| r.enabled),
            preview: None,
            previewing: None,
            busy: Busy::Idle,
            error: None,
            focus: cx.focus_handle(),
            controls: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            _editors: subscriptions,
        };
        editor.ask_preview(cx);
        editor
    }

    /// Offers the models the server lists.
    pub fn set_models(&mut self, models: Vec<String>, cx: &mut Context<Self>) {
        self.models = models;
        cx.notify();
    }

    /// Focuses the dialog so Enter accepts its ready default without a click.
    pub fn focus_name(&self, window: &mut Window, _: &App) {
        self.controls[1].focus(window);
    }

    fn in_flight(&self) -> bool {
        matches!(self.busy, Busy::Saving | Busy::Removing)
    }

    fn set_busy(&mut self, busy: Busy, cx: &mut Context<Self>) {
        self.busy = busy;
        let enabled = !self.in_flight();
        for field in [
            &self.name,
            &self.prompt,
            &self.time,
            &self.text,
            &self.repository,
            &self.jql,
            &self.labels,
        ] {
            field.update(cx, |editor, cx| {
                editor.set_tab_stop(enabled);
                editor.set_enabled(enabled, cx);
            });
        }
        for control in &mut self.controls {
            *control = control.clone().tab_stop(enabled);
        }
        cx.notify();
    }

    fn schedule_edited(&mut self, cx: &mut Context<Self>) {
        let text = self.time.read(cx).text().trim().to_string();
        if self.plan.shape == Shape::Hourly {
            if let Some(m) = text
                .trim_start_matches(':')
                .parse()
                .ok()
                .filter(|m| *m < 60)
            {
                self.plan.minute = m;
            }
        } else if let Some((h, m)) = parse_time(&text) {
            self.plan.hour = h;
            self.plan.minute = m;
        }
        self.ask_preview(cx);
    }

    fn schedule(&self, cx: &App) -> Schedule {
        if self.trigger.is_schedule() {
            self.plan.schedule(self.text.read(cx).text())
        } else {
            Schedule::default()
        }
    }

    /// Asks the server how it reads the schedule, a moment after the
    /// last change.
    fn ask_preview(&mut self, cx: &mut Context<Self>) {
        if !self.trigger.is_schedule() {
            self.previewing = None;
            self.preview = None;
            return;
        }
        let Some(place) = self.places.get(self.place) else {
            return;
        };
        let client = place.client.clone();
        let schedule = self.schedule(cx);
        self.previewing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let preview = cx
                .background_executor()
                .spawn(async move { client.preview(&schedule) })
                .await;
            let _ = this.update(cx, |editor, cx| {
                editor.preview = preview.ok();
                cx.notify();
            });
        }));
    }

    fn set_shape(&mut self, shape: Shape, cx: &mut Context<Self>) {
        if self.plan.shape == shape {
            return;
        }
        if shape == Shape::Cron && self.plan.shape != Shape::Interval {
            // start the cron from what the shape said.
            let cron = self.plan.schedule("").cron;
            self.text.update(cx, |e, cx| e.set_text(&cron, cx));
        } else if shape == Shape::Once {
            self.text.update(cx, |e, cx| e.set_text("", cx));
        } else if shape == Shape::Interval {
            self.text.update(cx, |e, cx| e.set_text("6h", cx));
        }
        let (was, plan) = (self.plan.shape, &self.plan);
        let time = match shape {
            Shape::Hourly => Some(format!("{:02}", plan.minute)),
            _ if was == Shape::Hourly => Some(format!("{}:{:02}", plan.hour, plan.minute)),
            _ => None,
        };
        if let Some(time) = time {
            self.time.update(cx, |e, cx| e.set_text(&time, cx));
        }
        self.plan.shape = shape;
        self.ask_preview(cx);
        cx.notify();
    }

    fn toggle_day(&mut self, day: usize, cx: &mut Context<Self>) {
        self.plan.days[day] = !self.plan.days[day];
        self.ask_preview(cx);
        cx.notify();
    }

    fn spec(&self, cx: &App) -> Option<(Place, RoutineSpec)> {
        let place = self.places.get(self.place)?.clone();
        let spec = RoutineSpec {
            id: self.id.clone(),
            name: self.name.read(cx).text().trim().to_string(),
            prompt: self.prompt.read(cx).text().trim().to_string(),
            schedule: self.schedule(cx),
            trigger: self.trigger_spec(cx),
            cwd: place.cwd.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            enabled: self.enabled,
        };
        Some((place, spec))
    }

    /// Saves the routine on its machine; the server says what is wrong
    /// with it, if anything.
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.busy != Busy::Idle {
            return;
        }
        let Some((place, spec)) = self.spec(cx) else {
            self.error = Some("No machine has a checkout of this project to run it in".into());
            cx.notify();
            return;
        };
        if let Err(error) = self.validate(&spec, cx) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        self.set_busy(Busy::Saving, cx);
        self.error = None;
        cx.notify();
        let client = place.client.clone();
        cx.spawn(async move |this, cx| {
            let saved = cx
                .background_executor()
                .spawn(async move { client.put_routine(&spec) })
                .await;
            let _ = this.update(cx, |editor, cx| {
                editor.set_busy(Busy::Idle, cx);
                match saved {
                    Ok(routine) => cx.emit(EditorDone::Saved(place.machine, Box::new(routine))),
                    Err(err) => editor.error = Some(refusal(&err)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        if matches!(self.busy, Busy::Saving | Busy::Removing) {
            return;
        }
        if self.busy != Busy::Deleting {
            self.busy = Busy::Deleting;
            cx.notify();
            return;
        }
        let Some(place) = self.places.get(self.place).cloned() else {
            return;
        };
        self.set_busy(Busy::Removing, cx);
        let id = self.id.clone();
        let client = place.client.clone();
        cx.spawn(async move |this, cx| {
            let gone = {
                let id = id.clone();
                cx.background_executor()
                    .spawn(async move { client.delete_routine(&id) })
                    .await
            };
            let _ = this.update(cx, |editor, cx| {
                match gone {
                    Ok(()) => cx.emit(EditorDone::Deleted(place.machine, id)),
                    Err(err) => {
                        editor.set_busy(Busy::Idle, cx);
                        editor.error = Some(refusal(&err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn validate_trigger(trigger: &Trigger) -> Result<(), String> {
    match trigger.kind.as_str() {
        "archive" => validate_archive_labels(&trigger.labels),
        "github" => validate_repository(&trigger.repository),
        "jira" if trigger.jql.trim().is_empty() => {
            Err("Enter a JQL query to select Jira issues.".into())
        }
        "" | "schedule" | "jira" => Ok(()),
        _ => Err(
            "Choose Schedule, Session archived, GitHub PR changed, or Jira issue changed.".into(),
        ),
    }
}

fn validate_archive_labels(labels: &[String]) -> Result<(), String> {
    if labels.len() > 12 || labels.iter().any(|label| label.chars().count() > 40) {
        return Err("Use at most 12 archive labels, each at most 40 characters.".into());
    }
    let unique: std::collections::HashSet<_> = labels.iter().collect();
    if unique.len() != labels.len() {
        return Err("Remove duplicate archive labels.".into());
    }
    Ok(())
}

fn validate_repository(repository: &str) -> Result<(), String> {
    let parts: Vec<_> = repository.split('/').collect();
    if parts.len() != 2 || !parts.iter().all(|part| valid_repository_part(part)) {
        return Err("Enter a GitHub repository as owner/repo, not a URL.".into());
    }
    Ok(())
}

fn valid_repository_part(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

/// A refusal in the server's own words, without its status.
fn refusal(err: &ev_client::Error) -> String {
    match err {
        ev_client::Error::Refused { text, .. } => crate::cards::capitalize(text),
        other => other.to_string(),
    }
}

impl Render for RoutineEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = if self.editing {
            "Edit workflow"
        } else {
            "New workflow"
        };
        let dialog = div()
            .id("routine-editor")
            .debug_selector(|| "routine-editor".into())
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .occlude()
            .track_focus(&self.focus)
            .w(px(580.))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_lg()
            .font_family(theme::SANS)
            .text_color(theme::text())
            .capture_key_down(cx.listener(Self::key))
            .capture_action(cx.listener(|this, _: &crate::editor::Send, window, cx| {
                cx.stop_propagation();
                if this.in_flight() { return; }
                if this.prompt.read(cx).focus_handle(cx).is_focused(window) {
                    this.prompt.update(cx, |editor, cx| editor.newline(&crate::editor::Newline, window, cx));
                } else if this.default_enter(window, cx) { this.save(cx); }
            }))
            .capture_action(cx.listener(|this, _: &crate::editor::Queue, _, cx| {
                cx.stop_propagation();
                this.save(cx);
            }))
            .capture_action(cx.listener(|this, _: &crate::editor::Interrupt, _, cx| {
                cx.stop_propagation();
                if !matches!(this.busy, Busy::Saving | Busy::Removing) { cx.emit(EditorDone::Closed); }
            }))
            .capture_action(cx.listener(|_, _: &crate::editor::Complete, window, cx| {
                window.focus_next();
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("workflow-fields")
                    .max_h(px(620.))
                    .overflow_y_scroll()
                    .px_6()
                    .pt_5()
                    .pb_4()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(faint(
                                "Starts a session on the executing machine. Tool actions require approval.",
                            )),
                    )
                    .child(field("Name", input(&self.name, 32.)))
                    .child(field("When", self.trigger_part(cx)))
                    .child(field("Instructions", input(&self.prompt, 88.)))
                    .child(field("Runs in", div().flex().flex_col().gap_1().child(self.place_part(cx)).child(faint("Use an existing directory on the executing machine, independent of the source workspace."))))
                    .child(field("Model", self.model_part(cx)))
                    .child(field("Enabled", self.enabled_part(cx))),
            )
            .child(self.footer(cx))
            .when(self.in_flight(), |dialog| dialog.opacity(0.65));
        deferred(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(backdrop())
                .occlude()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|editor, _, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        if !matches!(editor.busy, Busy::Saving | Busy::Removing) {
                            cx.emit(EditorDone::Closed);
                        }
                    }),
                )
                .child(dialog),
        )
        .with_priority(4)
    }
}

impl RoutineEditor {
    fn key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_flight() {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                window.prevent_default();
                cx.stop_propagation();
                if !matches!(self.busy, Busy::Saving | Busy::Removing) && !event.is_held {
                    cx.emit(EditorDone::Closed);
                }
            }
            "tab" => {
                window.prevent_default();
                cx.stop_propagation();
                if event.keystroke.modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
            }
            "space" | "enter" if self.controls.iter().any(|focus| focus.is_focused(window)) => {
                window.prevent_default();
                cx.stop_propagation();
                if !event.is_held {
                    self.activate_control(window, cx);
                }
            }
            "enter" if self.default_enter(window, cx) || event.keystroke.modifiers.platform => {
                self.enter(event, window, cx);
            }
            _ => {}
        }
    }

    fn enter(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.prevent_default();
        cx.stop_propagation();
        if event.is_held {
            return;
        }
        if self.prompt.read(cx).focus_handle(cx).is_focused(window)
            && !event.keystroke.modifiers.platform
        {
            self.prompt.update(cx, |editor, cx| {
                editor.newline(&crate::editor::Newline, window, cx);
            });
        } else {
            self.save(cx);
        }
    }

    fn default_enter(&self, window: &Window, cx: &App) -> bool {
        self.focus.is_focused(window)
            || self.controls[1].is_focused(window)
            || [
                &self.name,
                &self.prompt,
                &self.time,
                &self.text,
                &self.repository,
                &self.jql,
                &self.labels,
            ]
            .iter()
            .any(|editor| editor.read(cx).focus_handle(cx).is_focused(window))
    }

    fn activate_control(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_flight() {
            return;
        }
        let focused = self
            .controls
            .iter()
            .position(|focus| focus.is_focused(window));
        match focused {
            Some(0) if !matches!(self.busy, Busy::Saving | Busy::Removing) => {
                cx.emit(EditorDone::Closed);
            }
            Some(1) => self.save(cx),
            Some(2) => self.delete(cx),
            Some(3) => {
                self.enabled = !self.enabled;
                cx.notify();
            }
            Some(4) => {
                self.trigger.learning_only = !self.trigger.learning_only;
                cx.notify();
            }
            _ => {}
        }
    }

    fn trigger_spec(&self, cx: &App) -> Trigger {
        match self.trigger.kind.as_str() {
            "archive" => Trigger {
                kind: "archive".into(),
                labels: self
                    .labels
                    .read(cx)
                    .text()
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
                learning_only: self.trigger.learning_only,
                ..Trigger::default()
            },
            "github" => Trigger {
                kind: "github".into(),
                repository: self.repository.read(cx).text().trim().into(),
                ..Trigger::default()
            },
            "jira" => Trigger {
                kind: "jira".into(),
                jql: self.jql.read(cx).text().trim().into(),
                ..Trigger::default()
            },
            _ => Trigger {
                kind: self.trigger.kind.clone(),
                ..Trigger::default()
            },
        }
    }

    fn validate(&self, spec: &RoutineSpec, cx: &App) -> Result<(), String> {
        if spec.name.is_empty() {
            return Err("Enter a workflow name.".into());
        }
        if spec.prompt.is_empty() {
            return Err("Enter instructions for the workflow session.".into());
        }
        if spec.cwd.trim().is_empty() {
            return Err("Choose an existing directory on the executing machine.".into());
        }
        validate_trigger(&spec.trigger)?;
        if spec.trigger.is_schedule() {
            self.validate_schedule(&spec.schedule, cx)?;
        }
        Ok(())
    }

    fn validate_schedule(&self, schedule: &Schedule, cx: &App) -> Result<(), String> {
        match self.plan.shape {
            Shape::Once => match schedule.at {
                None => Err("Enter an absolute RFC3339 date and time with a zone, such as 2027-01-30T09:00:00+01:00.".into()),
                Some(at) if at <= chrono::Utc::now() => Err("Choose a one-shot date and time in the future.".into()),
                Some(_) => Ok(()),
            },
            Shape::Hourly => match self.time.read(cx).text().trim().parse::<u32>() {
                Ok(0..=59) => Ok(()),
                _ => Err("Enter a minute from 0 to 59.".into()),
            },
            Shape::Daily | Shape::Weekdays | Shape::Weekly => self.validate_day_time(cx),
            Shape::Interval if schedule.every.is_empty() => Err("Enter an interval such as 30m or 6h.".into()),
            Shape::Cron if schedule.cron.is_empty() => Err("Enter a five-field cron expression.".into()),
            _ => Ok(()),
        }
    }

    fn validate_day_time(&self, cx: &App) -> Result<(), String> {
        if parse_time(self.time.read(cx).text()).is_none() {
            return Err("Enter a time from 0:00 to 23:59.".into());
        }
        if self.plan.shape == Shape::Weekly && !self.plan.days.iter().any(|day| *day) {
            return Err("Choose at least one weekday.".into());
        }
        Ok(())
    }

    fn enabled_part(&self, cx: &mut Context<Self>) -> Div {
        div().child(
            clickable("routine-enabled")
                .track_focus(&self.controls[3])
                .flex()
                .items_center()
                .gap_2()
                .on_click(cx.listener(|editor, _, _, cx| {
                    if editor.in_flight() {
                        return;
                    }
                    editor.enabled = !editor.enabled;
                    cx.notify();
                }))
                .child(crate::notify::center::switch(self.enabled))
                .child(faint(if self.enabled { "Enabled" } else { "Disabled" })),
        )
    }

    fn trigger_part(&self, cx: &mut Context<Self>) -> Div {
        let choices = [
            ("schedule", "Schedule"),
            ("archive", "Session archived"),
            ("github", "GitHub PR changed"),
            ("jira", "Jira issue changed"),
        ];
        let mut body =
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().flex().flex_wrap().gap_1p5().children(choices.map(
                    |(kind, label)| {
                        let selected = self.trigger.kind == kind
                            || (kind == "schedule" && self.trigger.kind.is_empty());
                        Self::choice(
                            format!("trigger/{kind}"),
                            label,
                            selected,
                            cx,
                            move |editor, cx| {
                                editor.trigger.kind = kind.into();
                                editor.error = None;
                                editor.ask_preview(cx);
                                cx.notify();
                            },
                        )
                    },
                )));
        body = match self.trigger.kind.as_str() {
            "archive" => body.child(field("Labels", input(&self.labels, 32.)))
                .child(faint("Match approved archives by label. Leave blank for all labels."))
                .child(clickable("workflow-learning-only").track_focus(&self.controls[4]).flex().items_center().gap_2()
                    .on_click(cx.listener(|editor, _, _, cx| { if editor.in_flight() { return; } editor.trigger.learning_only = !editor.trigger.learning_only; cx.notify(); }))
                    .child(crate::notify::center::switch(self.trigger.learning_only)).child(faint("Only archives marked Keep for learning"))),
            "github" => body.child(field("Repository", input(&self.repository, 32.)))
                .child(faint("Use owner/repo. Run gh auth login on the executing machine."))
                .child(faint("Polls PR changes; intermediate changes may be coalesced.")),
            "jira" => body.child(field("JQL", input(&self.jql, 32.)))
                .child(faint("Set JIRA_HOST, JIRA_EMAIL and JIRA_ACCESS_TOKEN on the executing machine."))
                .child(faint("Read-only polling of issues matching this query. No issue updates or comments.")),
            "" | "schedule" => body.child(self.schedule_part(cx)),
            _ => body.child(faint("Unsupported trigger. Choose a supported trigger before saving.")),
        };
        body
    }

    fn choice(
        id: String,
        label: &str,
        selected: bool,
        cx: &mut Context<Self>,
        change: impl Fn(&mut Self, &mut Context<Self>) + Clone + 'static,
    ) -> Stateful<Div> {
        let click = change.clone();
        chip(id, label, selected)
            .on_click(cx.listener(move |editor, _, _, cx| {
                if !editor.in_flight() {
                    click(editor, cx);
                }
            }))
            .on_key_down(
                cx.listener(move |editor, event: &gpui::KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        window.prevent_default();
                        cx.stop_propagation();
                        if !event.is_held && !editor.in_flight() {
                            change(editor, cx);
                        }
                    }
                }),
            )
    }

    fn schedule_part(&self, cx: &mut Context<Self>) -> Div {
        let shapes = div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .children(SHAPES.map(|(shape, label)| {
                Self::choice(
                    format!("shape/{label}"),
                    label,
                    self.plan.shape == shape,
                    cx,
                    move |editor, cx| editor.set_shape(shape, cx),
                )
            }));
        let detail = match self.plan.shape {
            Shape::Hourly => div()
                .flex()
                .items_center()
                .gap_2()
                .child(faint("at minute"))
                .child(small_input(&self.time, 56.))
                .child(faint("of every hour")),
            Shape::Daily | Shape::Weekdays => div()
                .flex()
                .items_center()
                .gap_2()
                .child(faint("at"))
                .child(small_input(&self.time, 72.)),
            Shape::Weekly => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .children((0..7).map(|d| {
                    Self::choice(
                        format!("day/{d}"),
                        DAYS[d],
                        self.plan.days[d],
                        cx,
                        move |editor, cx| editor.toggle_day(d, cx),
                    )
                }))
                .child(div().ml_2().child(faint("at")))
                .child(small_input(&self.time, 72.)),
            Shape::Interval => div()
                .flex()
                .items_center()
                .gap_2()
                .child(faint("every"))
                .child(small_input(&self.text, 96.))
                .child(faint("such as 30m or 6h")),
            Shape::Once => div()
                .flex()
                .flex_col()
                .gap_1()
                .child(input(&self.text, 32.))
                .child(faint(
                    "Absolute date and time with zone: 2027-01-30T09:00:00+01:00",
                )),
            Shape::Cron => div()
                .flex()
                .items_center()
                .gap_2()
                .child(small_input(&self.text, 220.))
                .child(faint("minute hour day month weekday")),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(shapes)
            .child(detail)
            .children(self.preview_line())
    }

    /// How the server reads the schedule, and when it runs next.
    fn preview_line(&self) -> Option<Div> {
        let preview = self.preview.as_ref()?;
        if !preview.error.is_empty() {
            return Some(
                div()
                    .text_size(px(12.))
                    .text_color(theme::danger())
                    .child(crate::cards::capitalize(&preview.error)),
            );
        }
        let next = preview
            .next
            .first()
            .map(|t| format!(" \u{b7} next {}", theme::local(*t, "%a %-d %b, %-H:%M")))
            .unwrap_or_default();
        Some(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(12.))
                .text_color(theme::muted())
                .child(icons::icon(Icon::Repeat, 12., theme::muted()))
                .child(format!(
                    "{}{next}",
                    crate::cards::capitalize(&preview.describe)
                )),
        )
    }

    fn place_part(&self, cx: &mut Context<Self>) -> Div {
        if self.places.is_empty() {
            return div().child(faint("No machine has a checkout of this project"));
        }
        if self.editing {
            let p = &self.places[self.place];
            return div().child(div().text_size(px(13.)).child(format!(
                "{} \u{b7} {}",
                p.machine,
                tilde(&p.cwd)
            )));
        }
        div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .children(self.places.iter().enumerate().map(|(i, p)| {
                let label = if i == 0 {
                    format!("Auto: {}", p.machine)
                } else {
                    p.machine.clone()
                };
                Self::choice(
                    format!("place/{i}"),
                    &label,
                    self.place == i,
                    cx,
                    move |editor, cx| {
                        editor.place = i;
                        editor.ask_preview(cx);
                        cx.notify();
                    },
                )
            }))
            .child(
                div()
                    .w_full()
                    .pt_0p5()
                    .child(faint(&tilde(&self.places[self.place].cwd))),
            )
    }

    fn model_part(&self, cx: &mut Context<Self>) -> Div {
        let mut models: Vec<_> = self.models.iter().take(4).cloned().collect();
        if !self.model.is_empty() && !models.contains(&self.model) {
            models.push(self.model.clone());
        }
        let models = std::iter::once(String::new()).chain(models);
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(div().flex().flex_wrap().gap_1p5().children(models.map(|m| {
                let label = if m.is_empty() {
                    "Server default".to_string()
                } else {
                    m.clone()
                };
                let on = self.model == m;
                Self::choice(
                    format!("model/{label}"),
                    &label,
                    on,
                    cx,
                    move |editor, cx| {
                        editor.model.clone_from(&m);
                        cx.notify();
                    },
                )
            })))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1p5()
                    .children(EFFORTS.map(|e| {
                        let label = if e.is_empty() { "Default effort" } else { e };
                        Self::choice(
                            format!("effort/{label}"),
                            label,
                            self.effort == e,
                            cx,
                            move |editor, cx| {
                                editor.effort = e.to_string();
                                cx.notify();
                            },
                        )
                    })),
            )
    }

    /// The footer band: delete on the left, and enabled, cancel, and save
    /// on the right.
    fn footer(&self, cx: &mut Context<Self>) -> Div {
        let save_label = if self.busy == Busy::Saving {
            "Saving"
        } else {
            "Save"
        };
        div()
            .px_6()
            .py_3()
            .flex()
            .items_center()
            .gap_2()
            .rounded_b(px(12.))
            .border_t_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .children(self.editing.then(|| {
                let label = match self.busy {
                    Busy::Deleting => "Activate again to delete",
                    Busy::Removing => "Deleting",
                    _ => "Delete",
                };
                clickable("routine-delete")
                    .track_focus(&self.controls[2])
                    .h(px(30.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .text_size(px(13.))
                    .text_color(theme::danger())
                    .hover(|b| b.bg(theme::hover()))
                    .on_click(cx.listener(|editor, _, _, cx| editor.delete(cx)))
                    .child(label)
            }))
            .children(self.error.clone().map(|e| {
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(theme::danger())
                    .line_clamp(2)
                    .child(e)
            }))
            .child(div().flex_1())
            .child(
                crate::notify::button("routine-cancel".into(), "Cancel", false, false)
                    .track_focus(&self.controls[0])
                    .h(px(30.))
                    .px_3()
                    .text_size(px(13.))
                    .tab_index(0)
                    .on_click(cx.listener(|editor, _, _, cx| {
                        if !matches!(editor.busy, Busy::Saving | Busy::Removing) {
                            cx.emit(EditorDone::Closed);
                        }
                    })),
            )
            .child(
                clickable("routine-save")
                    .track_focus(&self.controls[1])
                    .h(px(30.))
                    .px_4()
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .bg(theme::text())
                    .text_color(theme::ground())
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .hover(|b| b.opacity(0.88))
                    .on_click(cx.listener(|editor, _, _, cx| editor.save(cx)))
                    .child(save_label),
            )
    }
}

/// The dim layer under a dialog.
fn backdrop() -> gpui::Rgba {
    let mut c = gpui::rgb(0x0000_0000);
    c.a = if theme::is_dark() { 0.45 } else { 0.18 };
    c
}

/// A labeled part of a form.
pub(crate) fn field(label: &'static str, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::muted())
                .child(label),
        )
        .child(body)
}

/// Focuses an editor when its box is clicked anywhere, not only on its
/// text.
fn focusing(editor: &Entity<Editor>, field: Div) -> Div {
    let editor = editor.clone();
    field
        .cursor_text()
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            editor.read(cx).focus_handle(cx).focus(window);
        })
}

/// A text box of a form, at least `height` tall.
pub(crate) fn input(editor: &Entity<Editor>, height: f32) -> Div {
    focusing(editor, div())
        .min_h(px(height))
        .px_2p5()
        .py_1p5()
        .rounded(px(7.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::ground())
        .text_size(px(13.))
        .child(editor.clone())
}

fn small_input(editor: &Entity<Editor>, width: f32) -> Div {
    focusing(editor, div())
        .w(px(width))
        .h(px(28.))
        .px_2()
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::ground())
        .text_size(px(13.))
        .font_family(theme::MONO)
        .child(div().w_full().child(editor.clone()))
}

fn faint(text: &str) -> Div {
    div()
        .text_size(px(12.))
        .text_color(theme::faint())
        .child(text.to_string())
}

/// A choice among a few, filled when picked.
pub(crate) fn chip(id: String, label: &str, on: bool) -> Stateful<Div> {
    clickable(gpui::ElementId::Name(id.into()))
        .tab_index(0)
        .h(px(26.))
        .px_2p5()
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .text_size(px(12.5))
        .when(on, |c| {
            c.bg(theme::selected())
                .border_color(theme::selected())
                .text_color(theme::text())
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!on, |c| {
            c.border_color(theme::border())
                .text_color(theme::muted())
                .hover(|c| c.bg(theme::hover()))
        })
        .child(SharedString::from(label.to_string()))
}

/// The routine as a sidebar row draws its state: its last run's session
/// when it has one.
pub fn last_session(r: &Routine) -> Option<&str> {
    r.last
        .as_ref()
        .map(|l| l.session.as_str())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_filters_have_precise_validation() {
        for repository in [
            "",
            "owner",
            "https://github.com/owner/repo",
            "owner/repo/extra",
            "../repo",
            "owner/re po",
        ] {
            assert!(
                validate_trigger(&Trigger {
                    kind: "github".into(),
                    repository: repository.into(),
                    ..Trigger::default()
                })
                .is_err(),
                "{repository}"
            );
        }
        assert!(
            validate_trigger(&Trigger {
                kind: "github".into(),
                repository: "owner/repo.name".into(),
                ..Trigger::default()
            })
            .is_ok()
        );
        assert!(
            validate_trigger(&Trigger {
                kind: "jira".into(),
                ..Trigger::default()
            })
            .is_err()
        );
        assert!(
            validate_trigger(&Trigger {
                kind: "slack".into(),
                ..Trigger::default()
            })
            .is_err()
        );
        assert!(
            validate_trigger(&Trigger {
                kind: "archive".into(),
                labels: vec!["rust".into(), "rust".into()],
                ..Trigger::default()
            })
            .is_err()
        );
    }

    #[test]
    fn one_shot_round_trip_requires_explicit_zone() {
        let plan = Plan {
            shape: Shape::Once,
            ..Plan::default()
        };
        for invalid in ["", "09:00", "2027-01-30T09:00:00", "2027-02-30T09:00:00Z"] {
            assert!(plan.schedule(invalid).at.is_none(), "{invalid}");
        }
        let schedule = plan.schedule("2027-01-30T09:00:00+01:00");
        let (restored, text) = Plan::of(&schedule);
        assert_eq!(restored.shape, Shape::Once);
        assert_eq!(restored.schedule(&text), schedule);
        assert!(schedule.cron.is_empty() && schedule.every.is_empty());
    }

    #[gpui::test]
    fn outside_click_cancels_unless_saving_or_removing(cx: &mut gpui::TestAppContext) {
        struct Host(Entity<RoutineEditor>);
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }
        let view = cx.new(|cx| RoutineEditor::new(None, vec![], vec![], cx));
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        let closed = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = closed.clone();
        cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event, _| {
                if matches!(event, EditorDone::Closed) {
                    observed.set(observed.get() + 1);
                }
            })
            .detach();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let inside =
            cx.debug_bounds("routine-editor").unwrap().origin + gpui::point(px(10.), px(10.));
        cx.simulate_click(inside, gpui::Modifiers::default());
        assert_eq!(closed.get(), 0, "inside clicks keep the editor open");
        for (busy, expected) in [(Busy::Saving, 0), (Busy::Removing, 0), (Busy::Idle, 1)] {
            view.update(cx, |view, cx| {
                view.busy = busy;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            cx.simulate_click(gpui::point(px(1.), px(1.)), gpui::Modifiers::default());
            assert_eq!(closed.get(), expected);
        }
    }

    #[gpui::test]
    fn workflow_initial_enter_and_command_enter_submit(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| RoutineEditor::new(None, vec![], vec![], cx));
        cx.update(|window, cx| {
            cx.bind_keys(crate::editor::bindings());
            view.read(cx).focus_name(window, cx);
        });
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |this, _| assert!(this.error.is_some()));
        view.update(cx, |this, _| this.error = None);
        focus_field(&view, 3, cx);
        cx.simulate_keystrokes("cmd-enter");
        view.read_with(cx, |this, cx| {
            assert!(this.error.is_some());
            assert_eq!(this.prompt.read(cx).text(), "");
        });
    }

    #[gpui::test]
    fn workflow_default_is_save_and_other_controls_do_not_submit(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| RoutineEditor::new(None, vec![], vec![], cx));
        cx.update(|window, cx| {
            cx.bind_keys(crate::editor::bindings());
            let this = view.read(cx);
            this.focus_name(window, cx);
            assert!(this.controls[1].is_focused(window));
            this.controls[3].focus(window);
        });
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |this, _| {
            assert!(!this.enabled);
            assert!(this.error.is_none());
        });
    }

    #[gpui::test]
    fn workflow_pending_save_freezes_draft_and_models_preserve_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| RoutineEditor::new(None, vec![], vec![], cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        view.update(cx, |this, cx| {
            this.name
                .update(cx, |editor, cx| editor.set_text("My draft", cx));
            this.model = "custom-model".into();
            this.set_busy(Busy::Saving, cx);
            this.set_models(vec!["other-model".into()], cx);
        });
        focus_field(&view, 0, cx);
        cx.simulate_keystrokes("x enter");
        cx.update(|window, cx| view.read(cx).controls[3].focus(window));
        cx.simulate_keystrokes("space");
        view.read_with(cx, |this, cx| {
            assert_eq!(this.name.read(cx).text(), "My draft");
            assert_eq!(this.model, "custom-model");
            assert!(this.enabled);
            assert_eq!(this.busy, Busy::Saving);
            assert!(this.error.is_none());
        });
        view.update(cx, |this, cx| this.set_busy(Busy::Idle, cx));
        focus_field(&view, 0, cx);
        cx.simulate_keystrokes("end x");
        view.read_with(cx, |this, cx| {
            assert_eq!(this.name.read(cx).text(), "My draftx");
        });
    }

    #[gpui::test]
    fn workflow_switches_never_submit_hidden_trigger_fields(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| RoutineEditor::new(None, vec![], vec![], cx));
        view.update(cx, |this, cx| {
            this.repository
                .update(cx, |e, cx| e.set_text("owner/repo", cx));
            this.jql
                .update(cx, |e, cx| e.set_text("project = TEAM", cx));
            this.labels
                .update(cx, |e, cx| e.set_text("rust, reviewed", cx));
            this.trigger.learning_only = true;
            for kind in ["archive", "github", "jira", "schedule"] {
                this.trigger.kind = kind.into();
                let trigger = this.trigger_spec(cx);
                assert_eq!(!trigger.repository.is_empty(), kind == "github");
                assert_eq!(!trigger.jql.is_empty(), kind == "jira");
                assert_eq!(!trigger.labels.is_empty(), kind == "archive");
                assert_eq!(trigger.learning_only, kind == "archive");
                if kind != "schedule" {
                    assert_eq!(this.schedule(cx), Schedule::default());
                }
            }
        });
    }

    #[gpui::test]
    fn saved_event_filters_round_trip_through_editor(cx: &mut gpui::TestAppContext) {
        for trigger in [
            Trigger {
                kind: "archive".into(),
                labels: vec!["rust".into(), "reviewed".into()],
                learning_only: true,
                ..Trigger::default()
            },
            Trigger {
                kind: "github".into(),
                repository: "owner/repo".into(),
                ..Trigger::default()
            },
            Trigger {
                kind: "jira".into(),
                jql: "project = TEAM".into(),
                ..Trigger::default()
            },
        ] {
            let routine = Routine {
                trigger: trigger.clone(),
                enabled: false,
                ..Routine::default()
            };
            let (view, cx) =
                cx.add_window_view(|_, cx| RoutineEditor::new(Some(&routine), vec![], vec![], cx));
            view.read_with(cx, |this, cx| {
                assert_eq!(this.trigger_spec(cx), trigger);
                assert_eq!(this.schedule(cx), Schedule::default());
                assert!(!this.enabled);
            });
        }
    }

    fn focus_field(view: &Entity<RoutineEditor>, index: usize, cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            let this = view.read(cx);
            let field = [&this.name, &this.time, &this.text, &this.prompt][index];
            window.focus(&field.read(cx).focus_handle(cx));
        });
    }

    #[gpui::test]
    fn enter_in_routine_single_line_fields_saves(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| RoutineEditor::new(None, vec![], vec![], cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        for (shape, index) in [
            (Shape::Daily, 0),
            (Shape::Hourly, 1),
            (Shape::Daily, 1),
            (Shape::Weekdays, 1),
            (Shape::Weekly, 1),
            (Shape::Cron, 2),
            (Shape::Interval, 2),
        ] {
            view.update(cx, |this, cx| {
                this.set_shape(shape, cx);
                this.error = None;
            });
            focus_field(&view, index, cx);
            cx.simulate_keystrokes("enter");
            view.read_with(cx, |this, _| {
                assert_eq!(
                    this.error.as_deref(),
                    Some("No machine has a checkout of this project to run it in"),
                    "{shape:?} field {index}"
                );
            });
        }
    }

    #[gpui::test]
    fn routine_enter_preserves_pending_and_delete_safety(cx: &mut gpui::TestAppContext) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let place = Place {
            machine: "test".into(),
            cwd: "/tmp".into(),
            client: Client::new(
                ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
                "viewer",
            ),
        };
        let (view, cx) =
            cx.add_window_view(|_, cx| RoutineEditor::new(None, vec![place], vec![], cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        for busy in [Busy::Saving, Busy::Deleting, Busy::Removing] {
            for index in 0..3 {
                view.update(cx, |this, cx| {
                    this.set_shape(
                        if index == 2 {
                            Shape::Cron
                        } else {
                            Shape::Daily
                        },
                        cx,
                    );
                    this.previewing = None;
                    this.name.update(cx, |e, cx| e.set_text("Review", cx));
                    this.prompt
                        .update(cx, |e, cx| e.set_text("Review changes", cx));
                    this.busy = busy;
                    this.error = Some("Keep this error".into());
                    assert!(this.spec(cx).is_some());
                });
                focus_field(&view, index, cx);
                cx.simulate_keystrokes("enter");
                view.read_with(cx, |this, _| {
                    assert_eq!(this.busy, busy, "{busy:?} field {index}");
                    assert_eq!(this.error.as_deref(), Some("Keep this error"));
                });
                assert_eq!(
                    listener.accept().unwrap_err().kind(),
                    std::io::ErrorKind::WouldBlock,
                    "Enter must not start a PUT while {busy:?}"
                );
            }
        }
    }

    #[gpui::test]
    fn routine_prompt_stays_multiline_without_submitting(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| RoutineEditor::new(None, vec![], vec![], cx));
        cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
        focus_field(&view, 3, cx);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |this, cx| {
            assert_eq!(this.prompt.read(cx).text(), "\n");
            assert!(this.error.is_none());
        });
        cx.simulate_keystrokes("shift-enter");
        view.read_with(cx, |this, cx| {
            assert_eq!(this.prompt.read(cx).text(), "\n\n");
            assert!(this.error.is_none());
        });
        cx.simulate_keystrokes("cmd-enter");
        view.read_with(cx, |this, cx| {
            assert_eq!(this.prompt.read(cx).text(), "\n\n");
            assert_eq!(
                this.error.as_deref(),
                Some("No machine has a checkout of this project to run it in")
            );
        });
    }

    #[test]
    fn plans_round_trip_through_schedules() {
        for cron in ["0 9 * * 1-5", "30 7 * * *", "15 * * * *", "0 10 * * 1,4"] {
            let (plan, text) = Plan::of(&Schedule {
                cron: cron.into(),
                ..Schedule::default()
            });
            assert_ne!(plan.shape, Shape::Cron, "{cron}");
            assert_eq!(plan.schedule(&text).cron, cron);
        }
        let (plan, text) = Plan::of(&Schedule {
            cron: "5 4 * 2 *".into(),
            ..Schedule::default()
        });
        assert_eq!((plan.shape, text.as_str()), (Shape::Cron, "5 4 * 2 *"));
        let (plan, text) = Plan::of(&Schedule {
            every: "6h".into(),
            ..Schedule::default()
        });
        assert_eq!(plan.schedule(&text).every, "6h");
        assert_eq!(parse_time("9"), Some((9, 0)));
        assert_eq!(parse_time("21:05"), Some((21, 5)));
        assert_eq!(parse_time("25:00"), None);
    }
}
