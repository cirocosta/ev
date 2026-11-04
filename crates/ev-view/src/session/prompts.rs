//! Recorded instructions, never reconstructed from the current workspace.
use std::rc::Rc;

use ev_gui::{
    AnyElement, ClipboardItem, Context, ElementId, Entity, FocusHandle, IntoElement, ListAlignment,
    ListState, ParentElement, SharedString, StyledText, Window, anchored, deferred, div, list,
    point, prelude::*, px,
};
use ev_protocol::{Entry, InstructionSource, Prompt, Turn};

use super::SessionView;
use crate::{selection, theme};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Instructions,
    Sources,
    Tools,
}

type Record = (u64, ev_protocol::Time, std::sync::Arc<Prompt>);

pub(super) struct Inspector {
    records: Vec<Record>,
    selected: usize,
    sources: String,
    page: Page,
    text: String,
    chunks: Rc<Vec<SharedString>>,
    list: ListState,
    focus: FocusHandle,
    restore: Option<FocusHandle>,
    controls: Vec<FocusHandle>,
    turn_number: usize,
}

impl Inspector {
    pub(super) fn focus(&self, window: &mut Window) {
        self.controls[0].focus(window);
    }

    fn refresh(&mut self) {
        self.text = match self.page {
            Page::Sources => self.sources.clone(),
            Page::Instructions => self.records.get(self.selected).map_or_else(
                || "No system prompt was recorded for this turn. Older logs cannot reconstruct the exact prompt.".into(),
                |(_, _, prompt)| prompt.instructions.clone(),
            ),
            Page::Tools => self.records.get(self.selected).map_or_else(
                || "No tool definitions were recorded.".into(),
                |(_, _, prompt)| {
                    if prompt.scope == "append" {
                        "Claude Code supplies its own tools; their definitions are not visible to ev.".into()
                    } else {
                        let tools: Vec<_> = prompt.tools.iter().map(ev_protocol::Opaque::value).collect();
                        serde_json::to_string_pretty(&tools).unwrap_or_default()
                    }
                },
            ),
        };
        self.chunks = Rc::new(chunks(&self.text));
        self.list.reset(self.chunks.len());
    }
}

// keep layout bounded even for long instruction files or a single huge line.
fn chunks(text: &str) -> Vec<SharedString> {
    let mut result = Vec::new();
    let mut start = 0;
    let mut lines = 0;
    for (i, ch) in text.char_indices() {
        lines += usize::from(ch == '\n');
        if i > start && (i - start >= 4096 || lines >= 24) {
            result.push(text[start..i].to_string().into());
            start = i;
            lines = 0;
        }
    }
    if start < text.len() {
        result.push(text[start..].to_string().into());
    }
    result
}

fn sources_text(
    sources: &[InstructionSource],
    instructions: &str,
    skills: &[ev_protocol::Skill],
) -> String {
    use std::fmt::Write as _;
    let mut text = String::from("Instruction files · frozen when the session loaded\n\n");
    if sources.is_empty() {
        if instructions.is_empty() {
            text.push_str("No instruction files recorded.\n");
        } else {
            text.push_str("Individual source metadata was not recorded in this older session. Frozen project instructions:\n\n");
            text.push_str(instructions);
            text.push('\n');
        }
    }
    for source in sources {
        let _ = writeln!(text, "{}\n\n{}\n", source.path, source.text);
    }
    text.push_str("\nSkill catalog · available, not necessarily read\n\n");
    if skills.is_empty() {
        text.push_str("No skills in the recorded catalog.");
    } else {
        for skill in skills {
            let _ = writeln!(
                text,
                "{}\n{}\n{}\n",
                skill.name, skill.path, skill.description
            );
        }
    }
    text
}

/// What a turn's requests were prepared with. An unchanged prompt is recorded
/// only once, by an earlier turn, so the turn's first request sent that one if
/// no record of its own came before its first reply. With no reply and no
/// record, a turn that ended may have sent nothing.
fn revisions(prompts: &[Record], turn: &Turn) -> Vec<Record> {
    let mut records: Vec<_> = prompts
        .iter()
        .filter(|(_, _, prompt)| prompt.turn == turn.id)
        .cloned()
        .collect();
    let replied = turn.calls.first().map(|call| call.time);
    let inherited = match records.first() {
        Some((_, time, _)) => replied.is_some_and(|replied| replied < *time),
        None => replied.is_some() || turn.end.is_none(),
    };
    if inherited {
        // at, not before, its start: an earlier turn's record may share the
        // timestamp, a later turn's cannot come before this turn's start.
        let earlier = prompts
            .iter()
            .rfind(|(_, time, prompt)| *time <= turn.start && prompt.turn != turn.id);
        records.splice(0..0, earlier.cloned());
    }
    records
}

