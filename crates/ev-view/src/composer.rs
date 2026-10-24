//! The box under a transcript where the reader writes to the session,
//! with what waits to run above it and who has control below it.

use gpui::{
    AnyElement, ClickEvent, Corner, ElementId, Entity, FontWeight, IntoElement, ParentElement,
    SharedString, Styled, Window, anchored, deferred, div, prelude::*, px,
};

use crate::cards::clickable;
use crate::commands::Suggestion;
use crate::editor::Editor;
use crate::icons::{self, Icon};
use crate::session::SessionView;
use crate::theme;

/// Who may send input to the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// This viewer.
    Mine,
    /// Nobody; the first client to act takes control.
    Free,
    /// Another client, by its id.
    Other(String),
}

impl Control {
    pub fn of(controller: &str, me: &str) -> Self {
        match controller {
            "" => Control::Free,
            c if c == me => Control::Mine,
            c => Control::Other(c.to_string()),
        }
    }
}

/// A client id in words: terminals use plain ids, viewers and subagent
/// runners a prefix.
pub fn who(client: &str) -> &'static str {
    if client == "?" {
        "another client"
    } else if client.starts_with("ev-view-") {
        "another viewer"
    } else if client.starts_with("subagent-") {
        "its parent session"
    } else {
        "a terminal"
    }
}

/// Input on its way to the session or waiting there to run.
pub struct Waiting {
    pub input: Option<String>,
    pub removing: bool,
    pub label: &'static str,
    pub text: String,
}

/// A menu of the message box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picker {
    Model,
    Effort,
}

/// The model and effort the next message runs with, and what may be
/// picked.
pub struct Choice<'a> {
    pub model: &'a str,
    pub effort: &'a str,
    pub provider: &'a str,
    pub models: &'a ev_client::Models,
    pub efforts: &'a [String],
    pub open: Option<Picker>,
    pub view: &'a Entity<SessionView>,
}

/// The chips above the box: the commands that match what follows `/`,
/// or else the session's next step to write.
pub enum Chips<'a> {
    None,
    /// Draft comments wait: how many, sent as a review.
    Review(usize),
    Commands {
        items: &'a [Suggestion],
        at: usize,
    },
    Next(&'a str),
}

pub struct Composer<'a> {
    pub editor: &'a Entity<Editor>,
    pub choice: Choice<'a>,
    pub chips: Chips<'a>,
    pub planning: Option<&'a ev_protocol::PlanningState>,
    /// The images that go with the next message, as chips.
    pub attachments: Option<AnyElement>,
    /// The voice's bar, while the voice is on the session.
    pub voice: Option<AnyElement>,
    pub control: Control,
    pub waiting: Vec<Waiting>,
    pub notice: Option<String>,
    /// A side question and its answer, above the box.
    pub aside: Option<AnyElement>,
    /// A recorded conversation attached to this session's input.
    pub context: Option<AnyElement>,
    pub surface_height: f32,
    pub closed: bool,
    pub empty: bool,
    /// Whether a dictation holds the box: nothing sends until it ends.
    pub dictating: bool,
}

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut gpui::App)>;

