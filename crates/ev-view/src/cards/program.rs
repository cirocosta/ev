//! Programs have one compact return line and one replaceable inspection body.

use super::*;
use crate::tools::Program;

pub(super) fn card(
    row: usize,
    key: Key,
    tool: &ToolCallItem,
    program: &Program,
    (status, shown, source): (&Status, &Shown, bool),
    view: &Entity<SessionView>,
) -> AnyElement {
    div()
        .id(hashed("selection-item", key))
        .min_w_0()
        .child(header(key, tool, program, (status, shown.expanded), view))
        .when(shown.expanded, |card| {
            card.child(border::single(body(
                row,
                key,
                tool,
                program,
                (shown.full, source),
                view,
            )))
        })
        .into_any_element()
}

fn header(
    key: Key,
    tool: &ToolCallItem,
    program: &Program,
    (status, expanded): (&Status, bool),
    view: &Entity<SessionView>,
) -> Stateful<Div> {
    let toggle = view.clone();
    let color = if matches!(status, Status::Failed(_)) {
        theme::danger()
    } else {
        theme::muted()
    };
    let inline = if tool.result.is_none() {
        "running"
    } else if program.inline.is_empty() {
        "\"\""
    } else {
        &program.inline
    };
    let line = call_line(hashed("program", key))
        .debug_selector(move || format!("activity-tool-{}-{}", key.entry, key.item))
        .min_w_0()
        .on_click(move |_, _, cx| toggle.update(cx, |v, cx| v.toggle(key, cx)))
        .child(chevron(expanded))
        .child(mark(status, tool_icon(&tool.call.name)))
        .child(div().flex_none().child("program"))
        .child(
            control(key, "program-open-source", view, true)
                .mx_1()
                .font_family(theme::MONO)
                .tooltip(|_, cx| cx.new(|_| Tip("Inspect program source")).into())
                .child("(…)"),
        )
        .child(div().mr_2().text_color(theme::faint()).child("→"))
        .child(
            div()
                .id("program-inline-value")
                .debug_selector(|| "program-inline-value".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(theme::MONO)
                .text_xs()
                .text_color(color)
                .child(inline.to_string()),
        );
    tool_status(
        line.children(timing(tools::timing::completed(tool.result.as_ref()))),
        status,
    )
}

fn body(
    row: usize,
    key: Key,
    tool: &ToolCallItem,
    program: &Program,
    (full, source): (bool, bool),
    view: &Entity<SessionView>,
) -> Div {
    let source_text = if !full && program.structural {
        &program.source_preview
    } else {
        &program.source
    };
    let text = if source { source_text } else { &program.value };
    let sections = vec![output::Section {
        id: if source {
            "program-source"
        } else {
            "program-value"
        },
        text: cap(text).into(),
        color: theme::code(),
    }];
    let more = view.clone();
    let footer = output_footer(row, full, move |_, cx| {
        more.update(cx, |v, cx| v.toggle_full(key, cx));
    });
    div()
        .debug_selector(move || {
            if source {
                "program-source-body".into()
            } else {
                "program-value-body".into()
            }
        })
        .ml(px(DISCLOSURE_WIDTH + MARK_WIDTH))
        .pl_3()
        .border_l_1()
        .border_color(theme::border())
        .min_w_0()
        .text_xs()
        .font_family(theme::MONO)
        .line_height(relative(1.5))
        .child(controls(key, tool, program, (full, source), view))
        .when(source && !program.structural, |body| {
            body.child(
                div()
                    .font_family(theme::SANS)
                    .text_color(theme::faint())
                    .child("Structural preview unavailable; showing original source."),
            )
        })
        .child(output::preview(sections, footer, full).quiet())
}

fn controls(
    key: Key,
    tool: &ToolCallItem,
    program: &Program,
    (full, source): (bool, bool),
    view: &Entity<SessionView>,
) -> Div {
    let copy = if source {
        program.source.clone()
    } else {
        tool.result
            .as_ref()
            .map(|r| r.text.clone())
            .unwrap_or_default()
    };
    let copy_key = copy.clone();
    let mut controls = div()
        .min_h(px(24.))
        .flex_wrap()
        .flex()
        .items_center()
        .gap_2()
        .text_xs()
        .font_family(theme::SANS)
        .child(
            control(key, "program-source-mode", view, true)
                .text_color(if source {
                    theme::text()
                } else {
                    theme::faint()
                })
                .child("Source"),
        )
        .child(
            control(key, "program-value-mode", view, false)
                .text_color(if source {
                    theme::faint()
                } else {
                    theme::text()
                })
                .child("Value"),
        );
    if source && (program.folded || !program.structural) {
        controls = controls.child(FullSource {
            key,
            full,
            view: view.clone(),
        });
    }
    controls.child(div().flex_1()).child(
        action(hashed("program-copy", key), "program-copy")
            .on_key_down(move |event, _, cx| {
                if activation(&event.keystroke.key) {
                    cx.stop_propagation();
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_key.clone()));
                }
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
            })
            .child(if source { "Copy source" } else { "Copy value" }),
    )
}

#[derive(IntoElement)]
struct FullSource {
    key: Key,
    full: bool,
    view: Entity<SessionView>,
}

impl gpui::RenderOnce for FullSource {
    fn render(self, _: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let Self { key, full, view } = self;
        // list rows are replaced when their height changes; focus belongs to the call.
        let focus = view.update(cx, |v, cx| v.raw_output_focus(key, cx));
        let keyboard = view.clone();
        action(hashed("program-full-source", key), "program-full-source")
            .track_focus(&focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.focus(&focus);
            })
            .on_key_down(move |event, _, cx| {
                if activation(&event.keystroke.key) {
                    cx.stop_propagation();
                    keyboard.update(cx, |v, cx| v.toggle_full(key, cx));
                }
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                view.update(cx, |v, cx| v.toggle_full(key, cx));
            })
            .child(if full { "Fold source" } else { "Full source" })
    }
}

fn activation(key: &str) -> bool {
    matches!(key, "enter" | "space")
}

fn action(id: ElementId, selector: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .px_1()
        .rounded_sm()
        .hover(|button| button.bg(theme::hover()))
        .debug_selector(move || selector.into())
        .flex_none()
        .text_xs()
        .text_color(theme::faint())
        .focusable()
        .tab_index(0)
        .focus(|d| d.bg(theme::selected()))
        .on_key_down(|event, window, cx| {
            if event.keystroke.key == "tab" {
                cx.stop_propagation();
                if event.keystroke.modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
            }
        })
        .capture_key_up(|event, window, cx| {
            if activation(&event.keystroke.key) {
                window.prevent_default();
                cx.stop_propagation();
            }
        })
}

fn control(key: Key, id: &'static str, view: &Entity<SessionView>, source: bool) -> Stateful<Div> {
    let click = view.clone();
    let keyboard = view.clone();
    action(hashed(id, key), id)
        .when(id == "program-open-source", |button| {
            button.debug_selector(move || format!("program-open-source-{}-{}", key.entry, key.item))
        })
        .on_key_down(move |event, _, cx| {
            if activation(&event.keystroke.key) {
                cx.stop_propagation();
                keyboard.update(cx, |v, cx| v.inspect_program(key, source, cx));
            }
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            click.update(cx, |v, cx| v.inspect_program(key, source, cx));
        })
}
