//! The box under a transcript where the reader writes to the session,
//! with what waits to run above it and who has control below it.

use ev_gui::{
    AnyElement, BoxShadow, ClickEvent, Corner, ElementId, Entity, Focusable, FontWeight,
    IntoElement, ParentElement, SharedString, Styled, Window, anchored, deferred, div, point,
    prelude::*, px,
};

use crate::cards::clickable;
use crate::commands::Suggestion;
use crate::editor::Editor;
use crate::icons::{self, Icon};
use crate::session::SessionView;
use crate::theme;

/// Presentation derived from the draft and session, never a second mode state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Compose,
    Search,
    Answer,
    Comment,
    Fork,
    Goal,
    GoalPaused,
    Plan,
}

impl Mode {
    pub fn of(text: &str, planning: bool, goal: Option<crate::goal::Stand>) -> Self {
        match text.split_whitespace().next() {
            Some("/search") if text == "/search" => Self::Search,
            Some("/fork") if text.starts_with("/fork") => Self::Fork,
            _ if planning => Self::Plan,
            _ if goal.is_some_and(crate::goal::Stand::active) => Self::Goal,
            _ if goal == Some(crate::goal::Stand::Paused) => Self::GoalPaused,
            Some("/goal") if text.starts_with("/goal") => Self::Goal,
            Some("/plan")
                if !text.contains('\n') && (text == "/plan" || text.starts_with("/plan ")) =>
            {
                Self::Plan
            }
            _ => Self::Compose,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Compose => "Message",
            Self::Search => "Search this chat",
            Self::Answer => "Answering question",
            Self::Comment => "Adding a comment",
            Self::Fork => "Fork",
            Self::Goal => "Goal",
            Self::GoalPaused => "Goal paused",
            Self::Plan => "Plan",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Compose => Icon::ChevronRight,
            Self::Search => Icon::Search,
            Self::Answer => Icon::MessageQuestion,
            Self::Comment => Icon::MessageSquarePlus,
            Self::Fork => Icon::GitFork,
            Self::Goal | Self::GoalPaused => Icon::Target,
            Self::Plan => Icon::ListChecks,
        }
    }

    fn color(self) -> ev_gui::Rgba {
        match self {
            Self::Compose => theme::muted(),
            Self::Search | Self::Answer | Self::Comment => theme::link(),
            Self::Fork => theme::accent(),
            Self::Goal | Self::GoalPaused => theme::goal(),
            Self::Plan => theme::planning(),
        }
    }

    fn footer_indicator(self) -> Option<AnyElement> {
        if !matches!(
            self,
            Self::Search | Self::Fork | Self::Plan | Self::Goal | Self::GoalPaused
        ) {
            return None;
        }
        Some(
            div()
                .debug_selector(move || format!("composer-mode-indicator-{self:?}"))
                .flex_none()
                .flex()
                .items_center()
                .gap_1p5()
                .py_1()
                .text_xs()
                .text_color(self.color())
                .child(icons::icon(self.icon(), 13., self.color()))
                .child(if self == Self::GoalPaused {
                    self.label().to_string()
                } else {
                    format!(
                        "{} mode",
                        if self == Self::Search {
                            "Search"
                        } else {
                            self.label()
                        }
                    )
                })
                .into_any_element(),
        )
    }

    /// Shared contour and insets; mode remains recognizable without focus.
    pub fn shell(self, focused: bool) -> ev_gui::Div {
        div()
            .debug_selector(move || format!("composer-mode-{self:?}"))
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .px_3()
            .py_3()
            .rounded_lg()
            .bg(theme::ground())
            .border_1()
            .border_color(theme::fade(self.color(), if focused { 0.55 } else { 0.3 }))
            .when(focused, |shell| {
                shell.shadow(vec![BoxShadow {
                    color: ev_gui::Hsla::from(self.color()).opacity(0.08),
                    offset: point(px(0.), px(1.)),
                    blur_radius: px(8.),
                    spread_radius: px(0.),
                }])
            })
    }

