//! Window-sized inspection of a chat drawing, independent of inline layout.
use super::{Block, Key, SessionView};
use crate::{diagram, theme};
use ev_gui::{
    AnyElement, Context, FocusHandle, KeyDownEvent, MouseButton, Window, anchored, deferred, div,
    point, prelude::*, px,
};

pub(super) struct Preview {
    block: Block,
    pub(super) focus: FocusHandle,
    restore: Option<FocusHandle>,
}

/// Look only within the clicked message, including nested lists and quotes.
fn find(blocks: &[Block], hash: u64) -> Option<Block> {
    blocks.iter().find_map(|block| match block {
        Block::Diagram {
            hash: id,
            problem: None,
            ..
        }
        | Block::Svg { hash: id, .. }
            if *id == hash =>
        {
            Some(block.clone())
        }
        Block::List { items, .. } => items.iter().find_map(|blocks| find(blocks, hash)),
        Block::Quote(blocks) => find(blocks, hash),
        _ => None,
    })
}

impl SessionView {
    pub(super) fn open_diagram(
        &mut self,
        key: Key,
        hash: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let block = self
            .markdown
            .borrow()
            .get(&key)
            .and_then(|blocks| find(blocks, hash));
        let block = block.or_else(|| {
            (super::rows::stream_key(&self.transcript) == Some(key))
                .then(|| {
                    self.stream_markdown
                        .parts()
                        .into_iter()
                        .find_map(|blocks| find(blocks, hash))
                })
                .flatten()
        });
        let Some(block) = block else { return };
        self.cancel_dictation(cx);
        let preview = Preview {
            block,
            focus: cx.focus_handle(),
            restore: window.focused(cx),
        };
        preview.focus.focus(window);
        self.diagram_preview = Some(preview);
        cx.notify();
    }

    fn close_diagram(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(preview) = self.diagram_preview.take() {
            if self.files.visible
                || self.changing.open
                || self.draft.is_some()
                || self.prompt_inspector.is_some()
            {
                self.focus_box(window, cx);
            } else if let Some(focus) = preview.restore {
                focus.focus(window);
            } else {
                self.focus_box(window, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn diagram_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let preview = self.diagram_preview.as_ref()?;
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 32.).max(1.);
        let height = (f32::from(viewport.height) - 32.).max(1.);
        let body_width = (width - 32.).max(1.);
        let body_height = (height - 68.).max(1.);
        let (label, drawing) = match &preview.block {
            Block::Diagram { source, hash, .. } => {
                // the parsing cache may have evicted this entry as chat continued.
                let drawing = match diagram::check(source, *hash) {
                    Ok(()) => diagram::expanded(*hash, body_height).into_any_element(),
                    Err(reason) => div().child(reason).into_any_element(),
                };
                ("Mermaid diagram", drawing)
            }
            Block::Svg { source, hash, .. } => (
                "SVG diagram",
                crate::svg::expanded(source.clone(), *hash, body_width, body_height)
                    .into_any_element(),
            ),
            _ => return None,
        };
        let panel = div()
            .id("chat-diagram-panel")
            .debug_selector(|| "chat-diagram-panel".into())
            .w(px(width))
            .max_h(px(height))
            .overflow_hidden()
            .p_4()
            .rounded_lg()
            .bg(theme::panel())
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .mb_3()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(label)
                    .child(
                        crate::cards::clickable("diagram-close")
                            .debug_selector(|| "diagram-close".into())
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .hover(|style| style.bg(theme::hover()))
                            .child("Close · Esc")
                            .on_click(
                                cx.listener(|view, _, window, cx| view.close_diagram(window, cx)),
                            ),
                    ),
            )
            .child(div().w_full().flex().justify_center().child(drawing));
        let scrim = div()
            .id("chat-diagram-preview")
            .debug_selector(|| "chat-diagram-preview".into())
            .track_focus(&preview.focus)
            .w(viewport.width)
            .h(viewport.height)
            .flex()
            .items_center()
            .justify_center()
            .bg(ev_gui::black().opacity(0.72))
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" || event.keystroke.key == "space" {
                    view.close_diagram(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    view.close_diagram(window, cx);
                }),
            )
            .child(panel);
        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(scrim))
                .with_priority(10)
                .into_any_element(),
        )
    }
}
