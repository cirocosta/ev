//! Shared conversation shells. Rich document and tool bodies belong to callers.
use crate::{
    border,
    controls::clickable,
    icons::{self, Icon},
    theme,
};
use gpui::{
    AnyElement, App, ClipboardItem, Div, ElementId, IntoElement, ParentElement, Stateful, Styled,
    Svg, div, prelude::*, px, relative,
};
pub mod projection;
pub mod summary;
/// The leading disclosure slot shared by activity rows and their content.
pub const DISCLOSURE_WIDTH: f32 = 14.;

/// A disclosure mark: open or closed.
pub fn chevron(open: bool) -> Svg {
    // a 14 px column: the icon and its margin, without a wrapper's node.
    icons::icon(Icon::chevron(open), 12., theme::faint())
        .mr(px(2.))
        .debug_selector(|| "activity-disclosure".into())
}

/// A small text button that copies `text`; it shows while the pointer is
/// over its message or over the button itself, which may sit outside the
/// message. Faded out rather than hidden: a hidden element takes no clicks.
pub fn copy_button(id: ElementId, text: &str) -> Stateful<Div> {
    let text = text.to_string();
    div()
        .id(id)
        .p_1()
        .rounded_md()
        .cursor_pointer()
        .opacity(0.)
        .group_hover("message", |b| b.opacity(1.))
        .hover(|b| b.opacity(1.).bg(theme::hover()))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        .child(icons::icon(Icon::Copy, 13., theme::faint()))
}

/// The reader's message fill; inline content and attachments stay with the caller.
pub fn user_bubble() -> Div {
    div()
        .max_w(relative(0.9))
        .px_3p5()
        .py_2p5()
        .rounded(px(8.))
        .text_size(px(theme::SMALL))
        .bg(theme::bubble())
}
/// An assistant message: its Markdown, drawn by the caller, and copy and
/// fork controls above it.
pub fn assistant(
    row: usize,
    text: &str,
    markdown: AnyElement,
    interrupted: bool,
    fork: Option<AnyElement>,
) -> AnyElement {
    let mut message = div().group("message").relative().child(markdown);
    if interrupted {
        message = message.child(
            div()
                .mt_2()
                .text_xs()
                .text_color(theme::faint())
                .child("Interrupted"),
        );
    }
    message
        .child(
            div()
                .absolute()
                .top(px(-22.))
                .right_0()
                .when(fork.is_some(), gpui::Styled::flex)
                .children(fork)
                .child(copy_button(
                    ElementId::NamedInteger("copy".into(), row as u64),
                    text,
                )),
        )
        .into_any_element()
}

/// The width of the column that holds a call's mark, and where its rule
/// hangs from.
pub const MARK_WIDTH: f32 = 20.;
pub const MARK_CENTER: f32 = 6.;

/// A call's line: its mark, what it did, and the disclosure, with how it
/// ended at the right when that is worth saying.
pub fn call_line(id: ElementId) -> Stateful<Div> {
    clickable(id)
        .flex()
        .items_center()
        .h(px(24.))
        .px_1()
        .mx(px(-4.))
        .rounded_md()
        .text_size(px(theme::ACTIVITY_TEXT))
        .hover(|line| line.bg(theme::hover()))
}

/// The quiet rail for a top-level activity row; reading width stays with the app.
pub fn activity_gutter(column: Div, top: f32) -> Div {
    column
        .debug_selector(|| "activity-gutter".into())
        .mt(px(top))
        .border_l_1()
        .border_color(theme::border())
        .pl(px(19.))
}

/// A row under a call, hung from a thin rule under its mark.
pub fn hang(body: impl IntoElement) -> AnyElement {
    border::single(
        div()
            .debug_selector(|| "test-content".into())
            .ml(px(DISCLOSURE_WIDTH + MARK_CENTER))
            .pl(px(MARK_WIDTH - MARK_CENTER - 1.))
            .border_l_1()
            .border_color(theme::border())
            .child(body),
    )
    .into_any_element()
}

fn thinking_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{}s", ms / 1000)
    }
}

#[test]
fn thinking_duration_boundaries() {
    for (ms, expected) in [
        (0, "0ms"),
        (35, "35ms"),
        (999, "999ms"),
        (1000, "1s"),
        (1999, "1s"),
    ] {
        assert_eq!(thinking_duration(ms), expected);
    }
}