    pub fn row(self) -> ev_gui::Div {
        div()
            .debug_selector(|| "composer-input-row".into())
            .flex()
            .items_start()
            .gap_3()
            .min_w_0()
            .when(matches!(self, Self::Answer | Self::Comment), |row| {
                row.child(
                    div()
                        .id("composer-mode-icon")
                        .debug_selector(|| "composer-mode-icon".into())
                        .h(px(22.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .tooltip(move |_, cx| cx.new(|_| crate::cards::Tip(self.label())).into())
                        .child(icons::icon(self.icon(), 16., self.color())),
                )
            })
    }
}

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
/// or the draft review waiting to send.
pub enum Chips<'a> {
    None,
    /// Draft comments wait: how many, sent as a review.
    Review(usize),
    Commands {
        items: &'a [Suggestion],
        at: usize,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dictation {
    Unavailable,
    Ready,
    Recording,
}

pub struct Composer<'a> {
    pub editor: &'a Entity<Editor>,
    pub send_focus: Option<ev_gui::FocusHandle>,
    pub mode: Mode,
    pub choice: Choice<'a>,
    pub chips: Chips<'a>,
    pub planning: Option<AnyElement>,
    /// The images that go with the next message, as chips.
    pub attachments: Option<AnyElement>,
    /// The voice's bar, while the voice is on the session.
    pub voice: Option<AnyElement>,
    pub control: Control,
    pub waiting: Vec<Waiting>,
    pub notice: Option<String>,
    /// What shows above the box, such as the question a resume asks.
    pub aside: Option<AnyElement>,
    /// A destination indicator in the footer; never another input surface.
    pub destination: Option<AnyElement>,
    pub destination_status: Option<AnyElement>,
    pub submit_label: Option<&'static str>,
    pub stop: Option<AnyElement>,
    /// A recorded conversation attached to this session's input.
    pub context: Option<AnyElement>,
    pub surface_height: f32,
    /// Space left for the editor after pinned goal controls and a readable feed.
    pub input_height: Option<f32>,
    pub closed: bool,
    pub send_disabled: bool,
    /// Whether a dictation holds the box: nothing sends until it ends.
    pub dictation: Dictation,
}

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut ev_gui::App)>;

impl Composer<'_> {
    fn hint(&self, cx: &ev_gui::App) -> SharedString {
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
                self.send_disabled,
                self.voice.is_some(),
                self.dictation == Dictation::Recording,
                cx,
            ),
        }
    }

    fn metadata(
        &self,
        cx: &ev_gui::App,
        actions: ev_gui::Div,
        destination: Option<AnyElement>,
        mode: Mode,
    ) -> ev_gui::Div {
        let hint = self.hint(cx);
        let hint = if self.dictation == Dictation::Unavailable {
            Hint::Text("@ adds project or working context".into())
        } else if cfg!(target_os = "macos")
            && ((self.dictation == Dictation::Recording) || self.voice.is_none())
            && !matches!(self.chips, Chips::Commands { .. })
        {
            let view = self.choice.view.clone();
            Hint::Dictation {
                active: (self.dictation == Dictation::Recording),
                toggle: Box::new(move |_, window, cx| {
                    view.update(cx, |view, cx| view.toggle_dictation(window, cx));
                }),
            }
        } else {
            Hint::Text(hint)
        };
        let settings = if destination.is_some() {
            div()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(theme::muted())
                .child("Inherited session settings")
        } else {
            pickers(&self.choice)
        };
        // the pinned header already identifies the goal; avoid a duplicate label
        // wrapping the controls onto another row in a short goal surface.
        let indicator = destination.or_else(|| {
            if self.input_height.is_some() && self.surface_height < 600. {
                None
            } else {
                mode.footer_indicator()
            }
        });
        metadata(&self.control, settings, hint, actions, indicator)
    }

    pub fn render(mut self, send: OnClick, window: &Window, cx: &ev_gui::App) -> AnyElement {
        // block stacking keeps the footer below the editor's wrapped height.
        let column = div()
            .debug_selector(|| "session-composer".into())
            .w_full()
            .max_w(px(theme::READING_MEASURE));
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
        let forking = self.destination.is_some();
        // fork drafts are literal text, even when the source is in another mode.
        let mode = if forking { Mode::Fork } else { self.mode };
        let stop = self.stop.take();
        let destination = self.destination.take();
        let footer = self.metadata(
            cx,
            action_row(
                stop,
                submit_button(&self.control, self.send_disabled, send, self.submit_label)
                    .when_some(self.send_focus.as_ref(), |button, focus| {
                        button.track_focus(focus)
                    }),
            ),
            destination,
            mode,
        );
        let docked = self.context.is_some();
        let chips = chips(&self.chips, self.choice.view, cx);
        let focused = self.editor.read(cx).focus_handle(cx).is_focused(window);
        let field = input_row(
            self.editor,
            mode,
            self.input_height.unwrap_or(if docked {
                (self.surface_height * 0.22).clamp(66., 160.)
            } else {
                220.
            }),
            cx,
        );
        let column = column.children(waiting);
        let mut column = column.children(unavailable.map(unavailable_hint));
        column = column.children(self.planning);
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
        let shell = mode
            .shell(focused)
            .debug_selector(|| "composer-field".into());
        let body = div()
            .children(self.attachments)
            .children(self.voice)
            .child(field)
            .children(self.destination_status);
        let shell = if let Some(context) = self.context {
            shell
                .debug_selector(|| "context-dock-shell".into())
                .px_0()
                .py_0()
                .overflow_hidden()
                .child(context)
                .child(div().px_3().py_3().child(body))
        } else {
            shell.child(body)
        };
        center(column.children(chips).child(shell).child(footer))
    }
}

