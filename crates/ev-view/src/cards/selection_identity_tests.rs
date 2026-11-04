use super::*;
use ev_gui::{Context, Render, TestAppContext, Window};

struct Items;
impl Render for Items {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_col().children((0..4).map(|item| {
            let key = Key {
                call: (item == 3).then_some((0, 2)),
                entry: 0,
                item: if item == 3 { 2 } else { item },
            };
            // answers key their scope; a tool card keys itself.
            let body = if item < 2 {
                let text = format!("answer {item}");
                crate::selection::scope_as(hashed("answer-selection", key), |selection| {
                    selection.text(
                        ev_gui::StyledText::new(text.clone()),
                        text,
                        crate::selection::Join::BLOCK,
                    )
                })
                .into_any_element()
            } else {
                expanded_body(
                    &Body::Command {
                        command: format!("echo tool-{item}"),
                        output: format!("tool-{item}"),
                    },
                    item,
                    false,
                    |_, _| {},
                )
                .into_any_element()
            };
            div()
                .id(hashed("selection-item", key))
                .child(body)
                .debug_selector(move || format!("selection-item-{item}"))
        }))
    }
}

#[ev_gui::test]
fn multiple_answers_and_tools_have_independent_selection_state(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Items);
    cx.update(|window, cx| window.draw(cx).clear());
    for item in 0..4 {
        let bounds = cx
            .debug_bounds(match item {
                0 => "selection-item-0",
                1 => "selection-item-1",
                2 => "selection-item-2",
                _ => "selection-item-3",
            })
            .unwrap();
        let offset = if item < 2 {
            ev_gui::point(px(1.), px(8.))
        } else {
            ev_gui::point(px(DISCLOSURE_WIDTH + MARK_WIDTH + 13.), px(20.))
        };
        let from = bounds.origin + offset;
        let to = from + ev_gui::point(px(160.), px(0.));
        cx.simulate_mouse_down(from, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), ev_gui::Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(if item < 2 {
                format!("answer {item}")
            } else {
                format!("$ echo tool-{item}")
            })
        );
    }
}