/// Captured provider thinking; only the caller can supply the captured text.
#[expect(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "independent capture and disclosure flags mirror the projected thinking row"
)]
pub fn thinking(
    row: usize,
    duration_ms: Option<u64>,
    ended: bool,
    truncated: bool,
    interrupted: bool,
    open: bool,
    content: impl FnOnce() -> AnyElement,
    on_toggle: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    let label = if interrupted {
        "Thought (interrupted)".to_owned()
    } else if !ended {
        "Thinking...".to_owned()
    } else if let Some(ms) = duration_ms {
        format!("Thought for {}", thinking_duration(ms))
    } else {
        "Thought".to_owned()
    };
    let line = call_line(ElementId::NamedInteger("thinking".into(), row as u64))
        .debug_selector(|| "thinking-toggle".into())
        .on_click(move |_, _, cx| on_toggle(cx))
        .child(chevron(open))
        .child(activity_mark(false, false, Icon::CircleDot))
        .child(
            div()
                .debug_selector(|| "activity-title".into())
                .text_color(theme::muted())
                .child(label),
        )
        .when(truncated, |line| {
            line.child(
                div()
                    .text_color(theme::muted())
                    .child("(capture limit reached)"),
            )
        });
    let mut body = div().flex().flex_col().child(line);
    if open {
        body = body.child(border::single(
            div()
                .debug_selector(|| "thinking-text".into())
                .ml(px(DISCLOSURE_WIDTH + MARK_WIDTH))
                .pl_3()
                .border_l_1()
                .border_color(theme::border())
                .text_size(px(theme::SMALL))
                .text_color(theme::muted())
                .child(content()),
        ));
    }
    body.into_any_element()
}

#[cfg(feature = "test-support")]
thread_local! {
    static RENDERED_MARKS: std::cell::RefCell<Option<Vec<(Icon,Icon,gpui::Hsla)>>> = const { std::cell::RefCell::new(None) };
}
#[cfg(feature = "test-support")]
pub fn capture_rendered_marks() {
    RENDERED_MARKS.with(|marks| *marks.borrow_mut() = Some(Vec::new()));
}
#[cfg(feature = "test-support")]
pub fn take_rendered_marks() -> Vec<(Icon, Icon, gpui::Hsla)> {
    RENDERED_MARKS.with(|marks| marks.borrow_mut().take().unwrap_or_default())
}

/// Status mark shared by group and thought headers.
pub fn activity_mark(running: bool, failed: bool, icon: Icon) -> Svg {
    #[cfg(feature = "test-support")]
    let requested = icon;
    let (icon, color) = if running {
        (Icon::Loader, theme::accent())
    } else if failed {
        (icon, theme::danger())
    } else {
        (icon, theme::faint())
    };
    #[cfg(feature = "test-support")]
    RENDERED_MARKS.with(|marks| {
        if let Some(marks) = marks.borrow_mut().as_mut() {
            marks.push((requested, icon, color.into()));
        }
    });
    icons::icon(icon, 14., color).mr(px(MARK_WIDTH - 14.))
}

/// Prepared slots keep Markdown, timing, and rich metadata out of the UI crate.
pub struct GroupSlots {
    pub mark: AnyElement,
    pub preview: AnyElement,
    pub preview_metadata: Vec<AnyElement>,
    pub metadata: Vec<AnyElement>,
}
#[allow(clippy::too_many_arguments)]
pub fn group_header(
    id: ElementId,
    activity: bool,
    open: bool,
    label: String,
    thinking: Option<usize>,
    failed: usize,
    slots: GroupSlots,
    on_toggle: impl Fn(&mut App) + 'static,
) -> AnyElement {
    call_line(id)
        .debug_selector(move || {
            if activity {
                "activity-group-toggle"
            } else {
                "run-group-toggle"
            }
            .into()
        })
        .on_click(move |_, _, cx| on_toggle(cx))
        .child(chevron(open))
        .child(slots.mark)
        .child(
            div()
                .flex_none()
                .text_color(theme::muted())
                .debug_selector(|| "activity-title".into())
                .child(label),
        )
        .when_some(thinking.filter(|n| *n > 0), |line, n| {
            line.child(
                div()
                    .ml_2()
                    .text_color(theme::faint())
                    .text_xs()
                    .debug_selector(|| "activity-thinking-count".into())
                    .child(projection::plural(n, "thought", "thoughts")),
            )
        })
        .child(slots.preview)
        .children(slots.preview_metadata)
        .when(failed > 0, |line| {
            line.child(
                div()
                    .ml_2()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::danger())
                    .child(format!(
                        "{} failed",
                        projection::plural(failed, "call", "calls")
                    )),
            )
        })
        .children(slots.metadata)
        .into_any_element()
}
/// The icon of a tool: a terminal for commands, a file for reads and
/// edits, and so on.
pub fn tool_icon(name: &str) -> Icon {
    match name {
        "shell" | "experiment" => Icon::Terminal,
        "read_file" => Icon::FileText,
        "write_file" | "edit_file" => Icon::FilePen,
        "glob_files" => Icon::Folder,
        "grep_files" | "mcp_search" => Icon::Search,
        "subagent" => Icon::Users,
        "machines" => Icon::Server,
        "memory" | "skill" => Icon::Bookmark,
        "browser" => Icon::Globe,
        other if other == "mcp_select_tool" || other.starts_with("mcp__") => Icon::Plug,
        _ => Icon::CircleCheck,
    }
}