impl Composer<'_> {
    fn hint(&self, cx: &gpui::App) -> SharedString {
        match &self.chips {
            Chips::Commands { items, at } => items
                .get(*at)
                .map_or_else(
                    || crate::shortcuts::hints::clear(cx),
                    |s| {
                        if s.pick == crate::commands::Pick::Unavailable {
                            "Unavailable".into()
                        } else {
                            s.detail.clone()
                        }
                    },
                )
                .into(),
            _ => crate::shortcuts::hints::composer(
                self.empty,
                self.voice.is_some(),
                self.dictating,
                cx,
            ),
        }
    }

    pub fn render(self, send: OnClick, cx: &gpui::App) -> AnyElement {
        let column = div()
            .debug_selector(|| "session-composer".into())
            .w_full()
            .max_w(px(theme::READING_MEASURE))
            .flex()
            .flex_col();
        if self.closed {
            return center(
                column.child(
                    div()
                        .py_3()
                        .text_xs()
                        .text_color(theme::faint())
                        .child("This session is closed"),
                ),
            );
        }
        let waiting = self
            .waiting
            .iter()
            .map(|w| waiting_row(w, &self.control, self.choice.view));
        let unavailable = match &self.chips {
            Chips::Commands { items, at } => items
                .get(*at)
                .filter(|s| s.pick == crate::commands::Pick::Unavailable),
            _ => None,
        };
        let hint = self.hint(cx);
        let footer = footer(&self.control, self.empty, send, pickers(&self.choice), hint);
        let docked = self.context.is_some();
        let chips = if docked && matches!(self.chips, Chips::Next(_)) {
            next_step(&self.chips, self.choice.view)
        } else {
            chips(&self.chips, self.choice.view, cx)
        };
        let field = if docked {
            field_with_height(self.editor, (self.surface_height * 0.22).clamp(66., 160.))
        } else {
            field(self.editor)
        };
        let column = column.children(waiting);
        let mut column = column.children(unavailable.map(unavailable_hint));
        if let Some(plan) = self.planning {
            let view = self.choice.view.clone();
            column = column.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .pb_1()
                    .text_xs()
                    .child(
                        div()
                            .text_color(if plan.enabled {
                                theme::accent()
                            } else {
                                theme::faint()
                            })
                            .child(if plan.enabled { "Plan mode" } else { "Plan" }),
                    )
                    .child(
                        clickable("planning-document")
                            .debug_selector(|| "planning-document".into())
                            .text_color(theme::muted())
                            .hover(|s| s.text_color(theme::accent()))
                            .on_click(move |_, _, cx| view.update(cx, SessionView::open_plan))
                            .child(plan.path.clone()),
                    ),
            );
        }
        column = column.children(self.aside);
        if let Some(notice) = self.notice {
            column = column.child(
                div()
                    .px_2()
                    .pb_1()
                    .text_xs()
                    .text_color(theme::accent())
                    .child(notice),
            );
        }
        if let Some(context) = self.context {
            return center(column.children(chips).child(dock_shell(
                context,
                self.attachments,
                self.voice,
                field,
                footer,
            )));
        }
        center(
            column
                .children(self.attachments)
                .children(chips)
                .children(self.voice)
                .child(field)
                .child(footer),
        )
    }
}

/// One shared outline joins the reference panel to the main session's input.
fn dock_shell(
    context: AnyElement,
    attachments: Option<AnyElement>,
    voice: Option<AnyElement>,
    field: gpui::Div,
    footer: gpui::Div,
) -> gpui::Div {
    div()
        .debug_selector(|| "context-dock-shell".into())
        .w_full()
        .min_w_0()
        .rounded(px(12.))
        .border_1()
        .border_color(theme::border())
        .overflow_hidden()
        .child(context)
        .child(
            div()
                .px_3()
                .pb_2()
                .children(attachments)
                .children(voice)
                .child(field.border_0())
                .child(footer.mt_0()),
        )
}

/// Unavailable commands explain their prerequisite without pushing the send button offscreen.
fn unavailable_hint(suggestion: &Suggestion) -> gpui::Div {
    div()
        .debug_selector(|| "command-unavailable".into())
        .px_2()
        .pb_1()
        .text_xs()
        .text_color(theme::muted())
        .whitespace_normal()
        .child(suggestion.detail.clone())
}

/// The most chips a row draws; the rest would sit past its edge.
pub const MAX_CHIPS: usize = 12;

