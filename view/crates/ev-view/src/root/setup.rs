//! Entry points for connected projects and sessions with an empty volume.

use gpui::{
    AnyElement, Context, FontWeight, ParentElement, Styled, Window, deferred, div, prelude::*, px,
};

use super::Root;
use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::theme;

impl Root {
    pub(super) fn open_empty_session(
        &mut self,
        machine: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(machines) = &self.machines else { return };
        let chosen = machine
            .and_then(|name| machines.iter().find(|m| m.server.machine == name))
            .or_else(|| machines.iter().find(|m| m.server.local))
            .or_else(|| machines.first());
        self.empty_machine = chosen.map(|m| m.server.machine.clone());
        self.focus.focus(window);
        self.hide_card(cx);
        self.placing = None;
        self.menu = None;
        cx.notify();
    }

    pub(super) fn empty_session_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let machine = self.empty_machine.as_ref()?;
        let machines = self.machines.as_ref().ok()?;
        let available = machines
            .iter()
            .any(|m| m.server.machine == *machine && m.stale.is_none());
        let busy = self.project_preparing.is_some()
            || self.project_attempt.as_ref().is_some_and(|a| a.running);
        let start = machine.clone();
        let dialog = div()
            .id("empty-session-dialog")
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|root, e: &gpui::KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    root.empty_machine = None;
                    cx.notify();
                }
            }))
            .w(px(460.))
            .max_w_full()
            .rounded(px(12.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_lg()
            .child(div().px_6().pt_5().pb_5().flex().flex_col().gap_4()
                .child(div().flex().items_center().gap_2()
                    .child(icons::icon(Icon::MessageSquarePlus, 17., theme::muted()))
                    .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("New session")))
                .child(div().text_size(px(13.)).line_height(gpui::relative(1.5)).text_color(theme::muted())
                    .child("Start without a project. This session gets a fresh, empty workspace of its own, with no Git repository."))
                .child(div().flex().flex_col().gap_2()
                    .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(theme::muted()).child("Run on"))
                    .child(div().flex().flex_wrap().gap_1p5().children(machines.iter().map(|m| {
                        let name = m.server.machine.clone();
                        let selected = &name == machine;
                        let reachable = m.stale.is_none();
                        let label = if m.server.local { format!("{name} (Local)") } else { name.clone() };
                        clickable(gpui::ElementId::Name(format!("empty-machine/{name}").into()))
                            .h(px(28.)).px_2p5().flex().items_center().rounded(px(6.))
                            .border_1().border_color(if selected { theme::selected() } else { theme::border() })
                            .when(selected, |b| b.bg(theme::selected()))
                            .text_size(px(12.5)).text_color(if reachable { theme::text() } else { theme::faint() })
                            .when(reachable, |b| b.hover(|b| b.bg(theme::hover()))
                                .on_click(cx.listener(move |root, _, _, cx| {
                                    root.empty_machine = Some(name.clone());
                                    cx.notify();
                                })))
                            .child(label)
                    }))))
                .child(div().text_size(px(12.)).line_height(gpui::relative(1.5)).text_color(theme::faint())
                    .child("Files stay in managed storage on the selected machine. Nothing is read from another session's workspace."))
                .when(!available || busy, |d| d.child(div().text_size(px(12.)).text_color(theme::muted())
                    .child(if busy { "Wait for the current workspace to finish preparing." } else { "This machine is unavailable. Choose another machine." }))))
            .child(div().px_6().py_3().flex().items_center().gap_2().rounded_b(px(12.))
                .border_t_1().border_color(theme::border()).bg(theme::panel())
                .child(clickable("empty-connect-project").text_size(px(12.)).text_color(theme::muted())
                    .hover(|b| b.text_color(theme::text()))
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.empty_machine = None;
                        root.show_projects(cx);
                    })).child("Manage projects"))
                .child(div().flex_1())
                .child(crate::notify::button("empty-cancel".into(), "Cancel", false, false)
                    .h(px(30.)).text_size(px(13.))
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.empty_machine = None;
                        cx.notify();
                    })))
                .child(clickable("empty-start").h(px(30.)).px_3().flex().items_center().gap_1p5()
                    .rounded(px(7.)).bg(theme::text()).text_color(theme::ground())
                    .text_size(px(13.)).font_weight(FontWeight::MEDIUM)
                    .when(!available || busy, |b| b.opacity(0.4))
                    .when(available && !busy, |b| b.hover(|b| b.opacity(0.88))
                        .on_click(cx.listener(move |root, _, window, cx| {
                            root.empty_machine = None;
                            root.prepare_managed(start.clone(), None, window, cx);
                        })))
                    .child("Create session")));
        let mut backdrop = gpui::rgb(0x0000_0000);
        backdrop.a = if theme::is_dark() { 0.45 } else { 0.18 };
        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(backdrop)
                    .child(dialog),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn empty_row_opens_on_explicit_remote_and_escape_does_not_start(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::bounded(1);
        drop(tx);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            let mut machines = super::super::fixture::listing(std::iter::empty());
            let mut remote = machines[0].clone();
            remote.server.machine = "remote".into();
            remote.server.local = false;
            machines.push(remote);
            root.machines = Ok(machines);
            root.replace();
            root
        });
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.start_project(
                    super::super::listing::NO_PROJECT,
                    Some("remote"),
                    "/must/not/be/reused".into(),
                    window,
                    cx,
                );
                assert_eq!(root.empty_machine.as_deref(), Some("remote"));
                assert!(root.empty_session_dialog(cx).is_some());
                assert!(root.project_preparing.is_none());
                assert!(root.project_attempt.is_none());
                assert!(root.selected.is_none());
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        root.update(cx, |root, cx| {
            assert!(root.empty_session_dialog(cx).is_none());
            assert!(root.project_preparing.is_none());
            assert!(root.project_attempt.is_none());
            assert!(root.selected.is_none());
        });
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.open_empty_session(None, window, cx);
                assert_eq!(root.empty_machine.as_deref(), Some("mac"));
            });
        });
    }
}
