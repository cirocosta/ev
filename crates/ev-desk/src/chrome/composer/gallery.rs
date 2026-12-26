//! Fixed synthetic specimens rendered by the production composer.

use super::{Composer, Mode, Send, View, show};
use crate::chrome::attach::{Attachments, State};
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::picker::{self, Staged};
use crate::chrome::plan;
use crate::icons::Mark;
use crate::keys::Keys;
use crate::theme::{Styles, role, space};
use ev_draw::color::Paint;
use ev_live::{Models, PendingInput, Provider, RequestId, SubmitMode};
use ev_protocol::{Query, QueryOption, Question};
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};
use std::sync::Arc;

const NAMES: [&str; 13] = [
    "Idle",
    "Draft",
    "Running · steer or queue",
    "Slash commands",
    "Plan",
    "Goal · working",
    "Goal · paused",
    "Pending inputs",
    "Question · saved draft",
    "Send failure",
    "Control handover",
    "Stopping / closed",
    "Shell",
];

fn models() -> Models {
    let models = ["gpt-6.1-sol", "gpt-6.1-terra"];
    Models {
        models: Vec::new(),
        efforts: vec!["low".into(), "high".into()],
        providers: vec![Provider {
            name: "codex".into(),
            models: models.map(String::from).into(),
            model_efforts: models
                .map(|model| {
                    (
                        model.into(),
                        ["low", "medium", "high", "xhigh", "max"]
                            .map(String::from)
                            .into(),
                    )
                })
                .into(),
            ..Provider::default()
        }],
    }
}

/// Each specimen owns its field, slash choices and question answers.
pub(crate) struct Atlas {
    composers: [Composer; NAMES.len()],
    question: Question,
    waiting: Vec<PendingInput>,
    closed: bool,
}

impl Atlas {
    pub(crate) fn new() -> Self {
        let mut composers = std::array::from_fn(|_| Composer::new(""));
        composers[1] = Composer::new("Keep the input simple.\nPreserve the useful context.");
        composers[3] = Composer::new("/model ");
        composers[3].models = Some(Arc::new(models()));
        composers[3].set_settings("codex", "gpt-6.1-sol", "high");
        for composer in &mut composers[4..7] {
            composer.field.set_text("Review the proposed change.");
        }
        composers[8] = Composer::new("My saved message stays here.");
        composers[9] = Composer::new("Please keep this draft.");
        composers[9].error =
            Some("Could not send: connection lost. Your message is back in the box.".into());
        composers[10] = Composer::new("Continue from this draft.");
        composers[10].set_controller("terminal-1", false);
        composers[11].stop_sent(RequestId(1));
        composers[12] = Composer::new("!printf '%s\\n' hello");
        let question = Question {
            id: "gallery-question".into(),
            call_id: "gallery-call".into(),
            questions: vec![Query {
                question: "Which direction should we take?".into(),
                options: vec![
                    QueryOption {
                        title: "Keep it simple".into(),
                        recommended: true,
                        ..QueryOption::default()
                    },
                    QueryOption {
                        title: "Explore another option".into(),
                        ..QueryOption::default()
                    },
                ],
                ..Query::default()
            }],
        };
        let waiting = [false, true]
            .into_iter()
            .enumerate()
            .map(|(at, recorded)| PendingInput {
                id: format!("gallery-{at}").into(),
                text: if recorded {
                    "Review the final result"
                } else {
                    "Check the change"
                }
                .into(),
                mode: SubmitMode::Queue,
                from_voice: false,
                mine: true,
                recorded,
                removing: false,
                uncertain: false,
                opening: false,
            })
            .collect();
        Self {
            composers,
            question,
            waiting,
            closed: false,
        }
    }