/// One row of pill chips that clips with a fade at its right edge.
fn chips(chips: &Chips, view: &Entity<SessionView>, cx: &gpui::App) -> Option<gpui::Div> {
    let row = div().flex().items_center().gap_1p5().overflow_hidden();
    let row = match *chips {
        Chips::None => return None,
        Chips::Review(count) => {
            let view = view.clone();
            row.child(
                chip("chip-review", true)
                    .flex_none()
                    .text_color(theme::text())
                    .hover(|c| c.bg(theme::hover()))
                    .on_click(move |_, _, cx| view.update(cx, |v, cx| v.send(false, false, cx)))
                    .child(format!("{} · Send review", crate::review::count(count))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(crate::shortcuts::hints::review(cx)),
            )
        }
        Chips::Next(text) => {
            let view = view.clone();
            let text = text.to_string();
            let line = text.lines().next().unwrap_or_default().to_string();
            row.child(
                chip("chip-next", false)
                    .min_w_0()
                    .text_color(theme::faint())
                    .hover(|c| c.bg(theme::hover()).text_color(theme::muted()))
                    .on_click(move |_, _, cx| {
                        let text = text.clone();
                        view.update(cx, |v, cx| v.use_next(&text, cx));
                    })
                    .child(div().min_w_0().truncate().child(line)),
            )
        }
        Chips::Commands { items: [], .. } => row.child(
            div()
                .h(px(24.))
                .flex()
                .items_center()
                .px_1()
                .text_xs()
                .text_color(theme::faint())
                .child("No command matches"),
        ),
        Chips::Commands { items, at } => {
            row.children(items.iter().take(MAX_CHIPS).enumerate().map(|(ix, s)| {
                let view = view.clone();
                chip(ElementId::Name(format!("chip-{ix}").into()), ix == at)
                    .flex_none()
                    .text_color(if s.pick == crate::commands::Pick::Unavailable {
                        theme::faint()
                    } else if ix == at {
                        theme::text()
                    } else {
                        theme::muted()
                    })
                    .hover(|c| c.bg(theme::hover()).text_color(theme::text()))
                    .on_click(move |_, _, cx| view.update(cx, |v, cx| v.pick_slash(ix, cx)))
                    .child(s.label.clone())
                    .when(s.current, |c| {
                        c.child(div().ml_1().child(icons::icon(
                            Icon::CircleCheck,
                            11.,
                            theme::accent(),
                        )))
                    })
            }))
        }
    };
    let ground: gpui::Hsla = theme::ground().into();
    let fade = gpui::linear_gradient(
        90.,
        gpui::linear_color_stop(ground.opacity(0.), 0.),
        gpui::linear_color_stop(ground, 1.),
    );
    Some(
        div().relative().mb_1p5().child(row).child(
            div()
                .absolute()
                .top_0()
                .right_0()
                .h_full()
                .w(px(40.))
                .bg(fade),
        ),
    )
}

/// A suggested direction stays outside the dock; it never sends without editing.
fn next_step(chips: &Chips, view: &Entity<SessionView>) -> Option<gpui::Div> {
    let Chips::Next(text) = chips else {
        return None;
    };
    let text = text.to_string();
    let line = text.lines().next().unwrap_or_default().to_string();
    let view = view.clone();
    Some(
        div().mb_3().child(
            clickable("dock-next-step")
                .debug_selector(|| "dock-next-step".into())
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .py_1()
                .text_sm()
                .text_color(theme::muted())
                .hover(|row| row.text_color(theme::accent()))
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme::faint())
                        .child("Continue with"),
                )
                .child(div().min_w_0().truncate().child(line))
                .child(icons::icon(Icon::ArrowUpRight, 13., theme::accent()))
                .on_click(move |_, window, cx| {
                    view.update(cx, |view, cx| {
                        view.use_next(&text, cx);
                        view.focus_box(window, cx);
                    });
                }),
        ),
    )
}

/// A pill with a hairline outline, filled only when highlighted.
fn chip(id: impl Into<ElementId>, highlighted: bool) -> gpui::Stateful<gpui::Div> {
    clickable(id)
        .h(px(24.))
        .px_2p5()
        .flex()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(theme::border())
        .text_size(px(12.5))
        .when(highlighted, |c| c.bg(theme::hover()))
}

/// A line for input on its way or waiting to run.
fn waiting_row(w: &Waiting, control: &Control, view: &Entity<SessionView>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .h(px(24.))
        .px_2()
        .text_xs()
        .child(
            div()
                .size(px(6.))
                .flex_none()
                .rounded_full()
                .bg(theme::accent()),
        )
        .child(
            div()
                .ml_2()
                .flex_none()
                .text_color(theme::muted())
                .child(w.label),
        )
        .child(
            div()
                .ml_2()
                .min_w_0()
                .truncate()
                .text_color(theme::faint())
                .flex_1()
                .child(w.text.lines().next().unwrap_or_default().to_string()),
        )
        .children(w.input.as_ref().map(|input| {
            let input = input.clone();
            let view = view.clone();
            let disabled = w.remove_disabled(control);
            let tip = disabled.unwrap_or("Remove pending input");
            clickable(ElementId::Name(format!("discard-{input}").into()))
                .ml_1()
                .size(px(18.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .tooltip(move |_, cx| cx.new(|_| crate::cards::Tip(tip)).into())
                .when(disabled.is_some(), |b| b.opacity(0.4).cursor_default())
                .when(disabled.is_none(), |b| {
                    b.hover(|b| b.bg(theme::hover())).on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| v.discard(input.clone(), cx));
                    })
                })
                .child(icons::icon(Icon::X, 11., theme::muted()))
        }))
}

