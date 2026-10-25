//! one bounded presentation tail per durable shell process; no polling or I/O.
use std::rc::Rc;

use ev_protocol::{ShellObservation, ShellProcess};
use gpui::{
    App, Context, Div, IntoElement, Render, SharedString, Stateful, StyledText, Window, div,
    prelude::*, px,
};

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
    let mut end = lines.min(PREVIEW_BYTES).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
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
            let mut start = excess - self.text.len();
            while !text.is_char_boundary(start) {
                start += 1;
            }
            self.text.clear();
            self.text.push_str(&text[start..]);
        } else {
            let mut start = excess;
            while !self.text.is_char_boundary(start) {
                start += 1;
            }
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
                Some(0) => "Completed · exit 0".into(),
                Some(code) => format!("Failed · exit {code}"),
                None => "Completed".into(),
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
    Menu,
    Copy,
    Originals,
}

pub(crate) struct Terminal {
    command: String,
    id: String,
    seen: usize,
    revision: u64,
    tail: Tail,
    collapsed: bool,
    expanded: bool,
    menu_open: bool,
    copy: Rc<dyn Fn(&mut App)>,
    originals: Rc<dyn Fn(&mut App)>,
    resize: Rc<dyn Fn(&mut App)>,
}

impl Terminal {
    pub(crate) fn new(
        command: String,
        copy: Rc<dyn Fn(&mut App)>,
        originals: Rc<dyn Fn(&mut App)>,
    ) -> Self {
        Self {
            command,
            id: String::new(),
            seen: 0,
            revision: 0,
            tail: Tail::default(),
            collapsed: true,
            expanded: false,
            menu_open: false,
            copy,
            originals,
            resize: Rc::new(|_| {}),
        }
    }

    pub(crate) fn on_resize(&mut self, resize: Rc<dyn Fn(&mut App)>) {
        self.resize = resize;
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
        cx.notify();
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Collapse => {
                self.collapsed = !self.collapsed;
                (self.resize)(cx);
            }
            Action::Expand => {
                self.expanded = !self.expanded;
                (self.resize)(cx);
            }
            Action::Menu => {
                self.menu_open = !self.menu_open;
                (self.resize)(cx);
            }
            Action::Copy => {
                (self.copy)(cx);
                self.menu_open = false;
                (self.resize)(cx);
            }
            Action::Originals => {
                (self.originals)(cx);
                self.menu_open = false;
                (self.resize)(cx);
            }
        }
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
            .when(matches!(action, Action::Collapse | Action::Menu), |d| {
                d.h(px(24.)).py_0().flex().items_center()
            })
            .when(matches!(action, Action::Collapse), |d| {
                d.px_0().w(px(crate::cards::DISCLOSURE_WIDTH))
            })
            .rounded_md()
            .text_size(px(11.5))
            .text_color(theme::muted())
            .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
            .focus(|s| s.bg(theme::hover()).text_color(theme::text()))
            // GPUI synthesizes keyboard clicks on key-up; no parallel key handler.
            .on_click(cx.listener(move |this, _, _, cx| this.act(action, cx)))
            .child(label)
    }

    fn menu(cx: &mut Context<Self>) -> Div {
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
            let command: SharedString = format!("$ {}", self.command).into();
            let output: SharedString = if self.expanded {
                self.tail.text.as_str()
            } else {
                preview(&self.tail.text)
            }
            .to_owned()
            .into();
            div()
                .w_full()
                .font_family(theme::MONO)
                .text_size(px(12.))
                .line_height(px(21.))
                .child(
                    div()
                        .pl_3()
                        .py_1()
                        .debug_selector(|| "terminal-command".into())
                        .child(selected.text(
                            StyledText::new(command.clone()),
                            command,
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
                        .when(!output.is_empty(), |d| {
                            d.pl_3()
                                .pb_2()
                                .child(div().text_color(theme::muted()).child(selected.text(
                                    StyledText::new(output.clone()),
                                    output,
                                    selection::Join::LINE,
                                )))
                        }),
                )
                .into_any_element()
        })
    }
}

impl Render for Terminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = if self.tail.exit.is_some_and(|code| code != 0) {
            theme::danger()
        } else if self.tail.completed {
            theme::added()
        } else {
            theme::muted()
        };
        div()
            .id("process-terminal")
            .debug_selector(|| "process-terminal".into())
            .w_full()
            .when(!self.collapsed || self.menu_open, Styled::my_2)
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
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
                                    .child(if self.collapsed {
                                        self.command.clone()
                                    } else {
                                        "Terminal".into()
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .ml_2()
                            .gap_1()
                            .child(
                                div()
                                    .debug_selector(|| "terminal-status".into())
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(color)
                                    .child(self.tail.status()),
                            )
                            .child(Self::button("terminal-menu", "···", Action::Menu, cx)),
                    ),
            )
            .when(self.menu_open, |d| d.child(Self::menu(cx)))
            .when(!self.collapsed, |d| {
                d.child(
                    div()
                        .ml_2()
                        .border_l_1()
                        .border_color(theme::border())
                        .child(self.output())
                        .when(preview(&self.tail.text).len() < self.tail.text.len(), |d| {
                            d.child(Self::button(
                                "expand-terminal",
                                if self.expanded {
                                    "Show less".to_owned()
                                } else {
                                    format!(
                                        "Show more · {} bytes hidden",
                                        self.tail.text.len() - preview(&self.tail.text).len()
                                    )
                                },
                                Action::Expand,
                                cx,
                            ))
                        }),
                )
            })
    }
}

#[cfg(test)]
mod tests;
