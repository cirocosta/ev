use super::*;

impl Target {
    fn element_id(&self) -> ev_gui::ElementId {
        let name = match self {
            Self::Session((machine, id)) => {
                format!("palette-session:{}:{machine}{id}", machine.len())
            }
            Self::Command(name) => format!("palette-command:{name}"),
            Self::File(path) => format!("palette-file:{path}"),
            Self::Action(action) => format!("palette-action:{}", action.name()),
            Self::Machine(name) => format!("palette-machine:{name}"),
        };
        ev_gui::ElementId::Name(name.into())
    }
}

impl Palette {
    fn marked(&self, text: SharedString) -> ev_gui::StyledText {
        let style = ev_gui::HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            color: Some(theme::accent().into()),
            ..Default::default()
        };
        let highlights = search::highlights(&text, &self.parsed)
            .into_iter()
            .map(|range| (range, style));
        ev_gui::StyledText::new(text).with_highlights(highlights)
    }

    fn row(&self, row: usize, cx: &Context<Self>) -> AnyElement {
        let item = &self.items[self.shown[row]];
        let target = item.target.clone();
        div()
            // pointer press state must follow the target, not its changing rank.
            .id(target.element_id())
            .debug_selector(move || format!("palette-row-{row}"))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .rounded_md()
            .when(self.selected == Some(row), |r| r.bg(theme::selected()))
            .hover(|r| r.bg(theme::hover()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pick(&target, cx);
            }))
            .child(
                div()
                    .w(px(64.))
                    .flex_none()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(item.kind),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(self.marked(item.label.clone())),
            )
            .child(
                div()
                    .w(ev_gui::relative(0.28))
                    .flex_none()
                    .truncate()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(self.marked(item.detail.clone())),
            )
            .into_any_element()
    }

    fn details(&self) -> Option<AnyElement> {
        let item = &self.items[*self.shown.get(self.selected?)?];
        let reason = if self.parsed.text.is_empty() {
            "Suggested destination"
        } else {
            search::rank(&item.name_key, &item.key, &self.parsed).map_or("Match", Rank::reason)
        };
        Some(
            div()
                .border_t_1()
                .border_color(theme::border())
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("palette-context")
                        .max_h(px(110.))
                        .overflow_y_scroll()
                        .overflow_x_scroll()
                        .px_4()
                        .py_2()
                        .child(div().text_sm().child(self.marked(item.label.clone())))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::muted())
                                .child(self.marked(item.context.clone())),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .px_4()
                        .pb_2()
                        .text_xs()
                        .text_color(theme::faint())
                        .child(format!("{reason} · {}", item.hint())),
                )
                .into_any_element(),
        )
    }

    fn scope_bar(&self, cx: &Context<Self>) -> AnyElement {
        div()
            .px_3()
            .pb_2()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(Scope::ALL.into_iter().enumerate().map(|(index, scope)| {
                let active = self.effective_scope == scope;
                div()
                    .id(("palette-scope", index))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_xs()
                    .cursor_pointer()
                    .when(active, |r| {
                        r.bg(theme::selected()).font_weight(FontWeight::BOLD)
                    })
                    .hover(|r| r.bg(theme::hover()))
                    .on_mouse_down(ev_gui::MouseButton::Left, |_, window, _| {
                        window.prevent_default();
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_scope(scope, window, cx);
                    }))
                    .child(format!(
                        "{}{}",
                        if active { "• " } else { "" },
                        scope.name()
                    ))
            }))
            .into_any_element()
    }

    fn scope_key(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control
            && !modifiers.platform
            && !modifiers.alt
            && !modifiers.shift
            && let Some(index) = ["1", "2", "3", "4", "5", "6"]
                .iter()
                .position(|key| *key == event.keystroke.key)
        {
            self.choose_scope(Scope::ALL[index], window, cx);
            window.prevent_default();
            cx.stop_propagation();
        }
    }
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let available = (window.viewport_size().height - px(48.)).max(px(0.));
        let width = (window.viewport_size().width - px(32.)).clamp(px(0.), px(700.));
        // at most ten rows, so the conversion is exact on every supported target.
        let row_count = u16::try_from(self.shown.len().clamp(1, SHOWN)).unwrap_or(10);
        let rows = ev_gui::uniform_list(
            "palette-results",
            self.shown.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|row| this.row(row, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(self.scroll.clone())
        .w_full()
        .h(px(ROW_HEIGHT * f32::from(row_count)))
        .min_h(px(ROW_HEIGHT))
        .flex_shrink();
        let count = self.selected.map_or_else(
            || format!("{} results", self.shown.len()),
            |at| format!("{} of {} results", at + 1, self.shown.len()),
        );
        let panel = div()
            .id("palette")
            .debug_selector(|| "palette".into())
            .occlude()
            .w(width)
            .max_h(available)
            .overflow_hidden()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_lg()
            .text_sm()
            .text_color(theme::text())
            .capture_key_down(cx.listener(Self::scope_key))
            .child(
                div()
                    .px_4()
                    .py_3()
                    .child(crate::forms::input(&self.query, 28.)),
            )
            .child(self.scope_bar(cx))
            .child(
                div()
                    .px_4()
                    .py_1()
                    .border_y_1()
                    .border_color(theme::border())
                    .text_xs()
                    .text_color(theme::faint())
                    .child(format!("{count} · Ctrl+1–6 scope · ↑↓ select · Esc close")),
            )
            .child(rows)
            .when(self.shown.is_empty() || self.disarmed, |panel| {
                panel.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_color(theme::muted())
                        .child(self.note().to_string()),
                )
            })
            .when(available >= px(320.), |panel| {
                panel.children(self.details())
            });
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(24.))
            .px_4()
            .occlude()
            .on_mouse_down(
                ev_gui::MouseButton::Left,
                cx.listener(|_, _, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.emit(PaletteEvent::Close);
                }),
            )
            .child(panel.on_mouse_down(ev_gui::MouseButton::Left, |_, _, cx| cx.stop_propagation()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_ids_include_target_kind_and_unambiguous_session_keys() {
        assert_ne!(
            Target::Session(("a".into(), "bc".into())).element_id(),
            Target::Session(("ab".into(), "c".into())).element_id()
        );
        assert_ne!(
            Target::File("same".into()).element_id(),
            Target::Machine("same".into()).element_id()
        );
    }
}
