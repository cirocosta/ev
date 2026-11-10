//! one bounded presentation tail per durable shell process; no polling or I/O.
use std::rc::Rc;

use ev_gui::{
    App, Context, Div, IntoElement, Render, SharedString, Stateful, StyledText, Window, div,
    prelude::*, px,
};
use ev_protocol::{ShellObservation, ShellProcess};

use crate::{
    icons::{self, Icon},
    selection, theme,
};

const TAIL_BYTES: usize = 16 * 1024;
const PREVIEW_BYTES: usize = 1600;
const PREVIEW_LINES: usize = 12;

// bound both multiline output and a single very long line without splitting UTF-8.
fn preview(text: &str) -> &str {
    let lines = text
        .match_indices('\n')
        .nth(PREVIEW_LINES - 1)
        .map_or(
            text.len(),
            |(i, _)| if i + 1 == text.len() { text.len() } else { i },
        );
    &text[..text.floor_char_boundary(lines.min(PREVIEW_BYTES))]
}

// the header is a preview, never the source for execution or copying.
fn command_title(command: &str) -> String {
    if let Some(preview) = crate::shell::preview(command) {
        return preview.to_string();
    }
    legacy_title(command)
}

// malformed, unsupported or oversized scripts keep the old first-line label.
fn legacy_title(command: &str) -> String {
    let mut lines = command.lines().skip_while(|line| line.trim().is_empty());
    let first = lines.next().unwrap_or_default();
    let mut title = first.split_whitespace().collect::<Vec<_>>().join(" ");
    let remaining = lines.count();
    if title.is_empty() {
        title.push_str("Terminal");
    } else if remaining > 0 {
        return format!("{title} · +{remaining} lines");
    }
    title
}

const GAP: &str = "\n[Output gap: this observation was truncated]\n";

#[derive(Default)]
struct Tail {
    text: String,
    omitted: bool,
    observed: bool,
    running: Option<bool>,
    completed: bool,
    exit: Option<i64>,
}

impl Tail {
    // retain only the suffix even when a single observation is very large.
    fn append(&mut self, text: &str) -> bool {
        let excess = self
            .text
            .len()
            .saturating_add(text.len())
            .saturating_sub(TAIL_BYTES);
        if excess == 0 {
            self.text.push_str(text);
            return false;
        }
        self.omitted = true;
        if excess >= self.text.len() {
            let start = text.ceil_char_boundary(excess - self.text.len());
            self.text.clear();
            self.text.push_str(&text[start..]);
        } else {
            let start = self.text.ceil_char_boundary(excess);
            self.text.drain(..start);
            self.text.push_str(text);
        }
        true
    }

    fn observe(&mut self, observation: &ShellObservation) -> bool {
        self.observed = true;
        let mut trimmed = false;
        // a truncated observation may have lost its prefix: do not join its
        // retained suffix to the previous observation's partial line.
        if observation.truncated {
            trimmed |= self.append(GAP);
        }
        if let Some(output) = &observation.output {
            trimmed |= self.append(output);
        } else {
            trimmed |= self.append("\n[Output unavailable; inspect the original observation]\n");
        }
        if let Some(running) = observation.running {
            self.running = Some(running);
            self.completed |= !running;
        }
        if let Some(exit) = observation.exit_code {
            self.exit = Some(exit);
            self.completed = true;
        }
        trimmed
    }

