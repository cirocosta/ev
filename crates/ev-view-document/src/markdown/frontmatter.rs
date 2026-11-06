//! Document metadata, kept separate from the Markdown body and message parser.
use ev_gui::{
    AnyElement, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px,
};

use super::{Diagrams, selectable_text, selectable_text_exact};
use crate::{selection::Join, theme};

mod data;
pub use data::{Frontmatter, Value};

/// Only a closed envelope at byte zero (or after a BOM) is frontmatter.
pub fn split(source: &str) -> Option<(&str, &str)> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut lines = source.split_inclusive('\n');
    if lines.next()?.trim_end_matches(['\r', '\n', ' ', '\t']) != "---" {
        return None;
    }
    let start = source.find('\n')? + 1;
    let mut end = start;
    for line in lines {
        if matches!(
            line.trim_end_matches(['\r', '\n', ' ', '\t']),
            "---" | "..."
        ) {
            return Some((&source[start..end], &source[end + line.len()..]));
        }
        end += line.len();
    }
    None
}

pub fn parse(source: &str) -> Frontmatter {
    data::parse(source)
}

pub(super) fn render(metadata: &Frontmatter, diagrams: &Diagrams) -> AnyElement {
    let hash = super::code_hash(Some("frontmatter"), &metadata.source);
    let source = metadata.fields.is_err() || diagrams.sources.contains(&hash);
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .text_size(px(11.))
        .text_color(theme::muted())
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Frontmatter"))
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .font_family(theme::MONO)
                        .text_color(theme::faint())
                        .child("YAML"),
                )
                .children(
                    metadata
                        .fields
                        .is_ok()
                        .then(|| switch(hash, source, diagrams)),
                ),
        );
    // the prose column is capped even when the viewport is much wider.
    let width = diagrams
        .preview_width
        .unwrap_or(theme::MEASURE)
        .min(theme::MEASURE)
        - 32.;
    let body = if source {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(metadata.fields.as_ref().err().map(|reason| {
                div()
                    .text_size(px(11.))
                    .text_color(theme::muted())
                    .child(reason.clone())
            }))
            .child(
                div()
                    .font_family(theme::MONO)
                    .text_size(px(11.5))
                    .text_color(theme::code())
                    .child(selectable_text(&metadata.source, diagrams, Some("yaml"))),
            )
            .children(metadata.truncated.then(|| {
                div()
                    .text_size(px(11.))
                    .text_color(theme::muted())
                    .child("Source excerpt. Use Edit for the complete frontmatter.")
            }))
            .into_any_element()
    } else {
        fields(
            metadata.fields.as_deref().unwrap_or_default(),
            diagrams,
            width < 440.,
            0,
        )
    };
    div()
        .id("frontmatter")
        .debug_selector(|| "frontmatter".into())
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .text_size(px(13.))
        .line_height(ev_gui::relative(1.4))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::ground())
        .child(header)
        .child(body)
        .into_any_element()
}

fn switch(hash: u64, source: bool, diagrams: &Diagrams) -> impl IntoElement {
    let toggle = diagrams.toggle.clone();
    div()
        .id(ElementId::NamedInteger("frontmatter-source".into(), hash))
        .debug_selector(|| "frontmatter-source".into())
        .px_1p5()
        .py_0p5()
        .rounded_sm()
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
        .child(if source { "Properties" } else { "Source" })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            if let Some(toggle) = &toggle {
                toggle(hash, window, cx);
            }
        })
}

fn text(value: &str, diagrams: &Diagrams, join: Join) -> AnyElement {
    if let Some(selection) = &diagrams.selection
        && !selection.joining()
    {
        selection.join_next(join);
    }
    selectable_text_exact(ev_gui::SharedString::new(value), diagrams, None)
}

