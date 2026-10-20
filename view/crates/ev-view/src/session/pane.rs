//! Parts of the session view drawn as views of their own: the bar, the
//! transcript and the inspector. Each draws again only when the session
//! view notifies, so a frame that changes only the rest, such as a key
//! typed in the box or a frame of the sidebar's dots, reuses them as
//! they were drawn.

use gpui::{
    AnyElement, AnyView, App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render,
    StyleRefinement, Styled, Subscription, WeakEntity, Window, div, px, relative,
};

use super::SessionView;

type Draw = fn(
    &mut SessionView,
    &Entity<SessionView>,
    &mut Window,
    &mut Context<SessionView>,
) -> AnyElement;

pub(super) struct Pane {
    session: WeakEntity<SessionView>,
    draw: Draw,
    #[cfg(test)]
    renders: usize,
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let draw = self.draw;
        match self.session.upgrade() {
            Some(session) => {
                let entity = session.clone();
                session.update(cx, |view, cx| draw(view, &entity, window, cx))
            }
            None => div().into_any_element(),
        }
    }
}

/// The panes of a session view, and what keeps them in step with it.
pub(super) struct Panes {
    bar: Entity<Pane>,
    transcript: Entity<Pane>,
    inspector: Entity<Pane>,
    _notify: Subscription,
}

impl Panes {
    pub(super) fn new(cx: &mut Context<SessionView>) -> Self {
        let session = cx.weak_entity();
        let mut pane = |draw: Draw| {
            let session = session.clone();
            cx.new(|_| Pane {
                session,
                draw,
                #[cfg(test)]
                renders: 0,
            })
        };
        let bar = pane(|view, _, window, cx| {
            let width = f32::from(window.viewport_size().width);
            view.bar(view.title(), width, cx)
                .w_full()
                .into_any_element()
        });
        let transcript = pane(|view, entity, _, _| {
            // a cached view's root lays out as a block: fill it, and let
            // the list fill the column.
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(view.transcript_list(entity))
                .into_any_element()
        });
        let inspector = pane(|view, entity, _, cx| {
            view.inspector(entity, cx)
                .unwrap_or_else(|| div().into_any_element())
        });
        let notify = cx.observe_self(|view, cx| {
            let panes = &view.panes;
            for pane in [&panes.bar, &panes.transcript, &panes.inspector] {
                pane.update(cx, |_, cx| cx.notify());
            }
        });
        Self {
            bar,
            transcript,
            inspector,
            _notify: notify,
        }
    }

    /// Draws the transcript again, and neither the bar nor the
    /// inspector, for a change only the transcript shows.
    pub(super) fn redraw_transcript(&self, cx: &mut App) {
        self.transcript.update(cx, |_, cx| cx.notify());
    }

    /// Draws the bar and the inspector again, and not the transcript,
    /// for a change only they show.
    pub(super) fn redraw_chrome(&self, cx: &mut App) {
        for pane in [&self.bar, &self.inspector] {
            pane.update(cx, |_, cx| cx.notify());
        }
    }

    /// The bar, as high as it always is.
    pub(super) fn bar(&self) -> AnyElement {
        let mut style = fill(None);
        style.size.height = Some(px(crate::theme::BAR).into());
        style.flex_shrink = Some(0.);
        AnyView::from(self.bar.clone())
            .cached(style)
            .into_any_element()
    }

    /// The transcript, at the size the column gives it.
    pub(super) fn transcript(&self) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .child(AnyView::from(self.transcript.clone()).cached(fill(None)))
            .into_any_element()
    }

    /// The inspector, `width` wide, unless it is hidden.
    pub(super) fn inspector(&self, width: f32) -> Option<AnyElement> {
        (width > 0.).then(|| {
            let mut style = fill(Some(width));
            style.flex_shrink = Some(0.);
            AnyView::from(self.inspector.clone())
                .cached(style)
                .into_any_element()
        })
    }
}