    // one fixed grid and its local widget outcomes.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        keys: &Keys,
        marks: &mut Vec<Mark>,
        width: f32,
    ) {
        // columns keep the three modes adjacent and let the question use its
        // natural height. a narrow window stacks the same specimens.
        let (columns, pane_width) = if width < 1000.0 {
            (1, width)
        } else {
            (3, (width - 2.0 * space::S12).max(0.0) / 3.0)
        };
        let row = if columns == 1 {
            Style::column()
        } else {
            Style::row()
        }
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S12)
        .align(Align::Start, Align::Start);
        ui.container(Id::new("composer-atlas"), &row, |ui| {
            for column in 0..columns {
                let stack = Style::column()
                    .size(Sizing::GROW, Sizing::FIT)
                    .gap(space::S8);
                ui.container(Id::new("stack").with(column as u64), &stack, |ui| {
                    let range = if columns == 1 {
                        0..NAMES.len()
                    } else if column + 1 == columns {
                        column * 4..NAMES.len()
                    } else {
                        column * 4..column * 4 + 4
                    };
                    for at in range {
                        let card = Style::column()
                            .size(Sizing::GROW, Sizing::FIT)
                            .border(1.0, Paint::indexed(role::LINE))
                            .radius(8.0)
                            .padding(Edges {
                                left: 0.0,
                                top: space::S8,
                                right: 0.0,
                                bottom: 0.0,
                            });
                        // identity follows the specimen, not its responsive column.
                        ui.absolute_scope(Id::new("gallery-composer").with(at as u64), |ui| {
                            let specimen = ui.scoped(Id::new("specimen"));
                            ui.container(Id::new("specimen"), &card, |ui| {
                                let heading = Style::row()
                                    .size(Sizing::GROW, Sizing::FIT)
                                    .padding(Edges::xy(space::S12, 0.0))
                                    .gap(space::S8)
                                    .align(Align::Start, Align::Center);
                                ui.container(Id::new("heading"), &heading, |ui| {
                                    ui.label(Id::new("name"), NAMES[at], &styles.title, false);
                                    if at == 1 {
                                        let composer = &mut self.composers[at];
                                        for (variant, id, label) in [
                                            (0, "plain", "Plain"),
                                            (1, "uploading", "Uploading"),
                                            (2, "failed", "Failed"),
                                        ] {
                                            let state = composer
                                                .attach
                                                .chips()
                                                .first()
                                                .map(|chip| &chip.state);
                                            let selected = match variant {
                                                0 => state.is_none(),
                                                1 => matches!(state, Some(State::Uploading(_))),
                                                _ => matches!(state, Some(State::Failed(_))),
                                            };
                                            if button(
                                                ui,
                                                styles,
                                                None,
                                                Id::new(id),
                                                Button::new(Kind::Ghost, label).on(selected),
                                            ) {
                                                composer.attach = Attachments::default();
                                                composer.dismiss();
                                                let state = match variant {
                                                    1 => Some(State::Uploading(62)),
                                                    2 => Some(State::Failed(
                                                        "Upload interrupted".into(),
                                                    )),
                                                    _ => None,
                                                };
                                                if let Some(state) = state {
                                                    composer.attach.stage(
                                                        "screenshot.png",
                                                        state,
                                                        false,
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    if at == 3 {
                                        let composer = &mut self.composers[at];
                                        if button(
                                            ui,
                                            styles,
                                            None,
                                            Id::new("choices"),
                                            Button::new(Kind::Ghost, "Choices"),
                                        ) {
                                            composer.models = Some(Arc::new(models()));
                                            composer.staged = Staged::default();
                                            composer.clear_box();
                                            composer.set_box("/model ");
                                        }
                                        if button(
                                            ui,
                                            styles,
                                            None,
                                            Id::new("staged"),
                                            Button::new(Kind::Ghost, "Staged"),
                                        ) {
                                            let mut catalog = models();
                                            catalog.providers.push(Provider {
                                                name: "example".into(),
                                                models: vec!["gpt-6.1-sol".into()],
                                                ..Provider::default()
                                            });
                                            composer.models = Some(Arc::new(catalog));
                                            composer.clear_box();
                                            composer.apply_pick(picker::Out {
                                                model: Some((
                                                    "example".into(),
                                                    "gpt-6.1-sol".into(),
                                                )),
                                                effort: Some("low".into()),
                                                ..picker::Out::default()
                                            });
                                        }
                                    }
                                    if at == 10
                                        && button(
                                            ui,
                                            styles,
                                            None,
                                            Id::new("confirm"),
                                            Button::new(Kind::Ghost, "Confirm state"),
                                        )
                                    {
                                        self.composers[at].confirm =
                                            if self.composers[at].confirm.is_some() {
                                                None
                                            } else {
                                                Some(Send::Queue)
                                            };
                                    }
                                    if at == 11
                                        && button(
                                            ui,
                                            styles,
                                            None,
                                            Id::new("closed"),
                                            Button::new(
                                                Kind::Ghost,
                                                if self.closed {
                                                    "Show stopping"
                                                } else {
                                                    "Show closed"
                                                },
                                            ),
                                        )
                                    {
                                        self.closed = !self.closed;
                                    }
                                });
                                let mode = match at {
                                    4 => Mode::Plan,
                                    5 => Mode::Goal,
                                    6 => Mode::GoalPaused,
                                    _ => Mode::Compose,
                                };
                                let view = View {
                                    pane_width,
                                    mode,
                                    inset: crate::theme::size::INSET,
                                    machine: None,
                                    question: (at == 8).then_some(&self.question),
                                    running: matches!(at, 2 | 5 | 11),
                                    shell_running: false,
                                    work_above: false,
                                    closed: at == 11 && self.closed,
                                    pending: 0,
                                    waiting: if at == 7 { &self.waiting } else { &[] },
                                    keys,
                                    planning_pending: None,
                                    open_turn: None,
                                    plan: (at == 4).then_some(plan::View {
                                        label: "Plan ready",
                                        lit: true,
                                        path: None,
                                        note: "Ready for review",
                                        changed: false,
                                        implement: Some("Implement plan"),
                                    }),
                                    voice: false,
                                    goes_on: false,
                                };
                                let composer = &mut self.composers[at];
                                let active = {
                                    let geometry = ui.geometry();
                                    let mut node = ui.focused().and_then(|id| geometry.get(id));
                                    let mut active = false;
                                    while let Some(at) = node {
                                        if at.id() == specimen {
                                            active = true;
                                            break;
                                        }
                                        node = at.parent().and_then(|parent| geometry.node(parent));
                                    }
                                    active
                                };
                                let mut out = None;
                                if active {
                                    out =
                                        Some(show(ui, styles, composer, &view, marks, None, None));
                                } else {
                                    // initial and background specimens cannot take the
                                    // keyboard; an interacted specimen keeps normal focus.
                                    ui.without_focus_requests(|ui| {
                                        out = Some(show(
                                            ui, styles, composer, &view, marks, None, None,
                                        ));
                                    });
                                }
                                let out = out.expect("composer declared");
                                // bind after declaration so the first presented frame already
                                // routes immediate typing from these controls to its own field.
                                if let Some(field) = composer.field_id {
                                    let controls: &[&str] = match at {
                                        1 => &["plain", "uploading", "failed"],
                                        3 => &["choices", "staged"],
                                        _ => &[],
                                    };
                                    ui.scope(Id::new("heading"), |ui| {
                                        for id in controls {
                                            ui.pointer_focus(Id::new(id), field);
                                        }
                                    });
                                }

                                // these are local demonstrations. no outcome reaches Desk's
                                // request, attachment, editor or plan handlers.
                                if at == 8 {
                                    let step = composer.form.step();
                                    if let (Some(option), Some(query)) =
                                        (out.answer.option, self.question.questions.get(step))
                                    {
                                        composer.form.pick(query, option);
                                    }
                                    if let Some(delta) = out.answer.step {
                                        if composer
                                            .form
                                            .go(delta, self.question.questions.len())
                                            .is_some()
                                        {
                                            composer.say("Answers accepted locally.");
                                            composer.form.message_mode = true;
                                        }
                                        ui.request_frame();
                                    }
                                    if out.answer.message_mode {
                                        composer.form.message_mode = true;
                                        composer.focus();
                                        ui.request_frame();
                                    }
                                    if out.resume {
                                        composer.form.message_mode = false;
                                        ui.request_frame();
                                    }
                                }
                                if let Some(id) = out.discard {
                                    self.waiting.retain(|input| input.id.as_ref() != id);
                                    ui.request_frame();
                                }
                                if let Some(id) = out.chips.remove {
                                    composer.attach.remove(id);
                                    composer.dismiss();
                                    ui.request_frame();
                                }
                                if let Some(id) = out.chips.retry {
                                    drop(composer.attach.retry(id));
                                    composer.say("Retry simulated locally; no upload started.");
                                    ui.request_frame();
                                }
                                if out.submitted.is_some() {
                                    match composer.attach.ready() {
                                        Ok(_) => composer
                                            .say("Message accepted locally; no request sent."),
                                        Err(why) => composer.say(why),
                                    }
                                    ui.request_frame();
                                }
                                if out.escape && matches!(at, 2 | 5 | 11) {
                                    composer.say("Stop simulated locally.");
                                    ui.request_frame();
                                }
                                if out.command.is_some()
                                    || out.plan.is_some()
                                    || out.edit
                                    || !out.pasted.is_empty()
                                {
                                    composer.say("Preview only; no request sent.");
                                    ui.request_frame();
                                }
                                if out.redraw || out.answer.option.is_some() {
                                    ui.request_frame();
                                }
                            });
                        });
                    }
                });
            }
        });
    }
}
