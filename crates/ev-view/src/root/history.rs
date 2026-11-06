//! Window visits retain pages, not old workbench layouts.

use std::rc::Rc;

use ev_gui::{Context, ParentElement, Styled, Subscription, div, prelude::*, px};

use super::workbench::Direction;
use super::{Key, Page, Root};

const LIMIT: usize = 32;

#[derive(Clone)]
pub(super) enum Destination {
    Home,
    /// the directory form: Back shows the live page the window refreshes,
    /// never a replaced one kept alive by history.
    Directory,
    Machine(String),
    Memory(String),
    Session(Key),
    Setup(String),
    Page(Page, Rc<Vec<Subscription>>),
}

#[derive(Clone)]
struct Visit {
    destination: Destination,
    settings: bool,
}

#[derive(Default)]
pub(super) struct History {
    back: Vec<Visit>,
    forward: Vec<Visit>,
    pub(super) restoring: bool,
}

impl History {
    pub(super) fn page_events(&self, id: ev_gui::EntityId) -> Option<Rc<Vec<Subscription>>> {
        self.back.iter().chain(&self.forward).find_map(|visit| {
            if let Destination::Page(page, events) = &visit.destination
                && page.view().entity_id() == id
            {
                Some(events.clone())
            } else {
                None
            }
        })
    }
}

impl Root {
    pub(super) fn navigation_controls(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let mut controls = div()
            .debug_selector(|| "window-navigation".into())
            .flex()
            .items_center()
            .gap_1();
        for (direction, label) in [(Direction::Previous, "←"), (Direction::Next, "→")] {
            let available = self.history_available(direction)
                && self.archive_review.is_none()
                && self.connection.is_none();
            controls = controls.child(
                crate::cards::clickable(match direction {
                    Direction::Next => "navigation-forward",
                    Direction::Previous => "navigation-back",
                })
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .text_color(if available {
                    crate::theme::muted()
                } else {
                    crate::theme::faint()
                })
                .when(available, |button| {
                    button
                        .hover(|button| button.bg(crate::theme::hover()))
                        .on_click(
                            cx.listener(move |root, _, _, cx| root.traverse_history(direction, cx)),
                        )
                })
                .tooltip(move |_, cx| {
                    cx.new(|_| {
                        crate::cards::Tip(match direction {
                            Direction::Next => "Forward (Cmd-])",
                            Direction::Previous => "Back (Cmd-[)",
                        })
                    })
                    .into()
                })
                .child(label),
            );
        }
        controls.child(
            crate::cards::clickable("navigation-home")
                .px_2()
                .py_1()
                .rounded_md()
                .text_sm()
                .text_color(crate::theme::muted())
                .hover(|button| button.bg(crate::theme::hover()))
                .on_click(cx.listener(|root, _, _, cx| root.show_new_session(cx)))
                .child("Home"),
        )
    }

    fn visit(&self, cx: &ev_gui::App) -> Visit {
        let destination = match &self.page {
            Some(Page::NewSession(_)) => Destination::Home,
            Some(Page::Directory(_)) => Destination::Directory,
            Some(Page::Machine(page)) => Destination::Machine(page.read(cx).machine.clone()),
            Some(Page::Memory(page)) => Destination::Memory(page.read(cx).key.clone()),
            Some(Page::Starting(view)) => self
                .setups
                .iter()
                .find(|setup| setup.view == *view)
                .map_or(Destination::Home, |setup| {
                    Destination::Setup(setup.id.clone())
                }),
            Some(page) => Destination::Page(page.clone(), self.page_events.clone()),
            None => self
                .selected
                .clone()
                .map_or(Destination::Home, Destination::Session),
        };
        Visit {
            destination,
            settings: self.settings.visible,
        }
    }

    /// Runs `act` as a consequence of another action: what it selects is
    /// no visit of its own.
    pub(super) fn without_visits<R>(&mut self, act: impl FnOnce(&mut Self) -> R) -> R {
        let restoring = std::mem::replace(&mut self.history.restoring, true);
        let out = act(self);
        self.history.restoring = restoring;
        out
    }