impl SessionView {
    /// Opens a turn's recorded revisions, or the first turn from setup.
    pub(crate) fn inspect_prompt(
        &mut self,
        entry: Option<usize>,
        page: Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let turn = entry.and_then(|entry| match self.transcript.entries.get(entry) {
            Some(Entry::Turn(turn)) => Some(turn),
            _ => None,
        });
        let turn = turn.or_else(|| self.transcript.turns().next());
        let turn_number = self
            .transcript
            .turns()
            .position(|candidate| turn.is_some_and(|turn| turn.id == candidate.id))
            .map_or(0, |n| n + 1);
        let records = turn.map_or_else(Vec::new, |turn| revisions(&self.transcript.prompts, turn));
        let (instructions, instruction_sources) = self.transcript.instructions();
        let (_, skills) = self.transcript.skills();
        let sources = sources_text(instruction_sources, instructions, skills);
        let mut inspector = Inspector {
            selected: records.len().saturating_sub(1),
            records,
            sources,
            page,
            text: String::new(),
            chunks: Rc::default(),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            focus: cx.focus_handle(),
            restore: window.focused(cx),
            controls: (0..7).map(|_| cx.focus_handle()).collect(),
            turn_number,
        };
        inspector.refresh();
        inspector.controls[0].focus(window);
        self.prompt_inspector = Some(inspector);
        cx.notify();
    }

