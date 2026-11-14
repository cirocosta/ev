//! Parts of the session view drawn as views of their own: the bar, the
//! transcript, the file, the inspector and the box. Each draws again only when the
//! session view notifies, so a frame that changes only the rest, such as
//! a key typed in the box, reuses them as they were drawn.

use std::cell::Cell;
use std::rc::Rc;

use ev_gui::{
    AnyElement, AnyView, App, AppContext as _, Bounds, Context, Element, ElementId, Entity,
    GlobalElementId, InteractiveElement, IntoElement, LayoutId, ParentElement, Pixels, Render,
    Size, StatefulInteractiveElement, StyleRefinement, Styled, Subscription, WeakEntity, Window,
    div, prelude::FluentBuilder, px, relative,
};

use super::SessionView;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Focus {
    None,
    Session,
    File,
    Changes,
}

pub(super) struct Presentation {
    pub managed: bool,
    pub external: bool,
    pub focus: Focus,
}

type Draw = fn(
    &mut SessionView,
    &Entity<SessionView>,
    &mut Window,
    &mut Context<SessionView>,
) -> AnyElement;

pub(super) struct Pane {
    session: WeakEntity<SessionView>,
    draw: Draw,
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

impl SessionView {
    pub(crate) fn workbench_mode(&mut self, focused: bool, cx: &mut Context<Self>) {
        self.presentation.managed = true;
        self.surface_mode(true, focused, cx);
    }

    pub(crate) fn surface_mode(&mut self, external: bool, focused: bool, cx: &mut Context<Self>) {
        let focus = if focused {
            Focus::Session
        } else if self.presentation.focus == Focus::Session {
            Focus::None
        } else {
            self.presentation.focus
        };
        if self.presentation.external != external || self.presentation.focus != focus {
            if self.presentation.external != external {
                self.surface.set(None);
            }
            self.presentation.external = external;
            self.presentation.focus = focus;
            cx.notify();
        }
    }

    pub(crate) fn file_surface(&self) -> AnyElement {
        self.panes.file()
    }

    pub(crate) fn set_file_focused(&mut self, focused: bool, cx: &mut Context<Self>) {
        let focus = if focused {
            Focus::File
        } else if self.presentation.focus == Focus::File {
            Focus::None
        } else {
            self.presentation.focus
        };
        if self.presentation.focus != focus {
            self.presentation.focus = focus;
            self.files.focus = focused;
            cx.notify();
        }
    }

    /// The workbench focused this session's Changes tab, or another.
    pub(crate) fn set_changes_focused(&mut self, focused: bool, cx: &mut Context<Self>) {
        let focus = if focused {
            Focus::Changes
        } else if self.presentation.focus == Focus::Changes {
            Focus::None
        } else {
            self.presentation.focus
        };
        if self.presentation.focus != focus {
            self.presentation.focus = focus;
            cx.notify();
        }
    }

    pub(crate) fn file_focused(&self) -> bool {
        self.files.visible && (!self.presentation.managed || self.presentation.focus == Focus::File)
    }

    pub(crate) fn workbench_inspector(&self, cx: &App) -> Option<AnyElement> {
        self.panes
            .inspector(crate::layout::Panes::inspector_width(cx))
    }

    /// The size this surface last measured, or else the window's.
    pub(super) fn surface_size(&self, window: &Window) -> Size<Pixels> {
        self.surface.get().unwrap_or(window.viewport_size())
    }

    pub(crate) fn measured_surface(
        &self,
        child: AnyElement,
        session: WeakEntity<SessionView>,
    ) -> AnyElement {
        // measured geometry belongs to this surface, not to the window.
        let surface = self.surface.clone();
        ev_view_ui::controls::on_prepaint(child, move |bounds, _, cx| {
            if surface.replace(Some(bounds.size)) != Some(bounds.size) {
                let session = session.clone();
                cx.defer(move |cx| {
                    let _ = session.update(cx, |_, cx| cx.notify());
                });
            }
        })
        .into_any_element()
    }