    pub(super) fn remember_navigation(&mut self, cx: &ev_gui::App) {
        if self.history.restoring {
            return;
        }
        let visit = self.visit(cx);
        if self.history.back.len() == LIMIT {
            self.history.back.remove(0);
        }
        self.history.back.push(visit);
        self.history.forward.clear();
    }

    pub(super) fn complete_setup_visit(&mut self, id: &str, key: &Key) {
        for visit in self
            .history
            .back
            .iter_mut()
            .chain(&mut self.history.forward)
        {
            if matches!(&visit.destination, Destination::Setup(setup) if setup == id) {
                visit.destination = Destination::Session(key.clone());
            }
        }
    }

    pub(super) fn dismiss_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings.visible
            && self
                .history
                .back
                .last()
                .is_some_and(|visit| !visit.settings)
        {
            // settings overlays its retained destination; closing needs no reconstruction.
            let current = self.visit(cx);
            self.history.forward.push(current);
            self.history.back.pop();
        }
        self.hide_settings(cx);
    }

    pub(super) fn history_available(&self, direction: Direction) -> bool {
        !self.history_stack(direction).is_empty()
    }

    fn history_stack(&self, direction: Direction) -> &[Visit] {
        match direction {
            Direction::Next => &self.history.forward,
            Direction::Previous => &self.history.back,
        }
    }

    pub(super) fn traverse_history(&mut self, direction: Direction, cx: &mut Context<Self>) {
        // operation surfaces own their explicit cancel/resolve actions.
        if self.connection.is_some()
            || self.archive_review.is_some()
            || !self.history_available(direction)
        {
            return;
        }
        let available =
            self.history_stack(direction)
                .last()
                .is_some_and(|visit| match &visit.destination {
                    Destination::Session(key) => self.client_for(&key.0).is_some(),
                    Destination::Machine(name) => self.machines.as_ref().is_ok_and(|machines| {
                        machines
                            .iter()
                            .any(|machine| machine.server.machine == *name)
                    }),
                    Destination::Memory(_) => self
                        .machines
                        .as_ref()
                        .is_ok_and(|machines| machines.iter().any(|machine| machine.server.local)),
                    _ => true,
                });
        if !available {
            self.report(
                "info",
                "Destination unavailable",
                "Reconnect the machine before returning to this destination",
                cx,
            );
            return;
        }
        let current = self.visit(cx);
        let (from, to) = match direction {
            Direction::Next => (&mut self.history.forward, &mut self.history.back),
            Direction::Previous => (&mut self.history.back, &mut self.history.forward),
        };
        let target = from.pop().expect("available visit");
        to.push(current);
        self.without_visits(|root| root.restore(target, cx));
        cx.notify();
    }

    fn restore(&mut self, target: Visit, cx: &mut Context<Self>) {
        self.hide_settings(cx);
        match target.destination {
            Destination::Home => self.show_new_session(cx),
            Destination::Directory => self.show_directory(cx),
            Destination::Machine(name) => self.show_machine(&name, cx),
            Destination::Memory(key) => self.show_memory(&key, cx),
            Destination::Session(key) => self.select_tab(&key, cx),
            Destination::Setup(id) => {
                if self.setups.iter().any(|setup| setup.id == id) {
                    self.show_setup(&id, cx);
                } else {
                    self.show_new_session(cx);
                }
            }
            Destination::Page(page, events) => {
                self.show_page(page, Vec::new(), cx);
                self.page_events = events;
                self.refresh_machine_page(cx);
                self.refresh_archive_page(cx);
            }
        }
        if target.settings {
            self.request_settings(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{attention::Seen, root::fixture};
    use ev_gui::TestAppContext;

    #[test]
    fn history_traverses_visits_without_replacing_tabs() {
        let mut cx = TestAppContext::single();
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            let key = |id| ("mac".into(), format!("{id:032x}"));
            let a = key(5);
            let b = key(6);
            let c = key(7);
            root.select_tab(&a, cx);
            root.select_tab(&b, cx);
            let tabs = root.tabs.clone();
            root.traverse_history(Direction::Previous, cx);
            assert_eq!(root.selected.as_ref(), Some(&a));
            assert_eq!(root.tabs, tabs);
            root.traverse_history(Direction::Next, cx);
            assert_eq!(root.selected.as_ref(), Some(&b));
            root.traverse_history(Direction::Previous, cx);
            root.select_tab(&c, cx);
            assert!(!root.history_available(Direction::Next));
            let count = root.history.back.len();
            root.select_tab(&c, cx);
            assert_eq!(
                root.history.back.len(),
                count,
                "same destination is not a visit"
            );
        });
    }

    #[test]
    fn explicit_archive_reentry_reuses_its_action_handlers() {
        let mut cx = TestAppContext::single();
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..6).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            root.show_archive(None, cx);
            let original = root.page_events.clone();
            root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
            root.show_archive(None, cx);
            assert!(Rc::ptr_eq(&root.page_events, &original));
            root.traverse_history(Direction::Previous, cx);
            root.traverse_history(Direction::Next, cx);
            assert!(Rc::ptr_eq(&root.page_events, &original));
        });
    }

    #[test]
    fn hidden_archive_catches_up_when_shown_again() {
        let mut cx = TestAppContext::single();
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root
        });
        // every third fixture session is closed: 6, 9, 12 and 15.
        let upto = |end| Ok(fixture::listing((5..end).map(fixture::session)));
        root.update(&mut cx, |root, cx| {
            let live = ("mac".into(), format!("{:032x}", 5));
            root.show_archive(None, cx);
            let library = root.archive_library.clone().unwrap();
            assert_eq!(library.read(cx).listed(), 1);
            root.select_tab(&live, cx);
            root.take_listing(upto(10), cx);
            assert_eq!(library.read(cx).listed(), 1, "a hidden library waits");
            root.traverse_history(Direction::Previous, cx);
            assert_eq!(library.read(cx).listed(), 2, "history restores it fresh");
            root.select_tab(&live, cx);
            root.take_listing(upto(13), cx);
            root.show_archive(None, cx);
            assert_eq!(library.read(cx).listed(), 3, "reentry shows it fresh");
            root.request_settings(cx);
            root.take_listing(upto(16), cx);
            assert_eq!(library.read(cx).listed(), 4, "settings leaves it behind");
        });
    }

    #[test]
    fn directory_visits_return_to_the_live_page() {
        let mut cx = TestAppContext::single();
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..6).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            let session = ("mac".into(), format!("{:032x}", 5));
            root.show_directory(cx);
            let replaced = root.directory_session.clone().unwrap();
            root.select_tab(&session, cx);
            // an untouched form is replaced by a fresh one.
            root.show_directory(cx);
            assert_ne!(root.directory_session.as_ref(), Some(&replaced));
            root.select_tab(&session, cx);
            for _ in 0..3 {
                root.traverse_history(Direction::Previous, cx);
            }
            let Some(Page::Directory(shown)) = &root.page else {
                panic!("back must return to the directory form");
            };
            // refresh_directory_places reaches only the tracked form.
            assert_eq!(root.directory_session.as_ref(), Some(shown));
            assert_ne!(shown, &replaced);
            assert!(
                root.history.page_events(replaced.entity_id()).is_none(),
                "history must not keep the replaced form's handlers"
            );
        });
    }

    #[test]
    fn completed_setup_replaces_both_history_branches() {
        let mut history = History::default();
        let setup = || Visit {
            destination: Destination::Setup("attempt".into()),
            settings: false,
        };
        history.back.push(setup());
        history.forward.push(setup());
        let mut cx = TestAppContext::single();
        let root = cx.new(|cx| fixture::root(Seen::new(fixture::at(150)), cx));
        root.update(&mut cx, |root, _| {
            root.history = history;
            let key = ("mac".into(), "session".into());
            root.complete_setup_visit("attempt", &key);
            for visit in root.history.back.iter().chain(&root.history.forward) {
                assert!(
                    matches!(&visit.destination, Destination::Session(target) if target == &key)
                );
            }
            assert!(root.selected.is_none(), "completion does not navigate");
        });
    }
}