    fn status(&self) -> String {
        if self.completed {
            return match self.exit {
                Some(code) if code != 0 => format!("Failed · exit {code}"),
                _ => "Completed".into(),
            };
        }
        if self.running == Some(true) {
            "Running when last observed".into()
        } else if self.observed {
            "Status not reported".into()
        } else {
            "Awaiting observation".into()
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Collapse,
    Expand,
    Copy,
    Originals,
}

pub(crate) struct Terminal {
    command: SharedString,
    output: SharedString,
    hidden: usize,
    timing: Option<String>,
    metadata: Option<String>,
    experiment: bool,
    target_color: Option<ev_gui::Rgba>,
    title: String,
    id: String,
    seen: usize,
    revision: u64,
    tail: Tail,
    collapsed: bool,
    expanded: bool,
    copy: Rc<dyn Fn(&mut App)>,
    originals: Rc<dyn Fn(&mut App)>,
    resize: Rc<dyn Fn(&mut App)>,
}

impl Terminal {
    pub(crate) fn new(
        command: &str,
        copy: Rc<dyn Fn(&mut App)>,
        originals: Rc<dyn Fn(&mut App)>,
    ) -> Self {
        Self {
            title: command_title(command),
            command: format!("$ {command}").into(),
            output: SharedString::default(),
            hidden: 0,
            timing: None,
            metadata: None,
            experiment: false,
            target_color: None,
            id: String::new(),
            seen: 0,
            revision: 0,
            tail: Tail::default(),
            collapsed: true,
            expanded: false,
            copy,
            originals,
            resize: Rc::new(|_| {}),
        }
    }

    /// the showcase host resets list measurements after a batch disclosure.
    pub(crate) fn show_output(&mut self, open: bool) {
        self.collapsed = !open;
    }

    pub(crate) fn set_semantic_colors(&mut self, semantic: bool, cx: &mut Context<Self>) {
        let color = semantic.then(theme::text);
        if self.target_color != color {
            self.target_color = color;
            cx.notify();
        }
    }

    pub(crate) fn set_metadata(&mut self, metadata: Option<String>, experiment: bool) {
        self.metadata = metadata;
        self.experiment = experiment;
    }

    fn action_title(&self) -> String {
        let action = if self.tail.completed {
            "Ran"
        } else if self.tail.running == Some(true) {
            "Started"
        } else if self.tail.observed {
            "Observed"
        } else {
            "Requested"
        };
        let subject = if self.experiment {
            " experiment:"
        } else if matches!(action, "Requested" | "Observed") {
            " command"
        } else {
            ""
        };
        format!("{action}{subject} {}", self.title)
    }

    fn status_detail(&self) -> Option<String> {
        if self.tail.completed && self.tail.exit == Some(0) && self.timing.is_some() {
            None
        } else {
            Some(self.tail.status())
        }
    }

    fn metadata(&self) -> Option<ev_gui::Div> {
        self.metadata.clone().map(|text| {
            div()
                .debug_selector(|| "terminal-experiment-details".into())
                .text_xs()
                .text_color(theme::muted())
                .child(crate::selection::plain(text))
        })
    }

    pub(crate) fn on_resize(&mut self, resize: Rc<dyn Fn(&mut App)>) {
        self.resize = resize;
    }

    pub(crate) fn set_timing(&mut self, timing: Option<String>, cx: &mut Context<Self>) {
        if self.timing != timing {
            self.timing = timing;
            cx.notify();
        }
    }

    pub(crate) fn sync(&mut self, process: &ShellProcess, cx: &mut Context<Self>) {
        let reset = process.observations.len() < self.seen
            || process.revision < self.revision
            || (!self.id.is_empty() && self.id != process.id);
        if reset {
            self.seen = 0;
            self.tail = Tail::default();
            self.expanded = false;
        }
        self.revision = process.revision;
        let changed = reset || self.id != process.id || self.seen != process.observations.len();
        if !changed {
            return;
        }
        self.id.clone_from(&process.id);
        for observation in process.observations.iter().skip(self.seen) {
            self.tail.observe(observation);
        }
        self.seen = process.observations.len();
        self.refresh_output();
        cx.notify();
    }

    // what a render shows changes only with the tail or the expansion.
    fn refresh_output(&mut self) {
        let shown = preview(&self.tail.text);
        self.hidden = self.tail.text.len() - shown.len();
        self.output = if self.expanded {
            self.tail.text.as_str()
        } else {
            shown
        }
        .to_owned()
        .into();
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Collapse => self.collapsed = !self.collapsed,
            Action::Expand => {
                self.expanded = !self.expanded;
                self.refresh_output();
            }
            Action::Copy => (self.copy)(cx),
            Action::Originals => (self.originals)(cx),
        }
        (self.resize)(cx);
        cx.notify();
    }

    fn button(
        id: &'static str,
        label: impl IntoElement,
        action: Action,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_none()
            .focusable()
            .tab_index(0)
            .cursor_pointer()
            .px_2()
            .py_1()
            .when(matches!(action, Action::Collapse), |d| {
                d.h(px(24.))
                    .py_0()
                    .flex()
                    .items_center()
                    .px_0()
                    .w(px(crate::cards::DISCLOSURE_WIDTH))
            })
            .rounded_md()
            .text_size(px(11.5))
            .text_color(theme::muted())
            .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
            .focus(|s| s.bg(theme::hover()).text_color(theme::text()))
            .on_key_down(ev_view_ui::controls::plain_tab_navigation)
            // ev-gui synthesizes activation clicks on key-up.
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.act(action, cx);
            }))
            .child(label)
    }

    fn actions(cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .child(Self::button(
                "copy-terminal",
                "Copy transcript",
                Action::Copy,
                cx,
            ))
            .child(Self::button(
                "original-terminal",
                "Original observations",
                Action::Originals,
                cx,
            ))
    }

    fn output(&self) -> impl IntoElement + use<> {
        selection::scope_as("process-terminal-transcript".into(), |selected| {
            div()
                .w_full()
                .font_family(theme::MONO)
                .text_size(px(11.))
                .line_height(px(18.))
                .child(
                    div()
                        .pl_3()
                        .py_1()
                        .debug_selector(|| "terminal-command".into())
                        .child(selected.text(
                            StyledText::new(self.command.clone()),
                            self.command.clone(),
                            selection::Join::BLOCK,
                        )),
                )
                .when(self.tail.omitted, |d| {
                    d.child(
                        div()
                            .pl_3()
                            .text_color(theme::faint())
                            .text_size(px(11.))
                            .child(
                                "Earlier output omitted · Copy transcript includes durable output",
                            ),
                    )
                })
                .child(
                    div()
                        .id("terminal-output")
                        .debug_selector(|| "terminal-output".into())
                        .w_full()
                        .when(!self.output.is_empty(), |d| {
                            d.pl_3()
                                .pb_2()
                                .child(div().text_color(theme::muted()).child(selected.text(
                                    StyledText::new(self.output.clone()),
                                    self.output.clone(),
                                    selection::Join::LINE,
                                )))
                        }),
                )
                .into_any_element()
        })
    }
}