    pub(crate) fn set_tab_strip(&mut self, strip: Option<AnyView>, cx: &mut Context<Self>) {
        if self.tab_strip != strip {
            self.tab_strip = strip;
            cx.notify();
        }
    }
}

/// the root's navigation view, below the session's window bar.
pub(super) fn tab_strip(view: &AnyView) -> AnyElement {
    let mut style = StyleRefinement::default();
    style.size.width = Some(relative(1.).into());
    style.min_size.width = Some(px(0.).into());
    style.size.height = Some(px(crate::theme::TABS).into());
    style.flex_shrink = Some(0.);
    view.clone().cached(style).into_any_element()
}

/// The panes of a session view, and what keeps them in step with it.
pub(super) struct Panes {
    bar: Entity<Pane>,
    transcript: Entity<Pane>,
    file: Entity<Pane>,
    inspector: Entity<Pane>,
    composer: Entity<Pane>,
    size: Rc<BoxSize>,
    _notify: Subscription,
}

/// What the box needs to be drawn as a cached view: a cached view takes
/// a fixed height, and the box grows with its text.
#[derive(Default)]
struct BoxSize {
    /// The box's height when last drawn.
    height: Cell<Option<Pixels>>,
    /// Whether the box may have changed since: then it draws in place,
    /// at the height its content takes.
    stale: Cell<bool>,
    /// The height it is cached at this frame, if it is.
    slot: Cell<Option<Pixels>>,
    /// The available width and surface and viewport heights constrain the dock and draft.
    widths: Cell<[Pixels; 5]>,
}

fn draw_transcript(
    view: &mut SessionView,
    entity: &Entity<SessionView>,
    _: &mut Window,
    cx: &mut Context<SessionView>,
) -> AnyElement {
    view.open_transcript(cx);
    view.settle_latest_jump(cx);
    // a cached view's root lays out as a block: fill it, and let
    // the list fill the column.
    let (moved, left, keys) = (entity.clone(), entity.clone(), entity.clone());
    let pause = entity.clone();
    let wheel = entity.clone();
    div()
        .id("transcript-pane")
        .debug_selector(|| "transcript-viewport".into())
        .relative()
        .capture_scroll_wheel(move |event, _, cx| {
            let delta = event.delta.pixel_delta(px(20.));
            if delta.x == px(0.) && delta.y == px(0.) {
                return;
            }
            // observe intent before nested scrolling or an unmeasured list
            // can consume the wheel.
            wheel.update(cx, SessionView::reader_acted);
        })
        .on_mouse_down(ev_gui::MouseButton::Left, move |_, _, cx| {
            pause.update(cx, |view, cx| {
                view.list.cancel_scroll_anchor();
                view.reader_acted(cx);
            });
        })
        .track_focus(&view.feed_focus)
        .on_key_down(move |event, window, cx| {
            keys.update(cx, |view, cx| view.search_key(event, window, cx));
        })
        .size_full()
        .flex()
        .flex_col()
        .on_mouse_move(move |e, _, cx| {
            moved.update(cx, |v, cx| v.point_fork(Some(e.position.y), cx));
        })
        .on_hover(move |hovered, _, cx| {
            if !hovered {
                left.update(cx, |v, cx| v.point_fork(None, cx));
            }
        })
        .child(crate::markdown::column::Probe {
            child: view.transcript_list(entity, cx).into_any_element(),
            width: view.list_width.clone(),
            shift: Some((view.list.clone(), view.shift.clone())),
        })
        .when(
            !view.at_tail.get() && !view.rows.is_empty() && view.feed_search.is_none(),
            |pane| pane.child(latest_control(entity)),
        )
        .into_any_element()
}

fn latest_control(entity: &Entity<SessionView>) -> AnyElement {
    let latest = entity.clone();
    div()
        .absolute()
        .bottom_3()
        .left_0()
        .w_full()
        .px(px(crate::theme::READING_INSET))
        .child(
            div()
                .max_w(px(crate::theme::READING_MEASURE))
                .mx_auto()
                .flex()
                .justify_end()
                .child(
                    crate::cards::clickable("jump-to-latest")
                        .debug_selector(|| "jump-to-latest".into())
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .border_1()
                        .border_color(crate::theme::fade(crate::theme::muted(), 0.18))
                        .bg(crate::theme::ground())
                        .hover(|button| button.bg(crate::theme::hover()))
                        .tooltip(|_, cx| cx.new(|_| crate::cards::Tip("Jump to latest")).into())
                        .focusable()
                        .tab_index(0)
                        .focus(|button| button.border_color(crate::theme::accent()))
                        .on_mouse_down(ev_gui::MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            latest.update(cx, |view, cx| {
                                view.jump_to_latest();
                                view.panes.redraw_transcript(cx);
                            });
                        })
                        .child(crate::icons::icon(
                            crate::icons::Icon::ChevronDown,
                            14.,
                            crate::theme::muted(),
                        )),
                ),
        )
        .into_any_element()
}

impl Panes {
    pub(super) fn new(cx: &mut Context<SessionView>) -> Self {
        let session = cx.weak_entity();
        let mut pane = |draw: Draw| {
            let session = session.clone();
            cx.new(|_| Pane { session, draw })
        };
        let bar = pane(|view, _, window, cx| {
            let width = f32::from(view.surface_size(window).width);
            view.bar(view.title(), width, cx)
                .w_full()
                .into_any_element()
        });
        let transcript = pane(draw_transcript);
        let file = pane(|view, _, window, cx| {
            view.file_pane(window, cx)
                .unwrap_or_else(|| div().into_any_element())
        });
        let inspector = pane(|view, entity, _, cx| {
            view.inspector(entity, cx)
                .unwrap_or_else(|| div().into_any_element())
        });
        let size = Rc::new(BoxSize::default());
        let composer = pane(|view, entity, window, cx| {
            let mut child = view.composer(entity, window, cx);
            let size = view.panes.size.clone();
            if size.slot.get().is_some() {
                // a cached view's root lays out at its content's width: lay
                // it out in a column as wide as the pane, as in place.
                child = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(child)
                    .into_any_element();
            }
            Measure { child, size }.into_any_element()
        });
        let notify = cx.observe_self(|view, cx| {
            let panes = &view.panes;
            panes.size.stale.set(true);
            for pane in [
                &panes.bar,
                &panes.transcript,
                &panes.file,
                &panes.inspector,
                &panes.composer,
            ] {
                pane.update(cx, |_, cx| cx.notify());
            }
        });
        Self {
            bar,
            transcript,
            file,
            inspector,
            composer,
            size,
            _notify: notify,
        }
    }

    pub(super) fn file(&self) -> AnyElement {
        div()
            .h_full()
            .flex_1()
            .min_h_0()
            .child(AnyView::from(self.file.clone()).cached(fill(None)))
            .into_any_element()
    }

    #[cfg(test)]
    pub(super) fn chrome_renders(&self, cx: &App) -> (usize, usize) {
        (
            cx.view_renders(self.bar.entity_id()),
            cx.view_renders(self.inspector.entity_id()),
        )
    }

    #[cfg(test)]
    pub(super) fn transcript_renders(&self, cx: &App) -> usize {
        cx.view_renders(self.transcript.entity_id())
    }

    #[cfg(test)]
    pub(super) fn composer_renders(&self, cx: &App) -> usize {
        cx.view_renders(self.composer.entity_id())
    }

    #[cfg(test)]
    pub(super) fn box_height(&self) -> Option<Pixels> {
        self.size.height.get()
    }

    /// Notes a change of the box's text, which may change its height.
    pub(super) fn box_changed(&self) {
        self.size.stale.set(true);
    }