impl Waiting {
    fn remove_disabled(&self, control: &Control) -> Option<&'static str> {
        if self.input.is_none() {
            Some("Input is still sending")
        } else if matches!(control, Control::Other(_)) {
            Some("Take control first to remove pending input")
        } else if self.removing {
            Some("Removing pending input")
        } else {
            None
        }
    }
}

/// The model and effort pickers: quiet text that opens a small menu
/// above it.
fn pickers(choice: &Choice) -> gpui::Div {
    let picker = |which: Picker, value: &str| {
        let open = choice.open == Some(which);
        let view = choice.view.clone();
        let (id, selector) = match which {
            Picker::Model => ("picker-Model", "composer-picker-Model"),
            Picker::Effort => ("picker-Effort", "composer-picker-Effort"),
        };
        let button = clickable(id)
            .debug_selector(move || selector.into())
            .flex()
            .items_center()
            .min_w_0()
            .max_w_full()
            .rounded_md()
            .text_color(theme::muted())
            .when(open, |b| b.bg(theme::hover()))
            .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
            .on_click(move |_, _, cx| {
                let next = (!open).then_some(which);
                view.update(cx, |v, cx| v.open_picker(next, cx));
            })
            .child(div().min_w_0().truncate().child(value.to_string()))
            .child(
                icons::icon(Icon::ChevronDown, 11., theme::faint())
                    .flex_none()
                    .ml_1(),
            );
        let available = match which {
            Picker::Model if choice.models.providers.is_empty() => !choice.models.models.is_empty(),
            Picker::Model => choice.models.providers.iter().any(|p| !p.models.is_empty()),
            Picker::Effort => !choice.efforts.is_empty(),
        };
        // the menu comes first, so that its anchor is the top of the button:
        // a long menu then ends above it instead of covering it.
        div()
            .relative()
            .min_w_0()
            .max_w_full()
            .children((open && available).then(|| {
                deferred(
                    anchored()
                        .anchor(Corner::BottomLeft)
                        .snap_to_window()
                        .child(match which {
                            Picker::Model => model_menu(choice),
                            Picker::Effort => menu(which, value, choice.efforts, choice.view),
                        }),
                )
            }))
            .child(button)
    };
    div()
        .flex()
        .items_center()
        .min_w_0()
        .max_w_full()
        .gap_x_3()
        .child(picker(Picker::Model, choice.model))
        .child(picker(Picker::Effort, choice.effort))
}

fn provider_label(provider: &str) -> &str {
    match provider {
        "codex" => "Codex",
        "ai-model-router" => "AI Model Router",
        "openrouter" => "OpenRouter",
        "claude" => "Claude",
        other => other,
    }
}

fn model_menu(choice: &Choice) -> gpui::Div {
    // servers that predate providers list one provider's models: no heading.
    let legacy = choice.models.providers.is_empty();
    let groups: Vec<(&str, &[String])> = if legacy {
        vec![(choice.provider, &choice.models.models)]
    } else {
        choice
            .models
            .providers
            .iter()
            .map(|p| (p.name.as_str(), p.models.as_slice()))
            .collect()
    };
    let mut row = 0;
    menu_surface(choice.view).child(
        div()
            .id("composer-model-menu")
            .debug_selector(|| "composer-model-menu".into())
            .flex()
            .flex_col()
            .max_h(px(360.))
            .flex_none()
            .overflow_y_scroll()
            .children(
                groups
                    .into_iter()
                    .filter(|(_, models)| !models.is_empty())
                    .map(|(provider, models)| {
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .children((!legacy).then(|| {
                                div()
                                    .px_3()
                                    .pt_2()
                                    .pb_1()
                                    .text_xs()
                                    .text_color(theme::faint())
                                    .debug_selector(move || format!("model-provider-{provider}"))
                                    .child(provider_label(provider).to_string())
                            }))
                            .children(models.iter().map(|model| {
                                row += 1;
                                model_row(choice, provider, model, row)
                            }))
                    }),
            ),
    )
}