/// The style of a cached pane: the full height, and `width` or the full
/// width.
fn fill(width: Option<f32>) -> StyleRefinement {
    let mut style = StyleRefinement::default();
    style.size.width = Some(width.map_or_else(|| relative(1.).into(), |w| px(w).into()));
    style.size.height = Some(relative(1.).into());
    style
}

#[cfg(test)]
mod tests {
    use gpui::{EntityInputHandler as _, TestAppContext, VisualTestContext};

    use super::*;

    fn session(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
        let events: Vec<ev_protocol::Event> = [
            serde_json::json!({"type": "session", "session": {"id": "s", "cwd": "/w",
                "settings": {"model": "m", "permissions": "full-access"}}}),
            serde_json::json!({"type": "input", "input": {"id": "i", "text": "Hi", "mode": "queue"}}),
            serde_json::json!({"type": "turn.start", "turn_start": {"id": "t"}}),
            serde_json::json!({"type": "message", "message": {"role": "user", "text": "Hi", "input": "i"}}),
            serde_json::json!({"type": "message", "message": {"role": "assistant", "text": "Hello."}}),
            serde_json::json!({"type": "turn.end", "turn_end": {"id": "t", "status": "done"}}),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, mut v)| {
            v["seq"] = (i as u64 + 1).into();
            v["time"] = "2026-10-19T00:00:00Z".into();
            serde_json::from_value(v).unwrap()
        })
        .collect();
        cx.add_window_view(move |_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            let client = ev_client::Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "ev-view-test",
            );
            let mut view = SessionView::with_feed(
                "test".into(),
                "test".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            let batch = events
                .into_iter()
                .map(|e| crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(e))))
                .collect();
            view.apply(batch, cx);
            view
        })
    }

    fn renders(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> [usize; 3] {
        view.read_with(cx, |view, cx| {
            let p = &view.panes;
            [&p.bar, &p.transcript, &p.inspector].map(|pane| pane.read(cx).renders)
        })
    }

    /// A key typed in the box draws the box again, and reuses the bar,
    /// the transcript and the inspector as they were drawn.
    #[gpui::test]
    fn a_key_typed_draws_no_pane_again(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.run_until_parked();
        let drawn = renders(&view, cx);
        assert!(drawn.iter().all(|&n| n > 0), "{drawn:?}");
        let editor = view.read_with(cx, |view, _| view.editor.clone());
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.replace_text_in_range(None, "x", window, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(editor.read_with(cx, |e, _| e.text().to_string()), "x");
        assert_eq!(renders(&view, cx), drawn, "a key redrew a pane");
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let again = renders(&view, cx);
        assert!(
            again.iter().zip(drawn).all(|(&a, d)| a > d),
            "a notify of the session view redraws every pane: {again:?} after {drawn:?}"
        );
    }

    /// Text frames of a streaming answer draw the transcript again, and
    /// reuse the bar and the inspector.
    #[gpui::test]
    fn streamed_text_draws_only_the_transcript(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let start: ev_protocol::Event = serde_json::from_value(serde_json::json!({
            "seq": 7, "time": "2026-10-19T00:00:01Z", "type": "turn.start",
            "turn_start": {"id": "t2"}}))
        .unwrap();
        view.update(cx, |view, cx| view.apply(vec![followed(start)], cx));
        cx.run_until_parked();
        let drawn = renders(&view, cx);
        let text: ev_protocol::Event = serde_json::from_value(serde_json::json!({
            "time": "2026-10-19T00:00:02Z", "type": "text",
            "text": {"turn": "t2", "offset": 0, "delta": "Streaming"}}))
        .unwrap();
        view.update(cx, |view, cx| view.apply(vec![followed(text)], cx));
        cx.run_until_parked();
        let [bar, transcript, inspector] = renders(&view, cx);
        assert_eq!(
            [bar, inspector],
            [drawn[0], drawn[2]],
            "text redrew the bar or inspector"
        );
        assert!(transcript > drawn[1], "text did not redraw the transcript");
    }

    fn followed(e: ev_protocol::Event) -> crate::feed::Followed {
        crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(e)))
    }
}