    pub(super) fn close_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(inspector) = self.prompt_inspector.take() {
            if let Some(focus) = inspector.restore {
                focus.focus(window);
            }
            cx.notify();
        }
    }

    fn prompt_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if let Some(inspector) = &mut self.prompt_inspector {
            inspector.page = page;
            inspector.refresh();
            cx.notify();
        }
    }

    fn prompt_revision(&mut self, next: bool, cx: &mut Context<Self>) {
        if let Some(inspector) = &mut self.prompt_inspector {
            inspector.selected = if next {
                (inspector.selected + 1).min(inspector.records.len().saturating_sub(1))
            } else {
                inspector.selected.saturating_sub(1)
            };
            inspector.refresh();
            cx.notify();
        }
    }

    fn copy_prompt(&self, cx: &mut Context<Self>) {
        if let Some(inspector) = &self.prompt_inspector {
            cx.write_to_clipboard(ClipboardItem::new_string(inspector.text.clone()));
        }
    }

    fn prompt_key(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let Some(inspector) = &self.prompt_inspector else {
            return;
        };
        let index = inspector
            .controls
            .iter()
            .position(|focus| focus.is_focused(window));
        match key {
            "escape" => self.close_prompt(window, cx),
            "tab" => {
                let order: &[usize] = if inspector.records.len() > 1 {
                    &[0, 1, 2, 3, 4, 5, 6]
                } else {
                    &[0, 1, 2, 5, 6]
                };
                let current = order.iter().position(|i| Some(*i) == index).unwrap_or(0);
                let next = if event.keystroke.modifiers.shift {
                    (current + order.len() - 1) % order.len()
                } else {
                    (current + 1) % order.len()
                };
                inspector.controls[order[next]].focus(window);
            }
            "enter" | "space" => match index {
                Some(0) => self.prompt_page(Page::Instructions, cx),
                Some(1) => self.prompt_page(Page::Sources, cx),
                Some(2) => self.prompt_page(Page::Tools, cx),
                Some(3) => self.prompt_revision(false, cx),
                Some(4) => self.prompt_revision(true, cx),
                Some(5) => self.copy_prompt(cx),
                Some(6) => self.close_prompt(window, cx),
                _ => {}
            },
            _ => return,
        }
        cx.stop_propagation();
    }

    fn prompt_tabs(inspector: &Inspector, view: &Entity<Self>) -> AnyElement {
        // let ev-gui focus controls on mouse-down; the panel contains propagation.
        let mut tabs = div().flex().flex_wrap().items_center().gap_2();
        for (index, (page, label)) in [
            (Page::Instructions, "Instructions"),
            (Page::Sources, "Sources"),
            (Page::Tools, "Tools"),
        ]
        .into_iter()
        .enumerate()
        {
            let owner = view.clone();
            tabs = tabs.child(
                div()
                    .id(label)
                    .debug_selector(move || label.into())
                    .cursor_pointer()
                    .track_focus(&inspector.controls[index])
                    .flex_shrink_0()
                    .border_1()
                    .border_color(theme::panel())
                    .focus(|s| s.border_color(theme::muted()))
                    .hover(|s| s.bg(theme::hover()))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .text_color(if inspector.page == page {
                        theme::text()
                    } else {
                        theme::muted()
                    })
                    .when(inspector.page == page, |s| s.bg(theme::hover()))
                    .on_click(move |_, _, cx| owner.update(cx, |v, cx| v.prompt_page(page, cx)))
                    .child(label),
            );
        }
        let mut navigation = div().flex().flex_wrap().items_center().gap_2();
        if inspector.records.len() > 1 {
            for (next, label) in [(false, "Previous"), (true, "Next")] {
                let owner = view.clone();
                navigation = navigation.child(
                    div()
                        .id(label)
                        .debug_selector(move || label.into())
                        .cursor_pointer()
                        .track_focus(&inspector.controls[if next { 4 } else { 3 }])
                        .flex_shrink_0()
                        .rounded_md()
                        .border_1()
                        .border_color(theme::panel())
                        .focus(|s| s.border_color(theme::muted()))
                        .hover(|s| s.bg(theme::hover()))
                        .px_2()
                        .py_1()
                        .on_click(move |_, _, cx| {
                            owner.update(cx, |v, cx| v.prompt_revision(next, cx));
                        })
                        .child(label),
                );
            }
            navigation = navigation.child(format!(
                "{} / {}",
                inspector.selected + 1,
                inspector.records.len()
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(tabs)
            .when(inspector.records.len() > 1, |s| s.child(navigation))
            .into_any_element()
    }

    fn prompt_body(inspector: &Inspector) -> AnyElement {
        let text = inspector.chunks.clone();
        let page_key = inspector.page as u64;
        let revision = inspector.selected as u64;
        list(inspector.list.clone(), move |i, _, _| {
            let content = text[i].clone();
            div()
                .w_full()
                .min_w_0()
                .px_5()
                .child(selection::scope_as(
                    ElementId::NamedInteger(
                        "prompt-text".into(),
                        (revision << 32) | (page_key << 24) | i as u64,
                    ),
                    |selection| {
                        selection.text(
                            StyledText::new(content.clone()),
                            content,
                            selection::Join::LINE,
                        )
                    },
                ))
                .into_any_element()
        })
        .flex_1()
        .into_any_element()
    }

    fn prompt_panel(inspector: &Inspector, window: &Window, view: &Entity<Self>) -> AnyElement {
        let viewport = window.viewport_size();
        let close = view.clone();
        let copy = view.clone();
        let (title, detail, scope) = Self::prompt_description(inspector);
        div()
            .id("prompt-inspector")
            .debug_selector(|| "prompt-inspector".into())
            .w(px((f32::from(viewport.width) - 48.).clamp(240., 980.)))
            .h(px((f32::from(viewport.height) - 64.).max(160.)))
            .flex()
            .flex_col()
            .rounded_lg()
            .overflow_hidden()
            .bg(theme::panel())
            .shadow_lg()
            .text_size(px(theme::SMALL))
            .text_color(theme::text())
            .on_mouse_down(ev_gui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px_5()
                    .pt_4()
                    .pb_3()
                    .flex()
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_base().child(title))
                            .child(
                                div()
                                    .mt_1()
                                    .text_xs()
                                    .text_color(theme::muted())
                                    .child(detail),
                            ),
                    )
                    .child(
                        div()
                            .id("copy-prompt")
                            .cursor_pointer()
                            .track_focus(&inspector.controls[5])
                            .flex_shrink_0()
                            .rounded_md()
                            .border_1()
                            .border_color(theme::panel())
                            .focus(|s| s.border_color(theme::muted()))
                            .hover(|s| s.bg(theme::hover()))
                            .debug_selector(|| "copy-prompt".into())
                            .px_2()
                            .py_1()
                            .text_color(theme::muted())
                            .on_click(move |_, _, cx| copy.update(cx, |v, cx| v.copy_prompt(cx)))
                            .child("Copy"),
                    )
                    .child(
                        div()
                            .id("close-prompt")
                            .cursor_pointer()
                            .track_focus(&inspector.controls[6])
                            .flex_shrink_0()
                            .rounded_md()
                            .border_1()
                            .border_color(theme::panel())
                            .focus(|s| s.border_color(theme::muted()))
                            .hover(|s| s.bg(theme::hover()))
                            .debug_selector(|| "close-prompt".into())
                            .px_2()
                            .py_1()
                            .text_color(theme::muted())
                            .on_click(move |_, window, cx| {
                                close.update(cx, |v, cx| v.close_prompt(window, cx));
                            })
                            .child("Close"),
                    ),
            )
            .child(
                div()
                    .px_5()
                    .pb_3()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(scope),
            )
            .child(
                div()
                    .px_3()
                    .pb_3()
                    .child(Self::prompt_tabs(inspector, view)),
            )
            .child(Self::prompt_body(inspector))
            .child(div().h_4())
            .into_any_element()
    }

    fn prompt_description(inspector: &Inspector) -> (&'static str, String, &'static str) {
        let record = inspector.records.get(inspector.selected);
        let title = record.map_or("Session instructions", |(_, _, prompt)| {
            if prompt.scope == "append" {
                "ev-provided Claude instructions"
            } else {
                "System prompt"
            }
        });
        let detail = record.map_or_else(
            || "No prompt recorded".to_string(),
            |(seq, time, _)| {
                let turn = inspector.turn_number;
                format!(
                    "Turn {turn} · {} · event {seq}",
                    theme::local(*time, "%H:%M:%S")
                )
            },
        );
        let scope = if record.is_some_and(|(_, _, prompt)| prompt.scope == "append") {
            "Exact ev append text. Claude Code’s built-in system prompt, tools and internal context are not exposed."
        } else if record.is_none() {
            "No exact prompt capture is available for this turn. Sources show only the session’s frozen instruction files and catalog."
        } else {
            "Exact ev instructions prepared for dispatch. Tools are separate. Memory, planning guidance and loaded skill bodies appear in conversation context, not in this system text. Auxiliary model requests are not included."
        };
        (title, detail, scope)
    }

    pub(super) fn prompt_overlay(
        &self,
        window: &Window,
        view: &Entity<Self>,
    ) -> Option<AnyElement> {
        let inspector = self.prompt_inspector.as_ref()?;
        let viewport = window.viewport_size();
        let keys = view.clone();
        let outside = view.clone();
        let panel = Self::prompt_panel(inspector, window, view);
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("prompt-scrim")
                        .track_focus(&inspector.focus)
                        .w(viewport.width)
                        .h(viewport.height)
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(ev_gui::black().opacity(0.35))
                        .capture_key_down(move |e, window, cx| {
                            keys.update(cx, |v, cx| v.prompt_key(e, window, cx));
                        })
                        // ev-gui activates focused buttons on release; never let a handled
                        // press activate the newly focused control a second time.
                        .capture_key_up(|e, _, cx| {
                            if matches!(
                                e.keystroke.key.as_str(),
                                "tab" | "enter" | "space" | "escape"
                            ) {
                                cx.stop_propagation();
                            }
                        })
                        .on_mouse_down(ev_gui::MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            outside.update(cx, |v, cx| v.close_prompt(window, cx));
                        })
                        .child(panel),
                ),
            )
            .with_priority(9)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Host(Entity<SessionView>);

    fn keys(cx: &mut ev_gui::VisualTestContext, chords: &str) {
        // ev-gui activates focused controls on release, not just key-down.
        for chord in chords.split_whitespace() {
            cx.simulate_keystrokes(chord);
            cx.simulate_event(ev_gui::KeyUpEvent {
                keystroke: ev_gui::Keystroke::parse(chord).unwrap(),
            });
        }
    }

    impl ev_gui::Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    fn view_of(
        cx: &mut ev_gui::TestAppContext,
        events: Vec<serde_json::Value>,
    ) -> Entity<SessionView> {
        cx.new(|cx| {
            let mut view = crate::session::closed_view("machine", "session", cx);
            let batch = events
                .into_iter()
                .enumerate()
                .map(|(i, mut event)| {
                    event["seq"] = (i as u64 + 1).into();
                    if event.get("time").is_none() {
                        event["time"] = "2026-10-19T00:00:00Z".into();
                    }
                    crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(
                        serde_json::from_value(event).unwrap(),
                    )))
                })
                .collect();
            view.apply(batch, cx);
            view.editor
                .update(cx, |editor, cx| editor.set_text("retained draft", cx));
            view
        })
    }

    fn fixture(cx: &mut ev_gui::TestAppContext, exact: &str) -> Entity<SessionView> {
        use serde_json::json;
        view_of(
            cx,
            vec![
                json!({"type":"session", "session":{"id":"session", "cwd":"/w",
                    "settings":{"model":"m", "permissions":"full-access"}}}),
                json!({"type":"turn.start", "turn_start":{"id":"old"}}),
                json!({"type":"prompt", "prompt":{"turn":"old", "scope":"system", "instructions":"first captured instructions"}}),
                json!({"type":"prompt", "prompt":{"turn":"old", "scope":"system", "instructions":exact}}),
                json!({"type":"turn.end", "turn_end":{"id":"old", "status":"completed"}}),
                json!({"type":"turn.start", "turn_start":{"id":"new"}}),
                json!({"type":"prompt", "prompt":{"turn":"new", "scope":"system", "instructions":"different current capture"}}),
                json!({"type":"turn.end", "turn_end":{"id":"new", "status":"completed"}}),
                json!({"type":"turn.start", "turn_start":{"id":"unchanged"}}),
            ],
        )
    }

    /// What the inspector offers for turn `id` of a log whose events each
    /// happen a second after the one before.
    fn shown(
        cx: &mut ev_gui::TestAppContext,
        id: &str,
        events: Vec<serde_json::Value>,
    ) -> Vec<String> {
        let session = serde_json::json!({"type":"session", "session":{"id":"session", "cwd":"/w",
            "settings":{"model":"m", "permissions":"full-access"}}});
        let events = std::iter::once(session)
            .chain(events)
            .enumerate()
            .map(|(i, mut event)| {
                event["time"] = format!("2026-10-19T00:00:{i:02}Z").into();
                event
            })
            .collect();
        let view = view_of(cx, events);
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let entry = view
                    .transcript
                    .entries
                    .iter()
                    .position(|entry| matches!(entry, Entry::Turn(turn) if turn.id == id))
                    .unwrap();
                view.inspect_prompt(Some(entry), Page::Instructions, window, cx);
                let inspector = view.prompt_inspector.as_ref().unwrap();
                inspector
                    .records
                    .iter()
                    .map(|(_, _, prompt)| prompt.instructions.clone())
                    .collect()
            })
        })
    }

    fn start(id: &str) -> serde_json::Value {
        serde_json::json!({"type":"turn.start", "turn_start":{"id":id}})
    }
    fn prompt(turn: &str, scope: &str, instructions: &str) -> serde_json::Value {
        serde_json::json!({"type":"prompt", "prompt":{"turn":turn, "scope":scope, "instructions":instructions}})
    }
    fn reply() -> serde_json::Value {
        serde_json::json!({"type":"message", "message":{"role":"assistant", "text":"reply"}})
    }
    fn end(id: &str, status: &str) -> serde_json::Value {
        serde_json::json!({"type":"turn.end", "turn_end":{"id":id, "status":status}})
    }

    #[ev_gui::test]
    fn a_capture_after_the_first_reply_keeps_the_opening_prompt(cx: &mut ev_gui::TestAppContext) {
        let shown = shown(
            cx,
            "later",
            vec![
                start("first"),
                prompt("first", "system", "opening"),
                reply(),
                end("first", "completed"),
                start("later"),
                reply(),
                prompt("later", "diagram", "repair"),
                end("later", "completed"),
            ],
        );
        assert_eq!(shown, ["opening", "repair"]);
    }

    #[ev_gui::test]
    fn a_capture_before_the_first_reply_is_the_opening_prompt(cx: &mut ev_gui::TestAppContext) {
        let shown = shown(
            cx,
            "later",
            vec![
                start("first"),
                prompt("first", "system", "earlier"),
                reply(),
                end("first", "completed"),
                start("later"),
                prompt("later", "system", "opening"),
                reply(),
                prompt("later", "system", "selected a tool"),
                end("later", "completed"),
            ],
        );
        assert_eq!(shown, ["opening", "selected a tool"]);
    }

    #[ev_gui::test]
    fn a_replied_turn_with_no_capture_shows_the_earlier_prompt(cx: &mut ev_gui::TestAppContext) {
        let shown = shown(
            cx,
            "later",
            vec![
                start("first"),
                prompt("first", "system", "opening"),
                reply(),
                end("first", "completed"),
                start("later"),
                reply(),
                end("later", "completed"),
            ],
        );
        assert_eq!(shown, ["opening"]);
    }

    #[ev_gui::test]
    fn a_turn_with_no_reply_is_not_shown_an_earlier_prompt(cx: &mut ev_gui::TestAppContext) {
        let shown = shown(
            cx,
            "failed",
            vec![
                start("first"),
                prompt("first", "system", "earlier"),
                reply(),
                end("first", "completed"),
                start("failed"),
                end("failed", "failed"),
            ],
        );
        assert_eq!(shown, [] as [&str; 0]);
    }

    #[ev_gui::test]
    fn a_turn_without_a_capture_shows_the_latest_before_it(cx: &mut ev_gui::TestAppContext) {
        let view = fixture(cx, "old");
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let entry = view
                    .transcript
                    .entries
                    .iter()
                    .position(|entry| matches!(entry, Entry::Turn(turn) if turn.id == "unchanged"))
                    .unwrap();
                view.inspect_prompt(Some(entry), Page::Instructions, window, cx);
                let inspector = view.prompt_inspector.as_ref().unwrap();
                assert_eq!(inspector.text, "different current capture");
                assert_eq!(inspector.turn_number, 3);
            });
        });
    }

    #[ev_gui::test]
    fn old_capture_copy_and_modal_keyboard_restore_draft(cx: &mut ev_gui::TestAppContext) {
        use ev_gui::Focusable;
        let exact = "old captured instructions\n".repeat(1200);
        let view = fixture(cx, &exact);
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        cx.simulate_resize(ev_gui::size(px(1000.), px(800.)));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.editor.read(cx).focus_handle(cx).focus(window);
                let entry = view
                    .transcript
                    .entries
                    .iter()
                    .position(|entry| matches!(entry, Entry::Turn(turn) if turn.id == "old"))
                    .unwrap();
                view.inspect_prompt(Some(entry), Page::Instructions, window, cx);
                let inspector = view.prompt_inspector.as_ref().unwrap();
                assert_eq!(inspector.text, exact);
                assert_eq!(inspector.turn_number, 1);
                assert!(inspector.chunks.len() > 1);
                view.focus_box(window, cx);
                assert!(!view.box_focused(window, cx));
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        // wrap backward to close, then forward to the first tab.
        keys(cx, "shift-tab tab tab space");
        view.read_with(cx, |view, _| {
            assert!(view.prompt_inspector.as_ref().unwrap().page == Page::Sources);
        });
        keys(cx, "tab tab tab tab enter");
        let sources = view.read_with(cx, |view, _| {
            view.prompt_inspector.as_ref().unwrap().text.clone()
        });
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(sources.clone())
            );
        });
        keys(
            cx,
            "shift-tab shift-tab shift-tab shift-tab shift-tab enter tab tab tab tab tab enter",
        );
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(exact.clone())
            );
        });
        view.read_with(cx, |view, _| assert!(view.prompt_inspector.is_some()));
        keys(cx, "escape");
        cx.update(|window, cx| {
            view.read_with(cx, |view, cx| {
                assert!(view.prompt_inspector.is_none());
                assert!(view.box_focused(window, cx));
                assert_eq!(view.editor.read(cx).text(), "retained draft");
            });
        });
    }

    fn open_old_prompt(view: &Entity<SessionView>, cx: &mut ev_gui::VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let entry = view
                    .transcript
                    .entries
                    .iter()
                    .position(|entry| matches!(entry, Entry::Turn(turn) if turn.id == "old"))
                    .unwrap();
                view.inspect_prompt(Some(entry), Page::Instructions, window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }

    #[ev_gui::test]
    fn mouse_focus_handoff_drives_inspector_keyboard_actions(cx: &mut ev_gui::TestAppContext) {
        let view = fixture(cx, "exact recorded instructions");
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        cx.simulate_resize(ev_gui::size(px(1000.), px(800.)));
        open_old_prompt(&view, cx);
        for (selector, index) in [
            ("Sources", 1),
            ("Tools", 2),
            ("Previous", 3),
            ("Next", 4),
            ("copy-prompt", 5),
            ("Instructions", 0),
        ] {
            let bounds = cx.debug_bounds(selector).expect(selector);
            cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
            cx.update(|window, cx| {
                view.read_with(cx, |view, cx| {
                    let inspector = view.prompt_inspector.as_ref().unwrap();
                    assert!(inspector.controls[index].is_focused(window), "{selector}");
                    assert!(inspector.focus.contains_focused(window, cx));
                    assert!(!view.box_focused(window, cx));
                });
            });
        }
        // a mouse-selected tab must be the starting point for keyboard traversal.
        let bounds = cx.debug_bounds("Sources").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        keys(cx, "tab enter");
        view.read_with(cx, |view, _| {
            assert!(view.prompt_inspector.as_ref().unwrap().page == Page::Tools);
        });
        let bounds = cx.debug_bounds("copy-prompt").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        keys(cx, "tab enter");
        view.read_with(cx, |view, _| assert!(view.prompt_inspector.is_none()));
    }

    #[ev_gui::test]
    fn narrow_multi_revision_inspector_keeps_controls_visible_and_clickable(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let view = fixture(cx, "exact recorded instructions");
        let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
        cx.simulate_resize(ev_gui::size(px(320.), px(800.)));
        open_old_prompt(&view, cx);
        let panel = cx.debug_bounds("prompt-inspector").unwrap();
        for selector in [
            "Instructions",
            "Sources",
            "Tools",
            "Previous",
            "Next",
            "copy-prompt",
            "close-prompt",
        ] {
            let bounds = cx.debug_bounds(selector).expect(selector);
            assert!(
                bounds.size.width > px(0.) && bounds.size.height > px(0.),
                "{selector}"
            );
            assert!(
                bounds.left() >= panel.left() && bounds.right() <= panel.right(),
                "{selector}"
            );
            assert!(
                bounds.top() >= panel.top() && bounds.bottom() <= panel.bottom(),
                "{selector}"
            );
        }
        for (selector, selected, text) in [
            ("Previous", 0, "first captured instructions"),
            ("Next", 1, "exact recorded instructions"),
        ] {
            let bounds = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
            view.read_with(cx, |view, _| {
                assert_eq!(view.prompt_inspector.as_ref().unwrap().selected, selected);
            });
            let copy = cx.debug_bounds("copy-prompt").unwrap();
            cx.simulate_click(copy.center(), ev_gui::Modifiers::default());
            cx.update(|_, cx| {
                assert_eq!(
                    cx.read_from_clipboard().and_then(|item| item.text()),
                    Some(text.into())
                );
            });
        }
        let bounds = cx.debug_bounds("copy-prompt").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("exact recorded instructions".into())
            );
        });
        let bounds = cx.debug_bounds("close-prompt").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        view.read_with(cx, |view, _| assert!(view.prompt_inspector.is_none()));
    }

    #[test]
    fn chunks_preserve_the_entire_prompt_without_breaking_unicode() {
        let text = format!("{}\n{}", "界".repeat(6000), "line\n".repeat(500));
        let split = chunks(&text);
        assert!(split.len() > 10);
        assert!(split.iter().all(|chunk| chunk.len() <= 4100));
        assert_eq!(split.iter().map(AsRef::as_ref).collect::<String>(), text);
    }

    #[test]
    fn legacy_sources_are_not_invented() {
        let text = sources_text(&[], "frozen old rules", &[]);
        assert!(text.contains("metadata was not recorded"));
        assert!(text.contains("frozen old rules"));
        assert!(text.contains("available, not necessarily read"));
    }
}