/// Unavailable commands explain their prerequisite without pushing the send button offscreen.
fn unavailable_hint(suggestion: &Suggestion) -> ev_gui::Div {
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
fn chips(chips: &Chips, view: &Entity<SessionView>, cx: &ev_gui::App) -> Option<ev_gui::Div> {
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
                    .debug_selector(move || format!("composer-command-{ix}"))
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
    let ground: ev_gui::Hsla = theme::ground().into();
    let fade = ev_gui::linear_gradient(
        90.,
        ev_gui::linear_color_stop(ground.opacity(0.), 0.),
        ev_gui::linear_color_stop(ground, 1.),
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

/// A pill with a hairline outline, filled only when highlighted.
fn chip(id: impl Into<ElementId>, highlighted: bool) -> ev_gui::Stateful<ev_gui::Div> {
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
fn waiting_row(w: &Waiting, control: &Control, view: &Entity<SessionView>) -> ev_gui::Div {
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
fn pickers(choice: &Choice) -> ev_gui::Div {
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
            .child(div().min_w_0().truncate().child(value.to_owned()))
            .child(
                icons::icon(Icon::ChevronDown, 11., theme::faint())
                    .flex_none()
                    .ml_1(),
            );
        let available = match which {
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

fn model_menu(choice: &Choice) -> ev_gui::Div {
    let groups = choice
        .models
        .providers
        .iter()
        .map(|p| (p.name.as_str(), p.models.as_slice()));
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
                    .filter(|(_, models)| !models.is_empty())
                    .map(|(provider, models)| {
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .px_3()
                                    .pt_2()
                                    .pb_1()
                                    .text_xs()
                                    .text_color(theme::faint())
                                    .debug_selector(move || format!("model-provider-{provider}"))
                                    .child(provider_label(provider).to_string()),
                            )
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
fn model_row(
    choice: &Choice,
    provider: &str,
    model: &str,
    row: u64,
) -> ev_gui::Stateful<ev_gui::Div> {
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

fn menu_surface(view: &Entity<SessionView>) -> ev_gui::Div {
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

fn menu(
    which: Picker,
    current: &str,
    options: &[String],
    view: &Entity<SessionView>,
) -> ev_gui::Div {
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

enum Hint {
    Text(SharedString),
    Dictation { active: bool, toggle: OnClick },
}

fn submit_button(
    control: &Control,
    send_disabled: bool,
    send: OnClick,
    label: Option<&'static str>,
) -> ev_gui::Stateful<ev_gui::Div> {
    let taking = matches!(*control, Control::Other(_));
    let arrow = if send_disabled {
        theme::faint()
    } else {
        theme::accent()
    };
    div()
        .id("composer-send")
        .tab_index(0)
        .cursor_pointer()
        .debug_selector(|| "composer-send-button".into())
        .min_w_0()
        .max_w_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        // takeover and fork submission name their destination explicitly.
        .when(label.is_some(), |b| {
            b.min_h(px(30.))
                .px_3()
                .py_1()
                .child(label.unwrap_or_default())
        })
        .when(label.is_none() && taking, |b| {
            b.min_h(px(28.))
                .px_3()
                .py_1()
                .child("Take control and send")
        })
        .when(label.is_none() && !taking, |b| {
            b.min_h(px(30.))
                .px_3()
                .gap_1p5()
                .bg(if send_disabled {
                    theme::hover()
                } else {
                    theme::accent()
                })
                .text_color(if send_disabled {
                    theme::faint()
                } else {
                    theme::raised()
                })
                .child("Send")
                .child(icons::icon(
                    Icon::ArrowUp,
                    14.,
                    if send_disabled {
                        arrow
                    } else {
                        theme::raised()
                    },
                ))
        })
        .when((taking || label.is_some()) && send_disabled, |b| {
            b.bg(theme::hover()).text_color(theme::faint())
        })
        .when((taking || label.is_some()) && !send_disabled, |b| {
            b.bg(theme::accent())
                .text_color(theme::raised())
                .hover(|b| b.opacity(0.9))
        })
        .when(label.is_none() && !taking && !send_disabled, |b| {
            b.hover(|b| b.opacity(0.9))
        })
        .on_key_down(ev_view_ui::controls::tab_navigation)
        .when(!send_disabled, |b| b.on_click(send))
}

fn action_row(stop: Option<AnyElement>, send: ev_gui::Stateful<ev_gui::Div>) -> ev_gui::Div {
    div()
        .debug_selector(|| "composer-actions".into())
        .min_w_0()
        .max_w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap_2()
        .children(stop)
        .child(send)
}

/// Search keeps the ordinary footer layout without message submission controls.
pub fn search_footer(
    model: &str,
    effort: &str,
    hint: &str,
    stop: Option<AnyElement>,
) -> ev_gui::Div {
    metadata(
        &Control::Mine,
        div()
            .text_color(theme::muted())
            .child(format!("{model}  {effort}")),
        Hint::Text(hint.to_owned().into()),
        div().flex().items_center().children(stop),
        Mode::Search.footer_indicator(),
    )
}

/// Model settings and context hints stay outside the input outline.
fn metadata(
    control: &Control,
    pickers: ev_gui::Div,
    hint: Hint,
    actions: ev_gui::Div,
    indicator: Option<AnyElement>,
) -> ev_gui::Div {
    let has_indicator = indicator.is_some();
    let (text, mic) = match hint {
        Hint::Text(text) => (Some(text), None),
        Hint::Dictation { active, toggle } => (
            None,
            Some(
                clickable("composer-dictation-hint")
                    .debug_selector(|| "composer-dictation-hint".into())
                    .size(px(28.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .hover(|button| button.bg(theme::hover()))
                    .on_click(toggle)
                    .tooltip(move |_, cx| {
                        cx.new(move |_| {
                            crate::cards::Tip(if active {
                                "Stop dictation"
                            } else {
                                "Click to dictate, or hold left Option-Space"
                            })
                        })
                        .into()
                    })
                    .child(icons::icon(
                        Icon::Mic,
                        15.,
                        if active {
                            theme::accent()
                        } else {
                            theme::faint()
                        },
                    )),
            ),
        ),
    };
    div()
        .debug_selector(|| "composer-footer".into())
        .min_h(px(28.))
        .w_full()
        .flex_none()
        .mt_2()
        .flex()
        .flex_wrap()
        .gap_y_2()
        .items_center()
        .text_xs()
        .child(
            pickers
                .pr_3()
                .min_w(px(60.))
                .when(!has_indicator, ev_gui::Styled::flex_1),
        )
        .children(indicator.map(|indicator| div().flex_none().mr_auto().pr_3().child(indicator)))
        .children(control_status(control).map(|status| {
            div()
                .debug_selector(|| "composer-control-status".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::faint())
                .child(status)
        }))
        .children(text.map(|text| {
            div()
                .debug_selector(|| "composer-shortcut-hint".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::faint())
                .child(text)
        }))
        .children(mic)
        .child(actions.flex_none().ml_auto())
}

/// `top` above `below`, a line apart; either may be empty.
pub fn stack(top: &str, below: &str) -> String {
    match (top.trim_end(), below.trim()) {
        (top, "") => top.to_string(),
        ("", below) => below.to_string(),
        (top, below) => format!("{top}\n{below}"),
    }
}

/// A regular input, also used while a new session is being prepared.
pub fn field(editor: &Entity<Editor>, window: &Window, cx: &ev_gui::App) -> ev_gui::Div {
    let focused = editor.read(cx).focus_handle(cx).is_focused(window);
    Mode::Compose
        .shell(focused)
        .child(input_row(editor, Mode::Compose, 220., cx))
}

pub(crate) fn input_row(
    editor: &Entity<Editor>,
    mode: Mode,
    height: f32,
    cx: &ev_gui::App,
) -> ev_gui::Div {
    mode.row().child(
        div()
            .id("composer-text")
            .debug_selector(|| "composer-text".into())
            .text_size(px(theme::TEXT))
            .flex_1()
            .min_w_0()
            .max_h(px(height))
            .overflow_y_scroll()
            .when_some(
                editor.read(cx).composer_scroll_handle(),
                |parent, handle| parent.track_scroll(&handle),
            )
            .child(editor.clone()),
    )
}

/// Centers the composer's column at the foot of the main pane.
pub fn center(column: ev_gui::Div) -> AnyElement {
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
    use ev_gui::{Context, IntoElement, Render, TestAppContext, Window};

    fn footer(
        control: &Control,
        send_disabled: bool,
        send: OnClick,
        pickers: ev_gui::Div,
        hint: Hint,
    ) -> ev_gui::Div {
        metadata(
            control,
            pickers,
            hint,
            action_row(None, submit_button(control, send_disabled, send, None)),
            None,
        )
    }

    #[test]
    fn modes_follow_exact_commands_then_active_session_state() {
        for text in [
            "",
            "hello",
            "/go",
            "/goalkeeper",
            "/planner",
            "/for",
            "/forked",
            " /fork prompt",
            " /plan on",
            "\t/goal prompt",
            " /goal objective",
        ] {
            assert_eq!(Mode::of(text, false, None), Mode::Compose, "{text:?}");
            assert_eq!(
                Mode::of(text, false, Some(crate::goal::Stand::Working)),
                Mode::Goal,
                "{text:?}"
            );
            assert_eq!(
                Mode::of(text, true, Some(crate::goal::Stand::Working)),
                Mode::Plan,
                "{text:?}"
            );
        }
        for text in ["/goal", "/goal objective", "/goal\nmultiline objective"] {
            assert_eq!(
                Mode::of(text, true, Some(crate::goal::Stand::Working)),
                Mode::Plan
            );
        }
        for text in ["/fork", "/fork prompt", "/fork\nprompt", "/fork\tprompt"] {
            assert_eq!(
                Mode::of(text, true, Some(crate::goal::Stand::Working)),
                Mode::Fork
            );
        }
        for text in ["/plan", "/plan on", "/plan off", "/plan invalid"] {
            assert_eq!(
                Mode::of(text, false, Some(crate::goal::Stand::Working)),
                Mode::Goal
            );
        }
    }

    #[test]
    fn actual_goal_stand_wins_over_command_previews() {
        use crate::goal::Stand;
        for (stand, expected) in [
            (Stand::Working, Mode::Goal),
            (Stand::Auditing, Mode::Goal),
            (Stand::Paused, Mode::GoalPaused),
        ] {
            for text in ["", "message", "/plan off", "/goal"] {
                assert_eq!(Mode::of(text, false, Some(stand)), expected);
            }
            assert_eq!(Mode::of("/fork prompt", false, Some(stand)), Mode::Fork);
            assert_eq!(Mode::of("/search", false, Some(stand)), Mode::Search);
        }
        for stand in [Stand::Verified, Stand::Cleared] {
            assert_eq!(Mode::of("", false, Some(stand)), Mode::Compose);
        }
        assert_eq!(Mode::Goal.color(), Mode::GoalPaused.color());
        assert_eq!(Mode::GoalPaused.label(), "Goal paused");
    }

    #[test]
    fn mode_previews_follow_command_whitespace_rules() {
        use crate::commands::{self, Command, Pick};
        let choices = commands::Choices {
            models: &[],
            efforts: &[],
            model: "",
            effort: "",
            goal: None,
            goals: commands::GoalSupport::Available,
            voice: crate::session::Here::Off,
        };
        for (text, expected) in [
            ("/search", Mode::Search),
            ("/search query", Mode::Compose),
            ("/search\nquery", Mode::Compose),
            ("/searching", Mode::Compose),
            ("/fork", Mode::Fork),
            ("/fork\nprompt", Mode::Fork),
            ("/fork\tprompt", Mode::Fork),
            ("/plan", Mode::Plan),
            ("/plan on", Mode::Plan),
            ("/plan \ton", Mode::Plan),
            ("/plan\nExplain the approach", Mode::Compose),
            ("/plan on\nExplain the approach", Mode::Compose),
            ("/plan\ton", Mode::Compose),
            ("/plan\r\n", Mode::Compose),
            ("/goal\nShip it", Mode::Goal),
            ("/goal\tShip it", Mode::Goal),
        ] {
            let parsed = commands::suggest(text, &choices)
                .unwrap_or_default()
                .iter()
                .find_map(|suggestion| match &suggestion.pick {
                    Pick::Run(Command::Search) => Some(Mode::Search),
                    Pick::Run(Command::Fork) | Pick::With(Command::Fork, _) => Some(Mode::Fork),
                    Pick::Run(Command::Plan) | Pick::With(Command::Plan, _) => Some(Mode::Plan),
                    Pick::Choose(Command::Goal) | Pick::With(Command::Goal, _) => Some(Mode::Goal),
                    _ => None,
                })
                .unwrap_or(Mode::Compose);
            assert_eq!(parsed, expected, "command classification for {text:?}");
            assert_eq!(Mode::of(text, false, None), parsed, "mode for {text:?}");
            if expected == Mode::Compose {
                assert_eq!(
                    Mode::of(text, false, Some(crate::goal::Stand::Working)),
                    Mode::Goal
                );
                assert_eq!(
                    Mode::of(text, true, Some(crate::goal::Stand::Working)),
                    Mode::Plan
                );
            }
        }
    }

    struct FieldFixture {
        editor: Entity<Editor>,
        mode: Mode,
        attachment: bool,
    }

    impl Render for FieldFixture {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().w_full().child(
                self.mode
                    .shell(false)
                    .debug_selector(|| "test-shell".into())
                    .when(self.attachment, |shell| {
                        shell.child(
                            div()
                                .debug_selector(|| "test-attachment".into())
                                .h(px(24.))
                                .child("screenshot.png"),
                        )
                    })
                    .child(input_row(&self.editor, self.mode, 220., cx)),
            )
        }
    }

    #[ev_gui::test]
    fn modes_share_geometry_and_contain_multiline_text_and_attachments(cx: &mut TestAppContext) {
        let (fixture, cx) = cx.add_window_view(|_, cx| FieldFixture {
            editor: cx.new(|cx| Editor::new("Send a message", cx)),
            mode: Mode::Compose,
            attachment: false,
        });
        for width in [240., 624., 900.] {
            cx.simulate_resize(ev_gui::size(px(width), px(400.)));
            let mut initial = None;
            for mode in [
                Mode::Compose,
                Mode::Search,
                Mode::Fork,
                Mode::Goal,
                Mode::Plan,
            ] {
                fixture.update(cx, |fixture, cx| {
                    fixture.mode = mode;
                    cx.notify();
                });
                cx.update(|window, cx| window.draw(cx).clear());
                let shell = cx.debug_bounds("test-shell").unwrap();
                let text = cx.debug_bounds("composer-text").unwrap();
                let icon = cx.debug_bounds("composer-mode-icon");
                assert_eq!(shell.size.width, px(width));
                assert!(icon.is_none());
                assert!(text.right() < shell.right());
                if let Some(bounds) = initial {
                    assert_eq!((shell, text, icon), bounds);
                } else {
                    initial = Some((shell, text, icon));
                }
            }
            fixture.update(cx, |fixture, cx| {
                fixture.attachment = true;
                fixture.editor.update(cx, |editor, cx| {
                    editor.set_text(&"many lines\n".repeat(40), cx);
                });
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            let shell = cx.debug_bounds("test-shell").unwrap();
            let attachment = cx.debug_bounds("test-attachment").unwrap();
            let text = cx.debug_bounds("composer-text").unwrap();
            assert!(attachment.top() > shell.top());
            assert!(attachment.bottom() <= text.top());
            assert!(text.bottom() < shell.bottom());
            assert!(text.size.height <= px(220.));
            fixture.update(cx, |fixture, cx| {
                fixture.attachment = false;
                fixture
                    .editor
                    .update(cx, |editor, cx| editor.set_text("", cx));
                cx.notify();
            });
        }
    }

    struct DictationFooter(std::rc::Rc<std::cell::Cell<usize>>);
    impl Render for DictationFooter {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.0.clone();
            footer(
                &Control::Mine,
                true,
                Box::new(|_, _, _| {}),
                div(),
                Hint::Dictation {
                    active: false,
                    toggle: Box::new(move |_, _, _| clicks.set(clicks.get() + 1)),
                },
            )
        }
    }

    #[ev_gui::test]
    fn empty_dictation_hint_is_a_clickable_icon_not_a_sentence(cx: &mut TestAppContext) {
        let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
        let (_, cx) = cx.add_window_view(|_, _| DictationFooter(clicks.clone()));
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("composer-shortcut-hint").is_none());
        let mic = cx.debug_bounds("composer-dictation-hint").unwrap();
        let send = cx.debug_bounds("composer-send-button").unwrap();
        assert_eq!(mic.size.width, px(28.));
        assert!(mic.right() <= send.left());
        cx.simulate_click(mic.center(), ev_gui::Modifiers::default());
        cx.simulate_click(mic.center(), ev_gui::Modifiers::default());
        assert_eq!(clicks.get(), 2);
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
                Hint::Text("Ctrl+Enter".into()),
            )
        }
    }

    fn assert_footer(
        cx: &mut TestAppContext,
        control: &Control,
        has_status: bool,
    ) -> ev_gui::Bounds<ev_gui::Pixels> {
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

    #[ev_gui::test]
    fn control_status_only_renders_for_another_controller(cx: &mut TestAppContext) {
        let free = assert_footer(cx, &Control::Free, false);
        let mine = assert_footer(cx, &Control::Mine, false);
        let other = assert_footer(cx, &Control::Other("ev-view-peer".into()), true);
        assert_eq!(free.size.height, mine.size.height);
        assert!(other.size.height >= px(28.));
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
                Hint::Text("Enter to send, Cmd+Enter to queue".into()),
            );
            if self.inset {
                div().w_full().child(center(body)).into_any_element()
            } else {
                body.into_any_element()
            }
        }
    }

    #[ev_gui::test]
    fn compact_footer_keeps_real_pickers_and_send_reachable(cx: &mut TestAppContext) {
        let sent = std::rc::Rc::new(std::cell::Cell::new(0));
        let (fixture, cx) = cx.add_window_view(|_, cx| {
            let view = cx.new(|cx| crate::session::closed_view("m", "s", cx));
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
                    cx.simulate_resize(ev_gui::size(px(width + 2. * pad), px(400.)));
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
                            button.left() >= picker.right() || button.top() >= picker.bottom(),
                            "{control:?}, inset {inset}, width {width}: picker {picker:?}, send {button:?}"
                        );
                    }
                    if width >= 624. {
                        let footer = cx.debug_bounds("composer-footer").unwrap();
                        assert!(
                            footer.size.height <= px(30.),
                            "hints must yield before controls wrap: {footer:?}"
                        );
                    }
                    let before = sent.get();
                    cx.simulate_click(button.center(), ev_gui::Modifiers::default());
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