fn timing(text: String) -> ev_gui::Div {
    div()
        .flex_none()
        .text_xs()
        .text_color(theme::faint())
        .child(text)
}

impl Terminal {
    /// The clickable line that names the process and folds its output.
    fn header(&self, cx: &mut Context<Self>) -> ev_gui::Stateful<ev_gui::Div> {
        let color = if self.tail.exit.is_some_and(|code| code != 0) {
            theme::danger()
        } else {
            theme::muted()
        };
        let title = self.action_title();
        let start = title.len() - self.title.len();
        let title =
            ev_gui::StyledText::new(title).with_highlights(self.target_color.map(|color| {
                (
                    start..start + self.title.len(),
                    ev_gui::HighlightStyle {
                        color: Some(color.into()),
                        ..Default::default()
                    },
                )
            }));
        div()
            .id("terminal-header")
            .debug_selector(|| "terminal-header".into())
            .w_full()
            .h(px(24.))
            .flex()
            .items_center()
            .rounded_md()
            .cursor_pointer()
            .hover(|header| header.bg(theme::hover()))
            .on_click(cx.listener(|this, _, _, cx| this.act(Action::Collapse, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .flex_1()
                    .child(Self::button(
                        "collapse-terminal",
                        crate::cards::chevron(!self.collapsed),
                        Action::Collapse,
                        cx,
                    ))
                    .child(
                        div()
                            .debug_selector(|| "terminal-icon".into())
                            .flex()
                            .items_center()
                            .flex_none()
                            .w(px(crate::cards::MARK_WIDTH))
                            .child(icons::icon(Icon::Terminal, 14., theme::faint())),
                    )
                    .child(
                        div()
                            .debug_selector(|| "terminal-title".into())
                            .text_size(px(theme::ACTIVITY_TEXT))
                            .text_color(theme::muted())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(title),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .ml_2()
                    .gap_1()
                    .children(self.status_detail().map(|status| {
                        div()
                            .debug_selector(|| "terminal-status".into())
                            .flex_none()
                            .text_xs()
                            .text_color(color)
                            .child(status)
                    }))
                    .children(self.timing.clone().map(timing)),
            )
    }
}

impl Render for Terminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("process-terminal")
            .debug_selector(|| "process-terminal".into())
            .w_full()
            .flex()
            .flex_col()
            .child(self.header(cx))
            .when(!self.collapsed, |d| {
                d.child(
                    div()
                        .ml_2()
                        .border_l_1()
                        .border_color(theme::border())
                        .children(self.metadata())
                        .child(self.output())
                        .when(self.hidden > 0, |d| {
                            d.child(Self::button(
                                "expand-terminal",
                                if self.expanded {
                                    "Show less".to_owned()
                                } else {
                                    format!("Show more · {} bytes hidden", self.hidden)
                                },
                                Action::Expand,
                                cx,
                            ))
                        })
                        .child(Self::actions(cx)),
                )
            })
    }
}

#[cfg(test)]
mod tests;
