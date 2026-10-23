//! one bounded presentation tail per durable shell process; no polling or I/O.
use std::rc::Rc;

use ev_protocol::{ShellObservation, ShellProcess};
use gpui::{
    App, Context, Div, IntoElement, Render, ScrollHandle, SharedString, Stateful, StyledText,
    Window, div, prelude::*, px,
};

use crate::{selection, theme};

const TAIL_BYTES: usize = 16 * 1024;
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
    Latest,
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
    expired: bool,
    scroll: ScrollHandle,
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
            collapsed: false,
            expired: false,
            scroll: ScrollHandle::new(),
            copy,
            originals,
            resize: Rc::new(|_| {}),
        }
    }

    pub(crate) fn on_resize(&mut self, resize: Rc<dyn Fn(&mut App)>) {
        self.resize = resize;
    }

    fn at_bottom(&self) -> bool {
        self.scroll.max_offset().height + self.scroll.offset().y <= px(2.)
    }

    pub(crate) fn sync(&mut self, process: &ShellProcess, cx: &mut Context<Self>) {
        let reset = process.observations.len() < self.seen
            || process.revision < self.revision
            || (!self.id.is_empty() && self.id != process.id);
        if reset {
            self.seen = 0;
            self.tail = Tail::default();
            self.expired = false;
            self.scroll = ScrollHandle::new();
        }
        self.revision = process.revision;
        let changed = reset || self.id != process.id || self.seen != process.observations.len();
        if !changed {
            return;
        }
        self.id.clone_from(&process.id);
        let follow = self.at_bottom();
        let mut trimmed = false;
        for observation in process.observations.iter().skip(self.seen) {
            trimmed |= self.tail.observe(observation);
        }
        self.seen = process.observations.len();
        if follow {
            self.scroll.scroll_to_bottom();
        } else if trimmed {
            // wrapped rows have variable heights: report expiration rather than
            // pretending the old pixel offset still names the same bytes.
            self.expired = true;
        }
        cx.notify();
    }

    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Collapse => {
                self.collapsed = !self.collapsed;
                (self.resize)(cx);
            }
            Action::Latest => {
                self.expired = false;
                self.scroll.scroll_to_bottom();
            }
            Action::Copy => (self.copy)(cx),
            Action::Originals => (self.originals)(cx),
        }
        cx.notify();
    }

    fn button(
        id: &'static str,
        label: &'static str,
        action: Action,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .focusable()
            .tab_index(0)
            .cursor_pointer()
            .px_2()
            .py_1()
            .rounded_md()
            .text_size(px(11.5))
            .text_color(theme::muted())
            .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
            .focus(|s| s.bg(theme::hover()).text_color(theme::text()))
            // GPUI synthesizes keyboard clicks on key-up; no parallel key handler.
            .on_click(cx.listener(move |this, _, _, cx| this.act(action, cx)))
            .child(label)
    }

    fn output(&self) -> impl IntoElement + use<> {
        selection::scope_as("process-terminal-transcript".into(), |selected| {
            let command: SharedString = format!("$ {}", self.command).into();
            let output: SharedString = self.tail.text.clone().into();
            div()
                .w_full()
                .font_family(theme::MONO)
                .text_size(px(12.))
                .line_height(px(21.))
                .child(
                    div()
                        .px_4()
                        .py_3()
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
                            .px_4()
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
                        .min_h_0()
                        .max_h(px(330.))
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .when(!output.is_empty(), |d| {
                            d.px_4().pb_3().child(
                                div()
                                    .ml(px(5.))
                                    .pl(px(17.))
                                    .border_l_1()
                                    .border_color(theme::border())
                                    .text_color(theme::muted())
                                    .child(selected.text(
                                        StyledText::new(output.clone()),
                                        output,
                                        selection::Join::LINE,
                                    )),
                            )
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
        div().id("process-terminal").debug_selector(|| "process-terminal".into()).w_full().flex().flex_col().rounded_lg().border_1()
            .border_color(theme::border()).bg(theme::fade(theme::code_bg(), 0.48)).overflow_hidden()
            .child(div().w_full().flex_shrink_0().px_2().py_1().flex().flex_wrap().gap_1().items_center().justify_between().border_b_1().border_color(theme::border())
                .child(div().flex().items_center().gap_1().min_w_0().flex_1()
                    .child(Self::button("collapse-terminal", if self.collapsed { "›" } else { "⌄" }, Action::Collapse, cx))
                    .child(div().text_size(px(12.)).text_color(theme::text()).min_w_0().truncate()
                        .child(if self.collapsed { self.command.clone() } else { "Terminal".into() })))
                .child(div().flex().flex_wrap().gap_1()
                    .child(Self::button("copy-terminal", "Copy transcript", Action::Copy, cx))
                    .child(Self::button("original-terminal", "Original observations", Action::Originals, cx))))
            .when(!self.collapsed, |d| d.child(self.output()))
            .when(self.expired, |d| d.child(div().px_4().py_1().text_size(px(11.)).text_color(theme::accent())
                .child("Earlier output expired while reading · use Copy transcript or Original observations")))
            .child(div().w_full().flex_shrink_0().px_3().py_1().flex().flex_wrap().gap_1().items_center().justify_between().border_t_1().border_color(theme::border())
                .child(div().text_size(px(11.)).text_color(color).child(self.tail.status()))
                .child(div().flex().items_center().gap_2()
                    .child(div().font_family(theme::MONO).text_size(px(10.5)).text_color(theme::faint())
                        .child(if self.id.is_empty() { "Process pending".to_owned() } else { self.id.clone() }))
                    .when(!self.collapsed, |d| d.child(Self::button("latest-output", "↓ Latest", Action::Latest, cx)))))
    }
}

#[cfg(test)]
mod tests;
