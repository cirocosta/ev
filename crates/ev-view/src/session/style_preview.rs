//! Developer-only native gallery using production session surfaces.

use super::{Key, SessionView, perf};
use crate::theme;
use ev_protocol::{Entry, Item};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    Window, WindowBounds, WindowOptions, div, prelude::*, px, size,
};
#[path = "style_preview_fixture.rs"]
mod data;

pub fn open(cx: &mut App, scene: &str) {
    assert!(
        data::SCENES.contains(&scene),
        "unknown scene {scene}; choose {}",
        data::SCENES.join(", ")
    );
    let scene = scene.to_owned();
    let mut panes = crate::layout::Panes::of(cx);
    panes.inspector_open = false;
    cx.set_global(panes);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1120.), px(860.)),
                cx,
            ))),
            ..Default::default()
        },
        |window, cx| {
            theme::set_appearance(window.appearance());
            let views = if scene == "split-question" {
                vec![session(cx, "hierarchy"), session(cx, &scene)]
            } else {
                vec![session(cx, &scene)]
            };
            for view in &views {
                view.update(cx, |view, cx| view.workbench_mode(true, cx));
            }
            cx.new(|_| Gallery {
                scene,
                views,
                scroll_pending: true,
            })
        },
    )
    .expect("open offline style preview");
    cx.activate(true);
}

fn session(cx: &mut App, scene: &str) -> Entity<SessionView> {
    let view = perf::session_view(cx, &data::events(scene));
    view.update(cx, |view, cx| {
        for (entry, value) in view.transcript.entries.iter().enumerate() {
            let Entry::Turn(turn) = value else { continue };
            for (item, value) in turn.items.iter().enumerate() {
                let key = Key::top(entry, item);
                match value {
                    Item::Thinking { .. } => {
                        view.folds.calls.insert(key);
                    }
                    Item::Tool(tool) => {
                        view.folds.runs.insert(key);
                        view.folds.calls.insert(key);
                        if tool.call.name == "plan" {
                            view.folds.plans.insert(key);
                        }
                    }
                    _ => {}
                }
            }
        }
        if scene == "agent" {
            let call = view
                .transcript
                .entries
                .iter()
                .enumerate()
                .find_map(|(e, entry)| {
                    let Entry::Turn(turn) = entry else {
                        return None;
                    };
                    turn.items.iter().enumerate().find_map(|(i, item)| {
                        matches!(item, Item::Tool(tool) if tool.child.is_some()).then_some((e, i))
                    })
                })
                .expect("agent fixture has a child call");
            let mut child = crate::subagent::Child::new("synthetic".into(), data::CHILD_ID.into());
            child.apply(
                data::events("child")
                    .into_iter()
                    .map(|event| {
                        crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(event)))
                    })
                    .collect(),
            );
            view.children.insert(call, child);
        }
        match scene {
            "split-question" | "decisions" => view.answer_mode(true, cx),
            "fork-typed" => view.prefill("/fork Compare this synthetic alternative", cx),
            "plan-typed" => {
                view.prefill("/plan Review the offline fixture before making changes", cx);
            }
            "goal-typed" => view.prefill("/goal Make the synthetic checks pass", cx),
            _ => {}
        }
        view.relayout(true);
        scroll_top(view, cx);
    });
    view
}
fn scroll_top(view: &mut SessionView, cx: &mut Context<SessionView>) {
    view.at_tail.set(false);
    view.list.scroll_to(gpui::ListOffset {
        item_ix: 0,
        offset_in_item: px(0.),
    });
    view.panes.redraw_transcript(cx);
}
struct Gallery {
    scene: String,
    views: Vec<Entity<SessionView>>,
    scroll_pending: bool,
}
impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.scroll_pending {
            self.scroll_pending = false;
            let views = self.views.clone();
            window.on_next_frame(move |_, cx| {
                for view in views {
                    view.update(cx, scroll_top);
                }
            });
        }
        div().size_full().flex().flex_col().bg(theme::ground()).text_color(theme::text()).font_family(theme::SANS)
            .child(div().flex().items_center().gap_3().px_4().py_2().border_b_1().border_color(theme::border())
                .child(div().flex_1().text_sm().child(format!("{} · synthetic / offline", self.scene)))
                .children((self.scene == "split-question" || self.scene == "decisions").then_some([false, true]).into_iter().flatten().map(|long| {
                    let label = if long { "Long draft" } else { "Short draft" };
                    div().id(label).px_3().py_1().text_sm().bg(theme::panel()).cursor_pointer().child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.views.last().unwrap().update(cx, |view, cx| {
                                let text = if long { "Keep the current message untouched. Preserve the saved draft separately so that I can compare both versions before choosing which one to send.\n".repeat(14) } else { "Keep both.".into() };
                                view.asking.editor.update(cx, |editor, cx| editor.set_text(&text, cx));
                            });
                        }))
                })))
            .child(div().flex().flex_1().min_h_0().children(self.views.iter().map(|view| {
                view.read(cx).measured_surface(div().flex_1().min_w_0().h_full().overflow_hidden().border_r_1().border_color(theme::border()).child(view.clone()).into_any_element(), view.downgrade())
            })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn agent_scene_contains_its_attached_child(cx: &mut gpui::TestAppContext) {
        let (gallery, cx) = cx.add_window_view(|_, cx| Gallery {
            scene: "agent".into(),
            views: vec![session(cx, "agent")],
            scroll_pending: false,
        });
        gallery.read_with(cx, |gallery, cx| {
            let view = gallery.views[0].read(cx);
            assert!(
                view.rows
                    .iter()
                    .any(|(row, _)| matches!(row, crate::session::rows::Row::Child(..))),
                "the agent scene must actually render its child feed"
            );
        });
    }
}
