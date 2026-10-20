//! Open conversations belong to the window, not to their sidebar groups.

use super::{Key, Root};
use crate::{
    icons::{self, Icon},
    theme,
};
use gpui::{
    AnyView, Context, IntoElement, ParentElement, Render, StyleRefinement, Styled, WeakEntity,
    Window, WindowAppearance, div, prelude::*, px,
};

/// only render-derived presentation lives here; the root still owns every tab.
pub(super) struct Strip {
    root: WeakEntity<Root>,
    tabs: Vec<Presentation>,
    controls: bool,
    appearance: WindowAppearance,
    // consuming the reveal after prepaint must invalidate the next layout too.
    reveal: Option<Key>,
    pub(super) renders: usize,
}

struct Presentation {
    key: Key,
    title: String,
    mark: crate::attention::Mark,
    selected: bool,
}

impl Render for Strip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.root
            .update(cx, |root, cx| root.tab_strip(cx).into_any_element())
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Root {
    pub(super) fn cached_tab_strip(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let controls = crate::layout::Panes::sidebar_width(cx) == 0.;
        let appearance = window.appearance();
        let view = self
            .tab_view
            .get_or_insert_with(|| {
                let root = cx.entity().downgrade();
                cx.new(|_| Strip {
                    root,
                    tabs: Vec::new(),
                    controls,
                    appearance,
                    reveal: None,
                    renders: 0,
                })
            })
            .clone();
        let strip = view.read(cx);
        let changed = strip.controls != controls
            || strip.appearance != appearance
            || strip.reveal != self.tab_reveal
            || strip.tabs.len() != self.tabs.len()
            || strip.tabs.iter().zip(&self.tabs).any(|(tab, key)| {
                tab.key != *key
                    || tab.title != self.tab_title(key)
                    || tab.mark != self.tab_mark(key)
                    || tab.selected != (self.selected.as_ref() == Some(key))
            });
        if changed || self.tab_reveal.is_some() {
            view.update(cx, |strip, cx| {
                if changed {
                    strip.tabs = self
                        .tabs
                        .iter()
                        .map(|key| Presentation {
                            key: key.clone(),
                            title: self.tab_title(key).to_owned(),
                            mark: self.tab_mark(key),
                            selected: self.selected.as_ref() == Some(key),
                        })
                        .collect();
                    strip.controls = controls;
                    strip.appearance = appearance;
                    strip.reveal.clone_from(&self.tab_reveal);
                }
                cx.notify();
            });
        }
        let mut style = StyleRefinement::default();
        style.size.width = Some(gpui::relative(1.).into());
        style.min_size.width = Some(px(0.).into());
        style.size.height = Some(px(theme::BAR).into());
        style.flex_shrink = Some(0.);
        AnyView::from(view).cached(style).into_any_element()
    }

    fn tab_title<'a>(&'a self, key: &'a Key) -> &'a str {
        self.listed(key).map_or_else(
            || crate::session::short(&key.1),
            ev_client::SessionInfo::display_title,
        )
    }

    fn tab_mark(&self, key: &Key) -> crate::attention::Mark {
        self.listed(key)
            .map_or(crate::attention::Mark::Quiet, |session| {
                crate::attention::mark(&key.0, session, Some(&self.seen))
            })
    }

    pub(super) fn tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let root = cx.entity().downgrade();
        crate::cards::drag_region("conversation-tabs")
            .debug_selector(|| "conversation-tabs".into())
            .flex()
            .items_center()
            .h(px(theme::BAR))
            .w_full()
            .flex_shrink_0()
            .min_w_0()
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::border())
            // leave native controls and the sidebar toggle reachable.
            .when(crate::layout::Panes::sidebar_width(cx) == 0., |strip| {
                strip.pl(px(112.))
            })
            .child(
                div()
                    .on_children_prepainted(move |_, _, cx| {
                        // a new handle needs its first viewport before it can
                        // reveal a tab. request one follow-up layout, not a timer.
                        let _ = root.update(cx, |root, cx| {
                            if let Some(key) = root.tab_reveal.take()
                                && root.selected.as_ref() == Some(&key)
                                && let Some(index) = root.tabs.iter().position(|tab| tab == &key)
                            {
                                root.tab_scroll.scroll_to_item(index);
                                cx.notify();
                            }
                        });
                    })
                    .id("conversation-tabs-scroll")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.tab_scroll)
                    .children(
                        self.tabs
                            .iter()
                            .enumerate()
                            .map(|(index, key)| self.conversation_tab(index, key, cx)),
                    ),
            )
    }

    fn conversation_tab(
        &self,
        index: usize,
        key: &Key,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let selected = self.selected.as_ref() == Some(key);
        let title = self.tab_title(key).to_owned();
        let mark = self.tab_mark(key);
        let select = key.clone();
        let close = key.clone();
        div()
            .id(("conversation-tab", index))
            .debug_selector(move || format!("conversation-tab-{index}"))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h_full()
            .min_w(px(120.))
            .max_w(px(240.))
            .flex_shrink_0()
            .border_r_1()
            .border_color(theme::border())
            .border_b_2()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::border()
            })
            .bg(if selected {
                theme::ground()
            } else {
                theme::panel()
            })
            .text_color(if selected {
                theme::text()
            } else {
                theme::muted()
            })
            .text_size(px(theme::SMALL))
            .cursor_pointer()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .hover(|tab| tab.bg(theme::hover()))
            .on_click(cx.listener(move |root, _, _, cx| root.select_tab(&select, cx)))
            .child(crate::attention::dot(mark, None))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(title)
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::faint())
                            .child(key.0.clone()),
                    ),
            )
            .child(
                div()
                    .id(("close-conversation-tab", index))
                    .debug_selector(move || format!("close-conversation-tab-{index}"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(20.))
                    .rounded_sm()
                    .hover(|button| button.bg(theme::selected()).text_color(theme::text()))
                    .tooltip(|_, cx| {
                        cx.new(|_| crate::cards::Tip("Close tab (keeps the conversation)"))
                            .into()
                    })
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |root, _, _, cx| {
                        cx.stop_propagation();
                        root.close_tab(&close, cx);
                    }))
                    .child(icons::icon(Icon::X, 12., theme::muted())),
            )
            .into_any_element()
    }

    pub(super) fn select_tab(&mut self, key: &Key, cx: &mut Context<Self>) {
        let client = self
            .client(&key.0)
            .or_else(|| self.clients.borrow().get(&key.0).cloned());
        if let Some(client) = client {
            self.select(key.0.clone(), key.1.clone(), client, cx);
        }
    }

    pub(super) fn cycle_tab(&mut self, backwards: bool, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            return;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|key| self.tabs.iter().position(|tab| tab == key));
        let index = match current {
            Some(index) if backwards => (index + self.tabs.len() - 1) % self.tabs.len(),
            Some(index) => (index + 1) % self.tabs.len(),
            None if backwards => self.tabs.len() - 1,
            None => 0,
        };
        let key = self.tabs[index].clone();
        self.select_tab(&key, cx);
        self.composer_focus = self.session.as_ref().map(gpui::Entity::entity_id);
    }

    pub(super) fn close_tab(&mut self, key: &Key, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab == key) else {
            return;
        };
        self.tabs.remove(index);
        if self.selected.as_ref() == Some(key) {
            self.selected = None;
            self.session = None;
            self.composer_focus = None;
            if let Some(next) = self
                .tabs
                .get(index.min(self.tabs.len().saturating_sub(1)))
                .cloned()
            {
                self.select_tab(&next, cx);
            } else {
                self.sync_focus(cx);
            }
        }
        // hidden local work still participates in quit and deletion safeguards.
        self.drop_hidden(None, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{attention::Seen, root::fixture};
    use gpui::TestAppContext;

    fn delayed_fork_server() -> (
        ev_client::Client,
        std::sync::mpsc::Sender<()>,
        std::thread::JoinHandle<Vec<Vec<u8>>>,
    ) {
        use std::io::{BufRead as _, BufReader, Read as _, Write as _};
        use std::time::Duration;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "viewer",
        );
        let (release, wait) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for index in 0..4 {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(_) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(err) => panic!("accept: {err}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                if index % 2 == 1 {
                    bodies.push(body);
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                let body = if index % 2 == 0 {
                    r#"{"api":6,"capabilities":["session-fork"]}"#
                } else if index == 1 {
                    continue;
                } else {
                    r#"{"id":"forked","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            bodies
        });
        (client, release, worker)
    }

    #[test]
    fn closed_source_keeps_delayed_fork_completion_and_retry_identity() {
        let (client, release, worker) = delayed_fork_server();
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root
        });
        let source_key = ("mac".into(), format!("{:032x}", 5));
        let other = ("mac".into(), format!("{:032x}", 6));
        release.send(()).unwrap();
        root.update(&mut cx, |root, cx| {
            root.ensure_tab(source_key.clone(), crate::bench_client(), cx);
            root.select_tab(&source_key, cx);
            root.session.as_ref().unwrap().update(cx, |view, cx| {
                view.set_fork_client(client);
                view.fork_from(123, cx);
            });
            root.select_tab(&other, cx);
            root.close_tab(&source_key, cx);
            assert!(root.retained.contains_key(&source_key));
            assert!(root.session_events.contains_key(&source_key));
        });
        cx.run_until_parked();
        release.send(()).unwrap();
        root.update(&mut cx, |root, cx| {
            assert_eq!(root.selected.as_ref(), Some(&other));
            assert!(root.notice.as_ref().unwrap().contains("again to retry"));
            assert!(
                root.tabs.contains(&source_key),
                "failed source must be reachable"
            );
            let source = root.retained[&source_key].clone();
            source.update(cx, |view, cx| view.fork_from(123, cx));
            root.close_tab(&source_key, cx);
        });
        cx.run_until_parked();
        let bodies = worker.join().unwrap();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0], bodies[1]);
        root.update(&mut cx, |root, _| {
            assert_eq!(root.selected.as_ref(), Some(&other));
            assert!(root.tabs.contains(&("mac".into(), "forked".into())));
            assert!(!root.retained.contains_key(&source_key));
            assert!(!root.session_events.contains_key(&source_key));
            assert!(root.composer_focus.is_none());
        });
    }

    #[test]
    fn closing_tabs_only_hides_conversations_and_releases_listeners() {
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            let keys: Vec<Key> = (5..8)
                .map(|id| ("mac".into(), format!("{id:032x}")))
                .collect();
            for key in &keys {
                root.select_tab(key, cx);
            }
            root.select_tab(&keys[1], cx);
            assert_eq!(root.tabs, keys);
            root.close_tab(&keys[1], cx);
            assert_eq!(root.selected.as_ref(), Some(&keys[2]));
            assert!(root.listed(&keys[1]).is_some());
            assert!(!root.session_events.contains_key(&keys[1]));
            assert!(!root.retained.contains_key(&keys[1]));
            root.close_tab(&keys[0], cx);
            assert_eq!(root.selected.as_ref(), Some(&keys[2]));
            root.close_tab(&keys[2], cx);
            assert!(root.selected.is_none());
            assert_eq!(root.tabs, Vec::<Key>::new());
            assert!(root.session_events.is_empty());
        });
    }

    #[test]
    fn inactive_creation_is_subscribed_without_taking_selection() {
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            let first = ("mac".into(), format!("{:032x}", 5));
            let second = ("mac".into(), format!("{:032x}", 6));
            root.select_tab(&first, cx);
            let source = root.session.clone().unwrap();
            root.select_tab(&second, cx);
            let request = crate::session::OpenSession {
                machine: "mac".into(),
                session: "new".into(),
            };
            source.update(cx, |_, cx| cx.emit(crate::session::NewSession(request)));
        });
        cx.run_until_parked();
        root.update(&mut cx, |root, cx| {
            assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 6))));
            let key = ("mac".into(), "new".into());
            assert!(root.tabs.contains(&key));
            assert!(root.session_events.contains_key(&key));
            assert!(root.composer_focus.is_none());
            // the same id on another machine is a different conversation.
            let client = root.client("mac").unwrap();
            root.ensure_tab(("peer".into(), "new".into()), client, cx);
            assert_eq!(root.tabs.len(), 4);
        });
    }
    #[gpui::test]
    fn closing_a_file_draft_keeps_quit_protection_and_reopening_reuses_it(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            root
        });
        root.update(cx, |root, cx| {
            let key = ("mac".into(), format!("{:032x}", 5));
            root.select_tab(&key, cx);
            let view = root.session.clone().unwrap();
            view.update(cx, crate::session::SessionView::stage_file_draft);
            root.close_tab(&key, cx);
            assert_eq!(root.tabs, Vec::<Key>::new());
            assert!(root.has_dirty_files(cx));
            assert!(root.keep_drafts(cx));
            assert!(root.session_events.is_empty());
            root.select_tab(&key, cx);
            assert_eq!(root.session.as_ref(), Some(&view));
            assert_eq!(root.session_events.len(), 1);
        });
    }

    #[gpui::test]
    fn selected_creation_opens_once_and_requests_composer_focus(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.take_listing(
                Ok(fixture::listing(std::iter::once(fixture::session(5)))),
                cx,
            );
            root
        });
        root.update(cx, |root, cx| {
            root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
            root.session.clone().unwrap().update(cx, |_, cx| {
                cx.emit(crate::session::NewSession(crate::session::OpenSession {
                    machine: "mac".into(),
                    session: "created".into(),
                }));
            });
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert_eq!(root.selected, Some(("mac".into(), "created".into())));
            assert_eq!(
                root.composer_focus,
                root.session.as_ref().map(gpui::Entity::entity_id)
            );
            let current = root.session.clone();
            root.open_new(
                &crate::session::OpenSession {
                    machine: "mac".into(),
                    session: "created".into(),
                },
                cx,
            );
            assert_eq!(root.session, current);
            assert_eq!(root.tabs.len(), 2);
            root.cycle_tab(true, cx);
            assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 5))));
            root.cycle_tab(false, cx);
            assert_eq!(root.session, current);
        });
    }
}
