//! The document owns its modal; switching documents drops it with the preview.
use super::FilePreview;
use crate::{diagram, theme};
use ev_gui::{
    AnyElement, Context, KeyDownEvent, MouseButton, Window, anchored, deferred, div, point,
    prelude::*, px,
};

impl FilePreview {
    fn dismiss_diagram(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.expanded = None;
        window.focus(&self.focus);
        cx.notify();
    }

    pub(super) fn modal(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let hash = self.expanded?;
        let size = window.viewport_size();
        let close = cx.listener(|preview, _: &ev_gui::MouseDownEvent, window, cx| {
            // the scrim's default mouse focus would undo the restored preview focus.
            window.prevent_default();
            cx.stop_propagation();
            preview.dismiss_diagram(window, cx);
        });
        let keys = cx.listener(|preview, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                preview.dismiss_diagram(window, cx);
                cx.stop_propagation();
            }
        });
        let panel = div()
            .id("expanded-diagram")
            .w(size.width - px(64.))
            .max_h(size.height - px(64.))
            .p_4()
            .rounded_lg()
            .bg(theme::panel())
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(diagram::expanded(hash, f32::from(size.height) - 96.));
        let scrim = div()
            .id("diagram-preview-modal")
            .track_focus(&self.modal_focus)
            .w(size.width)
            .h(size.height)
            .flex()
            .items_center()
            .justify_center()
            .bg(ev_gui::black().opacity(0.72))
            .on_key_down(keys)
            .on_mouse_down(MouseButton::Left, close)
            .child(panel);
        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(scrim))
                .with_priority(10)
                .into_any_element(),
        )
    }
}