/// A model of the menu; `row` numbers the rows of the whole menu, as a
/// model can repeat under several providers.
fn model_row(choice: &Choice, provider: &str, model: &str, row: u64) -> gpui::Stateful<gpui::Div> {
    let view = choice.view.clone();
    let provider_name = provider.to_string();
    let value = model.to_string();
    clickable(ElementId::NamedInteger("pick-model".into(), row))
        .debug_selector(move || format!("model-option-{provider}-{model}"))
        .flex()
        .items_center()
        .h(px(28.))
        .px_3()
        .mx_1()
        .rounded_md()
        .hover(|b| b.bg(theme::hover()))
        .on_click(move |_, _, cx| {
            view.update(cx, |v, cx| {
                v.pick_model(provider_name.clone(), value.clone(), cx);
            });
        })
        .child(div().flex_1().child(model.to_string()))
        .when(
            choice.provider == provider && choice.model == model,
            |row| {
                row.child(
                    div()
                        .debug_selector(move || format!("model-selected-{provider}-{model}"))
                        .child(icons::icon(Icon::CircleCheck, 13., theme::accent())),
                )
            },
        )
}

fn menu_surface(view: &Entity<SessionView>) -> gpui::Div {
    let close = view.clone();
    div()
        .mb_1()
        .min_w(px(180.))
        .py_1()
        .flex()
        .flex_col()
        .rounded(px(8.))
        .bg(theme::raised())
        .border_1()
        .border_color(theme::border())
        .shadow_md()
        .text_sm()
        .on_mouse_down_out(move |_, _, cx| close.update(cx, |v, cx| v.open_picker(None, cx)))
}

fn menu(which: Picker, current: &str, options: &[String], view: &Entity<SessionView>) -> gpui::Div {
    menu_surface(view).children(options.iter().map(|option| {
        let view = view.clone();
        let value = option.clone();
        clickable(ElementId::Name(format!("pick-{which:?}-{option}").into()))
            .flex()
            .items_center()
            .h(px(28.))
            .px_3()
            .mx_1()
            .rounded_md()
            .hover(|b| b.bg(theme::hover()))
            .on_click(move |_, _, cx| {
                let value = value.clone();
                view.update(cx, |v, cx| v.pick(which, value, cx));
            })
            .child(div().flex_1().child(option.clone()))
            .when(option == current, |row| {
                row.child(icons::icon(Icon::CircleCheck, 13., theme::accent()))
            })
    }))
}

fn control_status(control: &Control) -> Option<String> {
    match control {
        Control::Other(client) => Some(format!("Control retained by {}", who(client))),
        Control::Mine | Control::Free => None,
    }
}

/// Who has control, the keys, and the send button.
fn footer(
    control: &Control,
    empty: bool,
    send: OnClick,
    pickers: gpui::Div,
    hint: SharedString,
) -> gpui::Div {
    let status = control_status(control).map(SharedString::from);
    let taking = matches!(*control, Control::Other(_));
    let arrow = if empty {
        theme::faint()
    } else {
        theme::accent()
    };
    let button = clickable("composer-send")
        .debug_selector(|| "composer-send-button".into())
        .min_w_0()
        .max_w_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        // a plain send is a round arrow; taking control says so in words.
        .when(taking, |b| {
            b.min_h(px(28.))
                .px_3()
                .py_1()
                .child("Take control and send")
        })
        .when(!taking, |b| {
            b.size(px(28.))
                .child(icons::icon(Icon::ArrowUp, 15., arrow))
        })
        .when(taking && empty, |b| {
            b.bg(theme::hover()).text_color(theme::faint())
        })
        .when(taking && !empty, |b| {
            b.bg(theme::accent())
                .text_color(theme::raised())
                .hover(|b| b.opacity(0.9))
        })
        .when(!taking && !empty, |b| b.hover(|b| b.bg(theme::hover())))
        .when(!empty, |b| b.on_click(send));
    div()
        .debug_selector(|| "composer-footer".into())
        .w_full()
        .mt_2()
        .flex()
        // only takeover needs another row; ordinary pickers shrink their labels.
        .when(taking, |row| row.flex_wrap())
        .items_center()
        .text_xs()
        .child(pickers.pr_3())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .children(status.into_iter().map(|status| {
                    div()
                        .debug_selector(|| "composer-control-status".into())
                        .truncate()
                        .text_color(theme::faint())
                        .child(status)
                })),
        )
        .child(
            div()
                .debug_selector(|| "composer-shortcut-hint".into())
                .pl_3()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::faint())
                .child(hint),
        )
        .child(div().ml_auto().flex_none().max_w_full().child(button))
}