    /// The box: cached at the height it last took while nothing it shows
    /// or its width changed, else drawn in place to take its new height.
    pub(super) fn composer(&self, window: &Window, cx: &App, surface: Size<Pixels>) -> AnyElement {
        let size = &self.size;
        let widths = [
            surface.width,
            px(crate::layout::Panes::sidebar_width(cx)),
            px(crate::layout::Panes::inspector_width(cx)),
            window.viewport_size().height,
            surface.height,
        ];
        let moved = size.widths.replace(widths) != widths;
        let slot = size.height.get().filter(|_| !size.stale.get() && !moved);
        size.slot.set(slot);
        let view = AnyView::from(self.composer.clone());
        match slot {
            Some(height) => {
                let mut style = fill(None);
                style.size.height = Some(height.into());
                style.flex_shrink = Some(0.);
                view.cached(style).into_any_element()
            }
            None => view.into_any_element(),
        }
    }

    /// Draws the box again, and no other pane, for a change only the
    /// box shows that may change its height.
    pub(super) fn redraw_box(&self, cx: &mut App) {
        self.size.stale.set(true);
        self.composer.update(cx, |_, cx| cx.notify());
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

    /// The bar's view, to notify for a change only the session view's
    /// own elements show.
    pub(super) fn bar_id(&self) -> ev_gui::EntityId {
        self.bar.entity_id()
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

/// The box's content, which notes the height it takes.
struct Measure {
    child: AnyElement,
    size: Rc<BoxSize>,
}

impl IntoElement for Measure {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Measure {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let size = &self.size;
        let height = bounds.size.height;
        size.height.set(Some(height));
        match size.slot.get() {
            None => size.stale.set(false),
            // a cached box drew again and took another height: draw it in
            // place on the next frame, which a refresh during a draw would
            // not ask for.
            Some(slot) if slot != height => {
                size.stale.set(true);
                crate::perf::next_frame(window, window.current_view());
            }
            Some(_) => {}
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use ev_gui::{EntityInputHandler as _, TestAppContext, VisualTestContext};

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
            let mut view = crate::session::test_view("test", "test", cx);
            let batch = crate::session::batch(events);
            view.apply(batch, cx);
            view
        })
    }

    #[ev_gui::test]
    fn reading_column_and_composer_stay_centered_in_the_session_pane(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        for (width, inspector) in [
            (1800., 0.),
            (1800., 280.),
            (1800., 640.),
            (700., 0.),
            (700., 280.),
        ] {
            cx.update(|_, cx| {
                let mut panes = crate::layout::Panes::of(cx);
                panes.inspector_open = inspector > 0.;
                panes.inspector = inspector;
                cx.set_global(panes);
            });
            cx.simulate_resize(ev_gui::size(px(width), px(800.)));
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert_reading_column(cx, width - inspector);
            // the cached composer must keep the same alignment.
            redraw_transcript(&view, cx);
            assert_reading_column(cx, width - inspector);
        }
        cx.simulate_resize(ev_gui::size(px(1800.), px(800.)));
        view.update(cx, |view, cx| {
            view.transcript.state.closed = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert_reading_column(cx, 1520.);
    }

    #[ev_gui::test]
    fn composer_keeps_the_transcript_clear_in_compact_windows(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.update(|_, cx| {
            let mut panes = crate::layout::Panes::of(cx);
            panes.inspector_open = false;
            cx.set_global(panes);
        });
        for (width, height) in [(420., 300.), (700., 420.)] {
            cx.simulate_resize(ev_gui::size(px(width), px(height)));
            for text in ["", "First line\nSecond line\nOne more detail"] {
                view.update(cx, |view, cx| {
                    view.editor
                        .update(cx, |editor, cx| editor.set_text(text, cx));
                    cx.notify();
                });
                cx.run_until_parked();
                let composer = cx.debug_bounds("session-composer").unwrap();
                let transcript = cx.debug_bounds("transcript-column").unwrap();
                assert!(composer.top() >= px(crate::theme::BAR));
                assert!(composer.bottom() <= px(height));
                assert!(composer.size.height > px(0.));
                assert!(transcript.size.height > px(0.));
                assert!(transcript.bottom() <= composer.top());
                redraw_transcript(&view, cx);
                assert_eq!(cx.debug_bounds("session-composer").unwrap(), composer);
            }
        }
    }

    struct VerticalSplit {
        session: Entity<SessionView>,
        height: Pixels,
    }

    impl Render for VerticalSplit {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let surface = self.session.read(cx).measured_surface(
                div()
                    .debug_selector(|| "split-session-surface".into())
                    .w_full()
                    .h(self.height)
                    .flex_shrink_0()
                    .child(self.session.clone())
                    .into_any_element(),
                self.session.downgrade(),
            );
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(surface)
                .child(div().flex_1().min_h_0())
        }
    }

    struct QuestionSplit {
        session: Entity<SessionView>,
        width: Pixels,
    }

    impl Render for QuestionSplit {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.session.read(cx).measured_surface(
                div()
                    .debug_selector(|| "question-surface".into())
                    .w(self.width)
                    .h(px(700.))
                    .child(self.session.clone())
                    .into_any_element(),
                self.session.downgrade(),
            )
        }
    }

    #[ev_gui::test]
    fn split_question_footer_tracks_surface_after_wrapping(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.update(|_, cx| {
            let mut panes = crate::layout::Panes::of(cx);
            panes.inspector_open = false;
            cx.set_global(panes);
        });
        view.update(cx, |view, cx| {
            view.workbench_mode(true, cx);
            view.transcript.state.question = Some(serde_json::from_value(serde_json::json!({
                "id":"q", "call_id":"c", "questions":[
                    {"question":"Where should saved text go?", "options":[{"title":"Matching session"},{"title":"Scratch draft"}]},
                    {"question":"Short?", "options":[{"title":"Yes"}]}
                ]
            })).unwrap());
            view.sync_question(cx);
            cx.notify();
        });
        let split = cx.update(|window, cx| {
            window.replace_root(cx, |_, _| QuestionSplit {
                session: view.clone(),
                width: px(500.),
            })
        });
        cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
        cx.run_until_parked();
        let editor = view.read_with(cx, |view, _| view.asking.editor.clone());
        for width in [500., 700., 500.] {
            split.update(cx, |split, cx| {
                split.width = px(width);
                cx.notify();
            });
            cx.run_until_parked();
            redraw_transcript(&view, cx);
            assert_eq!(
                cx.debug_bounds("question-footer").unwrap().bottom(),
                px(684.)
            );
            for answer in [
                "short".to_string(),
                "wrapped custom answer ".repeat(80),
                "short".to_string(),
                "wrapped custom answer ".repeat(80),
            ] {
                cx.update(|window, cx| {
                    view.read_with(cx, |view, cx| view.focus_box(window, cx));
                    editor.update(cx, |editor, cx| {
                        editor.replace_text_in_range(
                            Some(0..editor.text().len()),
                            &answer,
                            window,
                            cx,
                        );
                    });
                });
                for phase in ["first", "vsync", "settled"] {
                    match phase {
                        "vsync" => {
                            cx.simulate_vsync();
                        }
                        "settled" => cx.run_until_parked(),
                        _ => {}
                    }
                    cx.update(|window, cx| window.draw(cx).clear());
                    let surface = cx.debug_bounds("question-surface").unwrap();
                    let footer = cx.debug_bounds("question-footer").unwrap();
                    let state = view.read_with(cx, |view, _| {
                        (
                            view.panes.size.height.get(),
                            view.panes.size.slot.get(),
                            view.panes.size.stale.get(),
                        )
                    });
                    assert_eq!(
                        footer.bottom(),
                        surface.bottom() - px(16.),
                        "width={width}, len={}, {phase}, {state:?}",
                        answer.len()
                    );
                }
                let before = cx.debug_bounds("question-footer").unwrap();
                view.update(cx, |view, cx| view.panes.redraw_box(cx));
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear());
                assert_eq!(
                    cx.debug_bounds("question-footer").unwrap(),
                    before,
                    "uncaching moved the footer"
                );
                redraw_transcript(&view, cx);
            }
        }
        view.update(cx, |view, cx| view.question_step(1, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(
            cx.debug_bounds("question-footer").unwrap().bottom(),
            px(684.)
        );
    }

    #[ev_gui::test]
    fn dock_and_draft_controls_stay_inside_a_vertically_split_surface(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let target = cx.new(|cx| {
            let mut target = crate::session::closed_view("test", "fork", cx);
            let reply = "A long recorded reply with enough content to scroll.\n\n".repeat(80);
            for (i, value) in [
                serde_json::json!({"type":"session","session":{"id":"fork","cwd":"/tmp","fork":{"session":"source","seq":1}}}),
                serde_json::json!({"type":"turn.start","turn_start":{"id":"t"}}),
                serde_json::json!({"type":"message","message":{"role":"user","text":"Explain the details"}}),
                serde_json::json!({"type":"message","message":{"role":"assistant","text":reply}}),
                serde_json::json!({"type":"turn.end","turn_end":{"id":"t","status":"done"}}),
            ].into_iter().enumerate() {
                let mut value = value;
                value["seq"] = (i as u64 + 1).into();
                value["time"] = "2026-10-23T12:00:00Z".into();
                target.apply_workbench_event(serde_json::from_value(value).unwrap(), cx);
            }
            target.replayed = true;
            target.connection = super::super::Connection::Live;
            assert_eq!(target.transcript.state.last_seq, 5);
            target
        });
        view.update(cx, |view, cx| {
            view.workbench_mode(true, cx);
            view.set_context_dock(Some(target.clone()), cx);
            view.editor.update(cx, |editor, cx| {
                editor.set_text("First line\nSecond line\nThird line\nFourth line", cx);
            });
            cx.notify();
        });
        let split = cx.update(|window, cx| {
            window.replace_root(cx, |_, _| VerticalSplit {
                session: view.clone(),
                height: px(440.),
            })
        });
        cx.simulate_resize(ev_gui::size(px(800.), px(900.)));
        for height in [440., 360., 440.] {
            split.update(cx, |split, cx| {
                split.height = px(height);
                cx.notify();
            });
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                assert_eq!(view.surface.get().map(|s| s.height), Some(px(height)));
                assert_eq!(view.panes.size.widths.get()[4], px(height));
            });
            for selector in [
                "context-dock-open",
                "context-dock-hide",
                "composer-send-button",
            ] {
                let surface = cx.debug_bounds("split-session-surface").unwrap();
                let control = cx.debug_bounds(selector).unwrap();
                assert!(control.top() >= surface.top(), "{selector}: {control:?}");
                assert!(
                    control.bottom() <= surface.bottom(),
                    "{selector}: {control:?}"
                );
                assert!(control.size.height > px(0.), "{selector}: {control:?}");
            }
        }
    }

    #[ev_gui::test]
    fn large_goal_keeps_the_conversation_and_composer_visible(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.update(|_, cx| {
            let mut panes = crate::layout::Panes::of(cx);
            panes.inspector_open = false;
            cx.set_global(panes);
        });
        view.update(cx, |view, cx| {
            let content = format!("# Fix the terminal cursor\n\n{}", "- A detailed requirement with enough words to wrap at a narrow width.\n".repeat(200));
            for mut value in [
                serde_json::json!({"type":"planning","planning":{"enabled":true}}),
                serde_json::json!({"type":"input","input":{"id":"accepted","mode":"steer","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"implementation":{"goal":true,"version":"v1","content":content}}}),
                serde_json::json!({"type":"turn.start","turn_start":{"id":"implementation"}}),
                serde_json::json!({"type":"message","message":{"role":"user","input":"accepted","text":ev_protocol::IMPLEMENT_PLAN_TEXT}}),
            ] {
                value["seq"] = (view.transcript.state.last_seq + 1).into();
                value["time"] = "2026-10-25T12:00:00Z".into();
                view.apply(crate::session::batch(vec![serde_json::from_value(value).unwrap()]), cx);
            }
            assert!(view.transcript.accepted_plan().is_some());
            view.editor.update(cx, |editor, cx| {
                editor.set_text("First line\nSecond line\nThird line\nFourth line", cx);
            });
            cx.notify();
        });
        for height in [360., 440., 800.] {
            for width in [360., 480., 740.] {
                for timeline in [false, true] {
                    view.update(cx, |view, cx| {
                        view.strip.open = timeline;
                        cx.notify();
                    });
                    cx.simulate_resize(ev_gui::size(px(width), px(height)));
                    cx.run_until_parked();
                    assert!(cx.debug_bounds("session-goal-column").is_none());
                    assert!(cx.debug_bounds("composer-mode-indicator-Goal").is_some());
                    assert_eq!(cx.debug_bounds("flame-panel").is_some(), timeline);
                    let composer = cx.debug_bounds("session-composer").unwrap();
                    let transcript = cx.debug_bounds("transcript-viewport").unwrap();

                    assert!(composer.bottom() <= px(height), "{composer:?}");
                    assert!(
                        transcript.bottom() <= composer.top(),
                        "{transcript:?} {composer:?}"
                    );
                }
            }
        }
    }

    #[ev_gui::test]
    fn goal_uses_the_ordinary_composer_height_cap(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.simulate_resize(ev_gui::size(px(1000.), px(800.)));
        let mut heights = Vec::new();
        for goal in [true, false] {
            view.update(cx, |view, cx| {
                view.transcript.state.goal = goal.then(|| ev_protocol::Goal {
                    objective: "Scope".into(),
                    status: ev_protocol::GOAL_PAUSED.into(),
                    ..Default::default()
                });
                view.set_box(&"A long composer line\n".repeat(40), cx);
                cx.notify();
            });
            cx.run_until_parked();
            heights.push(cx.debug_bounds("composer-text").unwrap().size.height);
        }
        assert_eq!(heights, [px(220.), px(220.)]);
    }

    #[ev_gui::test]
    fn goal_keeps_reading_column_and_timeline_uses_available_width(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |view, cx| {
            view.transcript.state.goal = Some(ev_protocol::Goal::set(
                &ev_protocol::GoalChange {
                    objective: "Center the session".into(),
                    ..ev_protocol::GoalChange::default()
                },
                7,
            ));
            view.strip.open = true;
            cx.notify();
        });
        for width in [700., 1800.] {
            cx.simulate_resize(ev_gui::size(px(width), px(800.)));
            cx.run_until_parked();
            assert_reading_column(cx, width - 280.);
            let composer = cx.debug_bounds("session-composer").unwrap();
            assert!(cx.debug_bounds("session-goal-column").is_none());
            let timeline = cx.debug_bounds("flame-panel").unwrap();
            assert_eq!(timeline.center().x, composer.center().x);
            assert_eq!(timeline.size.width, px(width - 280.));
            assert!(timeline.size.width >= composer.size.width);
        }
    }

    #[ev_gui::test]
    fn inspector_owns_goal_states_and_edit_preserves_composer_drafts(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.simulate_resize(ev_gui::size(px(1000.), px(1400.)));
        for (status, running, pause, resume, edit) in [
            (ev_protocol::GOAL_WORKING, true, true, false, true),
            (ev_protocol::GOAL_WORKING, false, true, false, true),
            (ev_protocol::GOAL_PAUSED, false, false, true, true),
            (ev_protocol::GOAL_VERIFIED, false, false, false, false),
        ] {
            view.update(cx, |view, cx| {
                view.transcript.state.goal = Some(ev_protocol::Goal {
                    id: "g".into(),
                    since: 1,
                    objective: "# Scope\n\n- **Keep** the final requirement.\n\nFinal paragraph."
                        .repeat(70),
                    status: status.into(),
                    used: u32::MAX,
                    budget: u32::MAX,
                    ..Default::default()
                });
                view.transcript.state.turn = running.then(|| "t".into());
                cx.notify();
            });
            cx.run_until_parked();
            let scope = cx.debug_bounds("inspector-goal-objective").unwrap();
            for (action, visible) in [
                ("goal-pause", pause),
                ("goal-resume", resume),
                ("goal-edit", edit),
                ("goal-clear", true),
            ] {
                let bounds = cx.debug_bounds(action);
                assert_eq!(
                    bounds.is_some(),
                    visible,
                    "{status}, running={running}, {action}"
                );
                if let Some(bounds) = bounds {
                    let inspector = cx.debug_bounds("inspector-details").unwrap();
                    assert!(
                        bounds.left() >= inspector.left()
                            && bounds.right() <= inspector.right()
                            && bounds.top() >= inspector.top()
                            && bounds.bottom() <= inspector.bottom()
                            && bounds.bottom() <= scope.top(),
                        "{bounds:?} {inspector:?}"
                    );
                }
            }
            assert!(
                scope.size.height > px(70.),
                "full Markdown scope is not clamped: {scope:?}"
            );
            if edit {
                let button = cx.debug_bounds("goal-edit").unwrap();
                view.update(cx, |view, cx| view.set_box("Keep this draft", cx));
                cx.simulate_click(button.center(), ev_gui::Modifiers::default());
                view.read_with(cx, |view, cx| {
                    assert_eq!(view.editor.read(cx).text(), "Keep this draft");
                });
                view.update(cx, |view, cx| view.set_box("", cx));
                cx.simulate_click(button.center(), ev_gui::Modifiers::default());
                view.read_with(cx, |view, cx| {
                    assert!(
                        view.editor
                            .read(cx)
                            .text()
                            .starts_with("/goal edit # Scope")
                    );
                });
                view.update(cx, |view, cx| view.set_box("", cx));
            }
        }
        view.update(cx, |view, cx| {
            view.transcript.state.goal.as_mut().unwrap().status = ev_protocol::GOAL_CLEARED.into();
            view.transcript.state.meta.edit(
                &ev_protocol::MetaChange {
                    description: Some("Human purpose".into()),
                    ..Default::default()
                },
                "2026-10-19T00:00:00Z".parse().unwrap(),
            );
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("inspector-goal-status").is_none());
        assert!(cx.debug_bounds("goal-clear").is_none());
        assert!(cx.debug_bounds("inspector-description").is_some());
        view.read_with(cx, |view, _| {
            assert_eq!(view.description().unwrap().text, "Human purpose");
        });
    }

    struct GoalActions(Entity<SessionView>);

    impl Render for GoalActions {
        fn render(&mut self, _: &mut Window, _: &mut ev_gui::Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .child(crate::inspector::action_button("edit", "Edit", &self.0))
                .child(crate::inspector::action_button("clear", "Clear", &self.0))
        }
    }

    #[ev_gui::test]
    fn goal_actions_follow_tab_order_and_edit_with_enter_or_space(cx: &mut ev_gui::TestAppContext) {
        let session = cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "s", cx);
            view.transcript.state.goal = Some(ev_protocol::Goal {
                objective: "Scope".into(),
                status: ev_protocol::GOAL_WORKING.into(),
                ..Default::default()
            });
            view
        });
        let (_, cx) = cx.add_window_view(|_, _| GoalActions(session.clone()));
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.blur();
            window.focus_next();
        });
        let first = cx.update(|window, cx| window.focused(cx).unwrap());
        cx.simulate_keystrokes("tab");
        let second = cx.update(|window, cx| window.focused(cx).unwrap());
        assert_ne!(first, second);
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(cx.update(|window, cx| window.focused(cx).unwrap()), first);
        for key in ["enter", "space"] {
            cx.update(|window, cx| {
                session.update(cx, |v, cx| v.set_box("", cx));
                window.blur();
                window.focus_next();
                window.draw(cx).clear();
            });
            crate::cards::press(cx, key);
            session.read_with(cx, |v, cx| {
                assert_eq!(v.editor.read(cx).text(), "/goal edit Scope");
            });
        }
    }

    fn assert_reading_column(cx: &mut VisualTestContext, room: f32) {
        let expected =
            px(crate::theme::READING_MEASURE.min(room - 2. * crate::theme::READING_INSET));
        let transcript = cx.debug_bounds("transcript-column").unwrap();
        let composer = cx.debug_bounds("session-composer").unwrap();
        for bounds in [transcript, composer] {
            assert_eq!(bounds.size.width, expected, "{bounds:?}, room {room}");
            assert_eq!(bounds.center().x, px(room / 2.), "{bounds:?}, room {room}");
        }
        assert_eq!(transcript.left(), composer.left());
    }

    #[ev_gui::test]
    fn inspector_toggle_stays_at_the_window_edge(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        for width in [220., 280., 640.] {
            cx.update(|_, cx| {
                let mut panes = crate::layout::Panes::of(cx);
                panes.inspector = width;
                cx.set_global(panes);
            });
            for files in [false, true] {
                view.update(cx, |view, cx| {
                    view.exploring.files = files;
                    cx.notify();
                });
                cx.run_until_parked();
                let open = cx.debug_bounds("inspector-toggle").unwrap();
                let right = cx.update(|window, _| window.viewport_size().width);
                assert_eq!(open.right(), right - px(24.), "open at width {width}");
                let tab = cx.debug_bounds("inspector-tab-Details").unwrap();
                assert!(open.left() >= tab.right(), "toggle overlaps the tabs");
                cx.simulate_click(open.center(), ev_gui::Modifiers::default());
                cx.run_until_parked();
                assert!(!cx.update(|_, cx| crate::layout::Panes::of(cx).inspector_open));
                assert_eq!(cx.debug_bounds("session-bar").unwrap().right(), right);
                let closed = cx.debug_bounds("inspector-toggle").unwrap();
                assert_eq!(open, closed, "the toggle must not jump when closed");
                cx.simulate_click(closed.center(), ev_gui::Modifiers::default());
                cx.run_until_parked();
                assert!(cx.update(|_, cx| crate::layout::Panes::of(cx).inspector_open));
                assert_eq!(cx.debug_bounds("inspector-toggle"), Some(open));
                assert_eq!(view.read_with(cx, |view, _| view.exploring.files), files);
            }
        }
    }

    fn renders(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> [usize; 3] {
        view.read_with(cx, |view, cx| {
            let p = &view.panes;
            [&p.bar, &p.transcript, &p.inspector].map(|pane| cx.view_renders(pane.entity_id()))
        })
    }

    /// A key typed in the box draws the box again, and reuses the bar,
    /// the transcript and the inspector as they were drawn.
    #[ev_gui::test]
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

    /// The pointer over a message marks its row for the fork control and
    /// draws only the transcript again; leaving the transcript clears it.
    #[ev_gui::test]
    fn the_pointer_marks_the_fork_row_and_redraws_only_the_transcript(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.run_until_parked();
        let (row, bounds) = view.read_with(cx, |view, _| {
            (0..view.list.item_count())
                .find_map(|ix| Some((ix, view.list.bounds_for_item(ix)?)))
                .filter(|(_, b)| b.size.height > px(0.))
                .unwrap()
        });
        let drawn = renders(&view, cx);
        cx.simulate_mouse_move(bounds.center(), None, ev_gui::Modifiers::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_eq!(view.forking.row, Some(row)));
        let [bar, transcript, inspector] = renders(&view, cx);
        assert_eq!([bar, inspector], [drawn[0], drawn[2]]);
        assert!(transcript > drawn[1]);
        // moving within the row draws nothing again.
        cx.simulate_mouse_move(
            bounds.center() + ev_gui::point(px(5.), px(0.)),
            None,
            ev_gui::Modifiers::default(),
        );
        cx.run_until_parked();
        assert_eq!(renders(&view, cx)[1], transcript);
        let size = cx.update(|window, _| window.viewport_size());
        cx.simulate_mouse_move(
            ev_gui::point(size.width - px(2.), size.height - px(2.)),
            None,
            ev_gui::Modifiers::default(),
        );
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert_eq!(view.forking.row, None));
    }

    /// Text frames of a streaming answer draw the transcript again, and
    /// reuse the bar and the inspector.
    #[ev_gui::test]
    fn streamed_text_draws_only_the_transcript(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let start: ev_protocol::Event = serde_json::from_value(serde_json::json!({
            "seq": 7, "time": "2026-10-19T00:00:01Z", "type": "turn.start",
            "turn_start": {"id": "t2"}}))
        .unwrap();
        view.update(cx, |view, cx| view.apply(vec![followed(start)], cx));
        cx.run_until_parked();
        let text = |offset: usize, delta: &str| {
            followed(
                serde_json::from_value(serde_json::json!({
                    "time": "2026-10-19T00:00:02Z", "type": "text",
                    "text": {"turn": "t2", "offset": offset, "delta": delta}}))
                .unwrap(),
            )
        };
        let drawn = renders(&view, cx);
        view.update(cx, |view, cx| view.apply(vec![text(0, "Stream")], cx));
        cx.run_until_parked();
        assert_eq!(renders(&view, cx), drawn, "text under a folded turn drew");
        view.update(cx, |view, cx| {
            let last = view.transcript.entries.len() - 1;
            view.toggle_turn(last, cx);
        });
        cx.run_until_parked();
        let drawn = renders(&view, cx);
        view.update(cx, |view, cx| view.apply(vec![text(6, "ing")], cx));
        cx.run_until_parked();
        let [bar, transcript, inspector] = renders(&view, cx);
        assert_eq!(
            [bar, inspector],
            [drawn[0], drawn[2]],
            "text redrew the bar or inspector"
        );
        assert!(transcript > drawn[1], "text did not redraw the transcript");
    }

    /// A subagent's batch draws the transcript and the chrome, which show
    /// its rows and the files it changed, and leaves the box as drawn.
    #[ev_gui::test]
    fn a_child_batch_leaves_the_box_alone(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        let call = (0, 1);
        view.update(cx, |view, _| {
            let child = crate::subagent::Child::new("mac".into(), "child".into());
            view.children.insert(call, child);
        });
        // the box keeps the height it measured on the frame after its first.
        view.update(cx, |view, cx| view.panes.redraw_transcript(cx));
        cx.run_until_parked();
        let drawn = renders(&view, cx);
        let boxed = view.read_with(cx, |view, cx| view.panes.composer_renders(cx));
        let status: ev_protocol::Event = serde_json::from_value(serde_json::json!({
            "seq": 1, "time": "2026-10-19T00:00:02Z", "type": "status",
            "status": {"activity": "reading"}}))
        .unwrap();
        view.update(cx, |view, cx| {
            view.child_changed(call, vec![followed(status)], cx);
        });
        cx.run_until_parked();
        assert!(
            renders(&view, cx)[1] > drawn[1],
            "the child's rows did not redraw"
        );
        assert_eq!(
            view.read_with(cx, |view, cx| view.panes.composer_renders(cx)),
            boxed,
            "a child's batch redrew the box"
        );
    }

    fn active_session(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
        let (view, cx) = session(cx);
        let start = serde_json::from_value(serde_json::json!({
            "seq": 7, "time": "2026-10-19T00:00:01Z", "type": "turn.start",
            "turn_start": {"id": "t2"}}))
        .unwrap();
        let live = serde_json::from_value(serde_json::json!({
            "time": "2026-10-19T00:00:02Z", "type": "live", "live": {}}))
        .unwrap();
        view.update(cx, |view, cx| {
            view.apply(
                vec![
                    crate::feed::Followed::Signal(ev_client::Signal::Connected),
                    followed(start),
                    followed(live),
                ],
                cx,
            );
        });
        cx.run_until_parked();
        redraw_transcript(&view, cx);
        (view, cx)
    }

    fn status(activity: &str) -> crate::feed::Followed {
        followed(
            serde_json::from_value(serde_json::json!({
                "time": "2026-10-19T00:00:03Z", "type": "status",
                "status": {"activity": activity}}))
            .unwrap(),
        )
    }

    #[ev_gui::test]
    fn ordinary_status_draws_chrome_but_reuses_transcript_and_box(cx: &mut TestAppContext) {
        let (view, cx) = active_session(cx);
        for activity in [Some("thinking"), Some("working"), Some(""), None] {
            let drawn = renders(&view, cx);
            let box_drawn = boxed(&view, cx);
            let frame = activity.map_or_else(
                || {
                    followed(
                        serde_json::from_value(serde_json::json!({
                            "time": "2026-10-19T00:00:03Z", "type": "status"}))
                        .unwrap(),
                    )
                },
                status,
            );
            view.update(cx, |view, cx| view.apply(vec![frame], cx));
            cx.run_until_parked();
            let [bar, transcript, inspector] = renders(&view, cx);
            assert!(bar > drawn[0], "chrome must redraw");
            assert!(
                inspector > drawn[2],
                "status and elapsed summary must stay current"
            );
            assert_eq!(transcript, drawn[1], "status redrew unchanged history");
            assert_eq!(boxed(&view, cx), box_drawn, "status redrew the box");
            let what = activity.filter(|s| !s.is_empty()).unwrap_or("working");
            let state = view.read_with(cx, |view, _| view.state_line());
            assert_eq!(state.word, "Running");
            assert!(state.detail.starts_with(&format!("{what}, ")), "{state:?}");
        }
    }

    #[ev_gui::test]
    fn compaction_mixed_batches_and_timeline_keep_full_redraws(cx: &mut TestAppContext) {
        let (view, cx) = active_session(cx);
        for activity in ["compacting", "compacting", "thinking"] {
            let drawn = renders(&view, cx);
            view.update(cx, |view, cx| view.apply(vec![status(activity)], cx));
            cx.run_until_parked();
            assert!(
                renders(&view, cx)[1] > drawn[1],
                "{activity} must update the row"
            );
        }
        let drawn = renders(&view, cx);
        view.update(cx, |view, cx| {
            view.apply(vec![status("compacting"), status("thinking")], cx);
        });
        cx.run_until_parked();
        assert!(
            renders(&view, cx)[1] > drawn[1],
            "intermediate compaction keeps full invalidation"
        );
        let message = serde_json::from_value(serde_json::json!({
            "seq": 8, "time": "2026-10-19T00:00:04Z", "type": "message",
            "message": {"role": "assistant", "text": "A new answer"}}))
        .unwrap();
        let drawn = renders(&view, cx);
        view.update(cx, |view, cx| {
            view.apply(vec![followed(message), status("working")], cx);
        });
        cx.run_until_parked();
        assert!(
            renders(&view, cx)[1] > drawn[1],
            "a mixed batch must show its message"
        );
        view.update(cx, |view, cx| {
            view.strip.open = true;
            cx.notify();
        });
        cx.run_until_parked();
        let drawn = renders(&view, cx);
        view.update(cx, |view, cx| view.apply(vec![status("thinking")], cx));
        cx.run_until_parked();
        assert!(
            renders(&view, cx)[1] > drawn[1],
            "the timeline keeps full invalidation"
        );
    }

    #[ev_gui::test]
    fn status_preserves_streaming_text_draft_and_reader_offset(cx: &mut TestAppContext) {
        let (view, cx) = active_session(cx);
        let answer = "Streaming answer\n\n".repeat(100);
        let text = serde_json::from_value(serde_json::json!({
            "time": "2026-10-19T00:00:02Z", "type": "text",
            "text": {"turn": "t2", "offset": 0, "delta": answer}}))
        .unwrap();
        view.update(cx, |view, cx| {
            view.apply(vec![followed(text)], cx);
            view.editor
                .update(cx, |editor, cx| editor.set_text("Keep this draft", cx));
        });
        cx.run_until_parked();
        for at_tail in [true, false] {
            view.update(cx, |view, cx| {
                view.at_tail.set(at_tail);
                if at_tail {
                    view.jump_to_latest();
                } else {
                    view.list.scroll_to(ev_gui::ListOffset::default());
                }
                view.panes.redraw_transcript(cx);
            });
            cx.run_until_parked();
            let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
            view.update(cx, |view, cx| view.apply(vec![status("thinking")], cx));
            cx.run_until_parked();
            view.read_with(cx, |view, cx| {
                assert_eq!(view.streamed.text, answer);
                assert_eq!(view.editor.read(cx).text(), "Keep this draft");
                let after = view.list.logical_scroll_top();
                assert_eq!(
                    (after.item_ix, after.offset_in_item),
                    (before.item_ix, before.offset_in_item)
                );
            });
        }
    }

    /// How often the box drew, and the height it last took.
    fn boxed(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> (usize, Option<Pixels>) {
        view.read_with(cx, |view, cx| {
            let panes = &view.panes;
            assert!(!panes.size.stale.get(), "the box drew at another height");
            (panes.composer_renders(cx), panes.size.height.get())
        })
    }

    fn redraw_transcript(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
        view.update(cx, |view, cx| view.panes.redraw_transcript(cx));
        cx.run_until_parked();
    }

    /// Frames that draw the session view but change nothing in the box
    /// reuse it; a change of its text draws it at its new height, at
    /// which it is then cached.
    #[ev_gui::test]
    fn the_box_is_cached_at_the_height_its_text_takes(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.run_until_parked();
        // the first cached frame draws the box once more.
        redraw_transcript(&view, cx);
        let (drawn, one_line) = boxed(&view, cx);
        redraw_transcript(&view, cx);
        assert_eq!(
            boxed(&view, cx),
            (drawn, one_line),
            "a frame redrew the box"
        );
        let editor = view.read_with(cx, |view, _| view.editor.clone());
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.replace_text_in_range(None, "one\ntwo\nthree", window, cx);
            });
        });
        cx.run_until_parked();
        let (typed, taller) = boxed(&view, cx);
        assert!(typed > drawn, "a change of the text did not redraw the box");
        assert!(taller > one_line, "{taller:?} after {one_line:?}");
        redraw_transcript(&view, cx);
        let (cached, height) = boxed(&view, cx);
        assert_eq!(height, taller);
        redraw_transcript(&view, cx);
        assert_eq!(boxed(&view, cx), (cached, taller), "a frame redrew the box");
    }

    /// A box cached at a height its content no longer takes, as when it
    /// changed unannounced, draws in place on its own next frame.
    #[ev_gui::test]
    fn a_box_cached_at_another_height_draws_in_place_next(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.run_until_parked();
        redraw_transcript(&view, cx);
        let (_, height) = boxed(&view, cx);
        let wrong = height.map(|height| height + px(40.));
        view.update(cx, |view, _| view.panes.size.height.set(wrong));
        // an ancestor's redraw caches the box at the height last noted.
        cx.redraw();
        assert!(view.read_with(cx, |view, _| view.panes.size.stale.get()));
        cx.simulate_vsync();
        let (_, drawn) = boxed(&view, cx);
        assert_eq!(drawn, height, "the box took its own height again");
    }

    fn followed(e: ev_protocol::Event) -> crate::feed::Followed {
        crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(e)))
    }
}
