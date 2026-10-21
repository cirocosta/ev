//! Routines: prompts the reader schedules on a machine or a project.
//! The editor writes one in plain parts (a name, a prompt, a schedule
//! picked from common shapes or written as cron, and where it runs) and
//! shows, as the reader types, how the server reads the schedule.

use std::time::Duration;

use ev_client::{Client, Preview, Routine, RoutineSpec, Schedule};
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
}

const SHAPES: [(Shape, &str); 6] = [
    (Shape::Hourly, "Hourly"),
    (Shape::Daily, "Daily"),
    (Shape::Weekdays, "Weekdays"),
    (Shape::Weekly, "Weekly"),
    (Shape::Interval, "Interval"),
    (Shape::Cron, "Cron"),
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
    _editors: Vec<Subscription>,
}

/// What the editor is doing beyond waiting for the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    Idle,
    Saving,
    /// Delete is armed; stays set while the DELETE is in flight.
    Deleting,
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
                    EditorEvent::Interrupt => cx.emit(EditorDone::Closed),
                    _ => {}
                },
            )
        };
        let subscriptions = vec![
            keys(cx, &name, true),
            keys(cx, &prompt, false),
            keys(cx, &time, true),
            keys(cx, &text, true),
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

    /// Puts the cursor in the name.
    pub fn focus_name(&self, window: &mut Window, cx: &App) {
        self.name.read(cx).focus_handle(cx).focus(window);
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
        self.plan.schedule(self.text.read(cx).text())
    }

    /// Asks the server how it reads the schedule, a moment after the
    /// last change.
    fn ask_preview(&mut self, cx: &mut Context<Self>) {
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
        self.busy = Busy::Saving;
        self.error = None;
        cx.notify();
        let client = place.client.clone();
        cx.spawn(async move |this, cx| {
            let saved = cx
                .background_executor()
                .spawn(async move { client.put_routine(&spec) })
                .await;
            let _ = this.update(cx, |editor, cx| {
                editor.busy = Busy::Idle;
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
        if self.busy != Busy::Deleting {
            self.busy = Busy::Deleting;
            cx.notify();
            return;
        }
        let Some(place) = self.places.get(self.place).cloned() else {
            return;
        };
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
                    Err(err) => editor.error = Some(refusal(&err)),
                }
                cx.notify();
            });
        })
        .detach();
    }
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
            "Edit routine"
        } else {
            "New routine"
        };
        let dialog = div()
            .id("routine-editor")
            .occlude()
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
            .on_key_down(cx.listener(|_, e: &gpui::KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    cx.emit(EditorDone::Closed);
                }
            }))
            .child(
                div()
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
                                "Runs a prompt on a schedule, as a session of its own, \
                                 on the machine that keeps it.",
                            )),
                    )
                    .child(field("Name", input(&self.name, 32.)))
                    .child(field("Prompt", input(&self.prompt, 88.)))
                    .child(field("Schedule", self.schedule_part(cx)))
                    .child(field("Runs in", self.place_part(cx)))
                    .child(field("Model", self.model_part(cx))),
            )
            .child(self.footer(cx));
        deferred(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(backdrop())
                .child(dialog),
        )
        .with_priority(4)
    }
}

impl RoutineEditor {
    fn schedule_part(&self, cx: &mut Context<Self>) -> Div {
        let shapes = div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .children(SHAPES.map(|(shape, label)| {
                chip(format!("shape/{label}"), label, self.plan.shape == shape)
                    .on_click(cx.listener(move |editor, _, _, cx| editor.set_shape(shape, cx)))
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
                    chip(format!("day/{d}"), DAYS[d], self.plan.days[d])
                        .on_click(cx.listener(move |editor, _, _, cx| editor.toggle_day(d, cx)))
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
                chip(format!("place/{i}"), &label, self.place == i).on_click(cx.listener(
                    move |editor, _, _, cx| {
                        editor.place = i;
                        editor.ask_preview(cx);
                        cx.notify();
                    },
                ))
            }))
            .child(
                div()
                    .w_full()
                    .pt_0p5()
                    .child(faint(&tilde(&self.places[self.place].cwd))),
            )
    }

    fn model_part(&self, cx: &mut Context<Self>) -> Div {
        let models = std::iter::once(String::new()).chain(self.models.iter().take(4).cloned());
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
                chip(format!("model/{label}"), &label, on).on_click(cx.listener(
                    move |editor, _, _, cx| {
                        editor.model.clone_from(&m);
                        cx.notify();
                    },
                ))
            })))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1p5()
                    .children(EFFORTS.map(|e| {
                        let label = if e.is_empty() { "Default effort" } else { e };
                        chip(format!("effort/{label}"), label, self.effort == e).on_click(
                            cx.listener(move |editor, _, _, cx| {
                                editor.effort = e.to_string();
                                cx.notify();
                            }),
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
                let label = if self.busy == Busy::Deleting {
                    "Click again to delete"
                } else {
                    "Delete"
                };
                clickable("routine-delete")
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
                clickable("routine-enabled")
                    .flex()
                    .items_center()
                    .gap_2()
                    .mr_2()
                    .text_size(px(12.5))
                    .text_color(theme::muted())
                    .on_click(cx.listener(|editor, _, _, cx| {
                        editor.enabled = !editor.enabled;
                        cx.notify();
                    }))
                    .child(crate::notify::center::switch(self.enabled))
                    .child("Enabled"),
            )
            .child(
                crate::notify::button("routine-cancel".into(), "Cancel", false, false)
                    .h(px(30.))
                    .px_3()
                    .text_size(px(13.))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorDone::Closed))),
            )
            .child(
                clickable("routine-save")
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
        for busy in [Busy::Saving, Busy::Deleting] {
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
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |this, _| assert!(this.error.is_none()));
        cx.simulate_keystrokes("shift-enter");
        view.read_with(cx, |this, cx| {
            assert_eq!(this.prompt.read(cx).text(), "\n");
            assert!(this.error.is_none());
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