/// `top` above `below`, a line apart; either may be empty.
pub fn stack(top: &str, below: &str) -> String {
    match (top.trim_end(), below.trim()) {
        (top, "") => top.to_string(),
        ("", below) => below.to_string(),
        (top, below) => format!("{top}\n{below}"),
    }
}

/// The box: an open line between two rules, with a prompt mark, as a
/// terminal agent's input reads.
pub fn field(editor: &Entity<Editor>) -> gpui::Div {
    field_with_height(editor, 220.)
}

fn field_with_height(editor: &Entity<Editor>, height: f32) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .border_t_1()
        .border_b_1()
        .border_color(theme::border())
        .child(
            div()
                .flex()
                .items_start()
                .py_3()
                .child(div().h(px(22.)).flex().items_center().child(icons::icon(
                    Icon::ChevronRight,
                    14.,
                    theme::faint(),
                )))
                .child(
                    div()
                        .id("composer-text")
                        .ml_2()
                        .text_size(px(theme::TEXT))
                        .flex_1()
                        .min_w_0()
                        .max_h(px(height))
                        .overflow_y_scroll()
                        .child(editor.clone()),
                ),
        )
}

/// Centers the composer's column at the foot of the main pane.
pub fn center(column: gpui::Div) -> AnyElement {
    div()
        .flex()
        .justify_center()
        .px(px(theme::READING_INSET))
        .pt_3()
        .pb_4()
        .child(column)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, IntoElement, Render, TestAppContext, Window};

    #[test]
    fn retained_control_copy_does_not_claim_presence() {
        assert_eq!(control_status(&Control::Free), None);
        assert_eq!(control_status(&Control::Mine), None);
        for client in ["terminal", "ev-view-peer", "?"] {
            assert_eq!(
                control_status(&Control::Other(client.into())),
                Some(format!("Control retained by {}", who(client)))
            );
        }
    }

    struct FooterFixture(Control);

    impl Render for FooterFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            footer(
                &self.0,
                false,
                Box::new(|_, _, _| {}),
                div()
                    .debug_selector(|| "composer-picker-actions".into())
                    .child("Model"),
                "Ctrl+Enter".into(),
            )
        }
    }

    fn assert_footer(
        cx: &mut TestAppContext,
        control: &Control,
        has_status: bool,
    ) -> gpui::Bounds<gpui::Pixels> {
        let (_, cx) = cx.add_window_view(|_, _| FooterFixture(control.clone()));
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(
            cx.debug_bounds("composer-control-status").is_some(),
            has_status,
            "unexpected status visibility for {control:?}"
        );
        for selector in [
            "composer-picker-actions",
            "composer-shortcut-hint",
            "composer-send-button",
        ] {
            assert!(
                cx.debug_bounds(selector).is_some(),
                "{selector} remains visible"
            );
        }
        let footer = cx
            .debug_bounds("composer-footer")
            .expect("footer row remains visible");
        let send = cx.debug_bounds("composer-send-button").unwrap();
        assert_eq!(send.right(), footer.right(), "send remains right-aligned");
        footer
    }

    #[gpui::test]
    fn control_status_only_renders_for_another_controller(cx: &mut TestAppContext) {
        let free = assert_footer(cx, &Control::Free, false);
        let mine = assert_footer(cx, &Control::Mine, false);
        let other = assert_footer(cx, &Control::Other("ev-view-peer".into()), true);
        assert_eq!(free.size.height, mine.size.height);
        assert_eq!(free.size.height, other.size.height);
    }

    struct CompactFooter {
        view: Entity<SessionView>,
        control: Control,
        sent: std::rc::Rc<std::cell::Cell<usize>>,
        inset: bool,
    }

    impl Render for CompactFooter {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let sent = self.sent.clone();
            let body = footer(
                &self.control,
                false,
                Box::new(move |_, _, _| sent.set(sent.get() + 1)),
                pickers(&Choice {
                    model: "a-very-long-model-name-with-many-components",
                    effort: "high",
                    provider: "codex",
                    models: &ev_client::Models::default(),
                    efforts: &[],
                    open: None,
                    view: &self.view,
                }),
                "Enter to send, Cmd+Enter to queue".into(),
            );
            if self.inset {
                div().w_full().child(center(body)).into_any_element()
            } else {
                body.into_any_element()
            }
        }
    }

    #[gpui::test]
    fn compact_footer_keeps_real_pickers_and_send_reachable(cx: &mut TestAppContext) {
        let sent = std::rc::Rc::new(std::cell::Cell::new(0));
        let (fixture, cx) = cx.add_window_view(|_, cx| {
            let view = cx.new(|cx| {
                let (_, rx) = async_channel::unbounded();
                SessionView::with_feed(
                    "m".into(),
                    "s".into(),
                    crate::bench_client(),
                    crate::subagent::Clients::default(),
                    rx,
                    cx,
                )
            });
            CompactFooter {
                view,
                control: Control::Mine,
                sent: sent.clone(),
                inset: false,
            }
        });
        for inset in [false, true] {
            for control in [Control::Mine, Control::Free, Control::Other("peer".into())] {
                fixture.update(cx, |fixture, cx| {
                    fixture.control = control.clone();
                    fixture.inset = inset;
                    cx.notify();
                });
                for width in [84., 160., 240., 364., 624.] {
                    let pad = if inset { theme::READING_INSET } else { 0. };
                    cx.simulate_resize(gpui::size(px(width + 2. * pad), px(400.)));
                    cx.run_until_parked();
                    for selector in [
                        "composer-picker-Model",
                        "composer-picker-Effort",
                        "composer-send-button",
                    ] {
                        let bounds = cx.debug_bounds(selector).unwrap();
                        assert!(bounds.size.width > px(0.), "{selector}: {bounds:?}");
                        assert!(
                            bounds.left() >= px(pad) && bounds.right() <= px(width + pad),
                            "{control:?}, width {width}, {selector}: {bounds:?}"
                        );
                    }
                    let button = cx.debug_bounds("composer-send-button").unwrap();
                    assert_eq!(
                        button.right(),
                        px(width + pad),
                        "{control:?}: button {button:?}, footer {:?}",
                        cx.debug_bounds("composer-footer")
                    );
                    for selector in ["composer-picker-Model", "composer-picker-Effort"] {
                        let picker = cx.debug_bounds(selector).unwrap();
                        assert!(
                            picker.right() <= button.left() || picker.bottom() <= button.top(),
                            "{control:?}, inset {inset}, width {width}: picker {picker:?}, send {button:?}"
                        );
                    }
                    if width >= 624. {
                        let footer = cx.debug_bounds("composer-footer").unwrap();
                        assert_eq!(
                            footer.size.height,
                            px(28.),
                            "hints must yield before controls wrap"
                        );
                    }
                    let before = sent.get();
                    cx.simulate_click(button.center(), gpui::Modifiers::default());
                    assert_eq!(sent.get(), before + 1);
                }
            }
        }
    }

    #[test]
    fn only_accepted_input_can_be_removed_without_taking_control() {
        let mut waiting = Waiting {
            input: None,
            removing: false,
            label: "Sending",
            text: "message".into(),
        };
        assert!(waiting.remove_disabled(&Control::Mine).is_some());
        waiting.input = Some("input-1".into());
        for label in ["Queued", "Steering"] {
            waiting.label = label;
            assert_eq!(waiting.remove_disabled(&Control::Mine), None);
            assert_eq!(waiting.remove_disabled(&Control::Free), None);
            assert_eq!(
                waiting.remove_disabled(&Control::Other("terminal".into())),
                Some("Take control first to remove pending input")
            );
        }
        waiting.removing = true;
        assert_eq!(
            waiting.remove_disabled(&Control::Mine),
            Some("Removing pending input")
        );
    }

    #[test]
    fn control_is_read_from_the_controller_id() {
        assert_eq!(Control::of("", "me"), Control::Free);
        assert_eq!(Control::of("me", "me"), Control::Mine);
        assert_eq!(
            Control::of("3f2a", "me"),
            Control::Other("3f2a".to_string())
        );
        assert_eq!(who("ev-view-1f-2a"), "another viewer");
        assert_eq!(who("?"), "another client");
        assert_eq!(who("subagent-3f2a"), "its parent session");
        assert_eq!(who("0123456789abcdef0123456789abcdef"), "a terminal");
    }
}