fn fields(
    fields: &[(String, Value)],
    diagrams: &Diagrams,
    stacked: bool,
    depth: usize,
) -> AnyElement {
    if fields.is_empty() {
        return div()
            .text_color(theme::muted())
            .child("No properties")
            .into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .children(fields.iter().enumerate().map(|(index, (key, value))| {
            div()
                .min_w_0()
                .flex()
                .gap_2()
                .when(stacked, Styled::flex_col)
                .when(index > 0, |row| {
                    row.mt_2().pt_2().border_t_1().border_color(theme::border())
                })
                .child(
                    div()
                        .min_w_0()
                        .when(!stacked, |key| key.w(px(140.)).flex_none())
                        .debug_selector(move || {
                            if depth == 0 {
                                format!("frontmatter-key-{index}")
                            } else {
                                format!("frontmatter-nested-key-{depth}-{index}")
                            }
                        })
                        .text_size(px(11.5))
                        .text_color(theme::muted())
                        .child(text(
                            &format!("{}{key}", "  ".repeat(depth)),
                            diagrams,
                            Join::LINE,
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(render_value(value, diagrams, depth)),
                )
        }))
        .into_any_element()
}

fn render_value(value: &Value, diagrams: &Diagrams, depth: usize) -> AnyElement {
    match value {
        Value::Mapping(map)
            if map
                .iter()
                .any(|(_, v)| matches!(v, Value::Mapping(_) | Value::Sequence(_))) =>
        {
            snippet(value, diagrams, depth + 1, false)
        }
        Value::Mapping(map) if !map.is_empty() => div()
            .pl_3()
            .border_l_1()
            .border_color(theme::border())
            .child(fields(map, diagrams, true, depth + 1))
            .into_any_element(),
        Value::Sequence(values) if !values.is_empty() => div()
            .flex()
            .flex_col()
            .gap_1()
            .children(values.iter().enumerate().map(|(index, value)| {
                if let Some(selection) = &diagrams.selection {
                    selection.join_next(Join::item(None, index == 0, depth));
                }
                div()
                    .flex()
                    .gap_2()
                    .child(div().text_color(theme::faint()).child("-"))
                    .child(div().flex_1().min_w_0().child(
                        if matches!(value, Value::Mapping(_) | Value::Sequence(_)) {
                            snippet(value, diagrams, depth + 1, true)
                        } else {
                            render_value(value, diagrams, depth + 1)
                        },
                    ))
                    .id(("frontmatter-item", index))
            }))
            .into_any_element(),
        _ => scalar(value, diagrams),
    }
}

fn snippet(value: &Value, diagrams: &Diagrams, depth: usize, item: bool) -> AnyElement {
    div()
        .min_w_0()
        .font_family(theme::MONO)
        .text_size(px(11.5))
        .text_color(theme::muted())
        .child(text(
            &data::snippet(value, depth, item),
            diagrams,
            Join::LINE,
        ))
        .into_any_element()
}

fn scalar(value: &Value, diagrams: &Diagrams) -> AnyElement {
    let (shown, typed) = scalar_text(value);
    div()
        .min_w_0()
        .when(typed, |value| {
            value
                .font_family(theme::MONO)
                .text_size(px(11.5))
                .text_color(theme::muted())
        })
        .child(text(shown, diagrams, Join::CELL))
        .into_any_element()
}

fn scalar_text(value: &Value) -> (&str, bool) {
    match value {
        Value::String(value) if value.is_empty() => ("\"\"", true),
        Value::String(value) => (value.as_str(), false),
        Value::Number(value) => (value.as_str(), true),
        Value::Bool(true) => ("true", true),
        Value::Bool(false) => ("false", true),
        Value::Null => ("null", true),
        Value::Sequence(_) => ("[]", true),
        Value::Mapping(_) => ("{}", true),
    }
}

/// Display leaves in the same order and transformations as the metadata renderer.
pub(crate) fn texts(
    metadata: &Frontmatter,
    sources: &std::collections::HashSet<u64>,
    out: &mut Vec<(ev_gui::SharedString, Join)>,
    pending: &mut Option<Join>,
) {
    fn push(
        out: &mut Vec<(ev_gui::SharedString, Join)>,
        pending: &mut Option<Join>,
        text: String,
        join: Join,
    ) {
        out.push((text.into(), pending.take().unwrap_or(join)));
    }
    fn fields(
        fields: &[(String, Value)],
        depth: usize,
        out: &mut Vec<(ev_gui::SharedString, Join)>,
        pending: &mut Option<Join>,
    ) {
        for (key, val) in fields {
            push(
                out,
                pending,
                format!("{}{key}", "  ".repeat(depth)),
                Join::LINE,
            );
            value(val, depth, out, pending);
        }
    }
    fn value(
        val: &Value,
        depth: usize,
        out: &mut Vec<(ev_gui::SharedString, Join)>,
        pending: &mut Option<Join>,
    ) {
        match val {
            Value::Mapping(map)
                if map
                    .iter()
                    .any(|(_, v)| matches!(v, Value::Mapping(_) | Value::Sequence(_))) =>
            {
                push(
                    out,
                    pending,
                    data::snippet(val, depth + 1, false),
                    Join::LINE,
                );
            }
            Value::Mapping(map) if !map.is_empty() => fields(map, depth + 1, out, pending),
            Value::Sequence(values) if !values.is_empty() => {
                for (index, val) in values.iter().enumerate() {
                    *pending = Some(Join::item(None, index == 0, depth));
                    if matches!(val, Value::Mapping(_) | Value::Sequence(_)) {
                        push(
                            out,
                            pending,
                            data::snippet(val, depth + 1, true),
                            Join::LINE,
                        );
                    } else {
                        value(val, depth + 1, out, pending);
                    }
                }
            }
            _ => push(out, pending, scalar_text(val).0.into(), Join::CELL),
        }
    }
    let hash = super::code_hash(Some("frontmatter"), &metadata.source);
    if metadata.fields.is_err() || sources.contains(&hash) {
        push(out, pending, metadata.source.trim_end().into(), Join::BLOCK);
    } else {
        fields(
            metadata.fields.as_deref().unwrap_or_default(),
            0,
            out,
            pending,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn closed_envelopes_only_at_document_start() {
        for source in [
            "---\na: b\n---\n# Body",
            "\u{feff}---\r\na: b\r\n...\r\n# Body",
            "--- \n\n---\t\n# Body",
        ] {
            let (_, body) = split(source).expect("closed metadata");
            assert_eq!(body, "# Body");
        }
        for source in [
            "---",
            "---\na: b",
            "\n---\na: b\n---",
            "text\n---\na: b\n---",
            "```yaml\n---\na: b\n---\n```",
            " ---\na: b\n---",
        ] {
            assert!(split(source).is_none(), "{source}");
        }
        assert_eq!(split("---\na: b\n---"), Some(("a: b\n", "")));
    }
}
