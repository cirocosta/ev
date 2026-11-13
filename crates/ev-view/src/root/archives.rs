//! Archive navigation reuses session readers and the normal creation flow.

use ev_gui::{AppContext as _, Context};

use super::{Page, Root};
use crate::archives::{Action, Library, Record};

impl Root {
    pub(super) fn archive_records(&self) -> Vec<Record> {
        let all = self.entries_by_update();
        let forest = super::ancestry::Forest::new(&all, &self.seen);
        let mut unique = std::collections::HashSet::new();
        let mut records: Vec<_> = all
            .iter()
            .copied()
            .filter(|&entry| {
                let inherited = forest
                    .as_ref()
                    .and_then(|f| f.find(entry).map(|i| f.gone(i)))
                    .unwrap_or(false);
                (super::archived(entry.1) || entry.1.review.is_some() || inherited)
                    && unique.insert((entry.0, entry.1.id.as_str()))
            })
            .map(|(machine, session)| Record {
                machine: machine.to_string(),
                session: session.clone(),
                offline: self.stale(machine),
            })
            .collect();
        records.sort_by(|a, b| {
            b.session
                .updated
                .cmp(&a.session.updated)
                .then_with(|| a.session.id.cmp(&b.session.id))
        });
        records
    }

    pub(super) fn show_archive(
        &mut self,
        selected: Option<crate::SessionKey>,
        cx: &mut Context<Self>,
    ) {
        let records = self.archive_records();
        let page = match &self.archive_library {
            Some(page) => {
                page.update(cx, |page, cx| {
                    page.refresh(records, cx);
                    if let Some(key) = selected {
                        page.select(key, cx);
                    }
                });
                page.clone()
            }
            None => cx.new(|cx| Library::new(records, selected, cx)),
        };
        self.archive_library = Some(page.clone());
        let events = vec![
            cx.subscribe(&page, |root, _, action: &Action, cx| match action {
                Action::Close => root.dismiss_page(cx),
                Action::Open {
                    machine,
                    id,
                    timeline,
                } => root.open_archived_record(machine, id, *timeline, cx),
                Action::Context(seed) => {
                    root.show_directory(cx);
                    if let Some(page) = &root.directory_session {
                        page.update(cx, |page, cx| page.seed_context(seed, cx));
                    }
                }
                Action::Review { machine, id } => {
                    root.begin_archive_review(&(machine.clone(), id.clone()), cx);
                }
                Action::Delete(keys) => root.prepare_delete(keys.clone(), cx),
            }),
        ];
        self.show_page(Page::Archive(page), events, cx);
    }

    /// Every route back to the page refreshes it, so a hidden library waits.
    pub(super) fn refresh_archive_page(&self, cx: &mut Context<Self>) {
        let Some(Page::Archive(page)) = &self.page else {
            return;
        };
        let records = self.archive_records();
        page.update(cx, |page, cx| page.refresh(records, cx));
    }

    pub(super) fn open_archived_record(
        &mut self,
        machine: &str,
        id: &str,
        timeline: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.leave_archive_review(cx) {
            return;
        }
        let Some(client) = self.client(machine) else {
            return;
        };
        self.navigate_session(&(machine.into(), id.into()), &client, cx);
        if let Some(session) = &self.session {
            session.update(
                cx,
                if timeline {
                    crate::session::SessionView::show_timeline
                } else {
                    crate::session::SessionView::show_record
                },
            );
        }
        self.sync_focus(cx);
        self.mark_shown(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[ev_gui::test]
    fn navigation_regression_review_keeps_sidebar_chrome_clear(cx: &mut ev_gui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| {
            let mut root = crate::root::fixture::root(
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            root.show_archive(None, cx);
            root.archive_review = Some(cx.new(|cx| {
                crate::archive_review::Review::new("Review archive", "Summary", None, 1, cx)
            }));
            root
        });
        cx.simulate_resize(ev_gui::size(ev_gui::px(720.), ev_gui::px(500.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let review = cx.debug_bounds("archive-review").unwrap();
        assert!(
            review.left() >= ev_gui::px(crate::layout::SIDEBAR),
            "review must keep the native controls in the sidebar: {review:?}"
        );
        assert!(cx.debug_bounds("sidebar-toggle").is_some());
    }

    #[ev_gui::test]
    fn library_navigation_preserves_the_saved_sidebar(cx: &mut ev_gui::TestAppContext) {
        let mut panes = crate::layout::Panes::default();
        panes.sidebar = 350.;
        cx.update(|cx| cx.set_global(panes.clone()));
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = crate::root::fixture::root(
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            root.show_archive(None, cx);
            root
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(cx.debug_bounds("main-page").unwrap().left(), ev_gui::px(0.));
        assert!(cx.debug_bounds("sidebar-toggle").is_none());
        cx.update(|_, cx| assert_eq!(crate::layout::Panes::of(cx), panes));
        let back = cx.debug_bounds("archive-back").unwrap();
        cx.simulate_click(back.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(!matches!(root.page, Some(Page::Archive(_))));
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            assert_eq!(crate::layout::Panes::of(cx), panes);
        });
        assert!(cx.debug_bounds("sidebar-toggle").is_some());
    }

    #[ev_gui::test]
    fn archived_owner_keeps_delegated_history_reachable(cx: &mut ev_gui::TestAppContext) {
        let parent = super::super::fixture::session(5);
        let mut child = super::super::fixture::session(7);
        child.parent = Some(ev_protocol::Parent {
            session: parent.id.clone(),
            machine: "mac".into(),
            call: "c".into(),
        });
        let mut fork = super::super::fixture::session(9);
        fork.status = "idle".into();
        child.status = "idle".into();
        fork.fork = Some(ev_protocol::Fork {
            session: parent.id.clone(),
            seq: 3,
        });
        let mut parent = parent;
        parent.status = "closed".into();
        let child_id = child.id.clone();
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = crate::root::fixture::root(
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(
                [parent, child, fork].into_iter(),
            ));
            root.show_archive(None, cx);
            root
        });
        cx.simulate_resize(ev_gui::size(ev_gui::px(1400.), ev_gui::px(900.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let row = cx
            .debug_bounds("archive-record/00000000000000000000000000000007")
            .expect("owned child is in Archives");
        assert!(
            cx.debug_bounds("archive-record/00000000000000000000000000000009")
                .is_none()
        );
        cx.simulate_click(row.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let open = cx.debug_bounds("archive-full-record").unwrap();
        cx.simulate_click(open.center(), ev_gui::Modifiers::default());
        root.read_with(cx, |root, _| {
            assert_eq!(root.selected, Some(("mac".into(), child_id)));
        });
    }

    #[ev_gui::test]
    fn full_record_closes_timeline_and_discards_review(cx: &mut ev_gui::TestAppContext) {
        let root = cx.new(|cx| {
            crate::root::fixture::root(
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(cx, |root, cx| {
            let session = super::super::fixture::session(5);
            let key = ("mac".to_string(), session.id.clone());
            root.machines = Ok(super::super::fixture::listing(std::iter::once(session)));
            root.begin_archive_review(&key, cx);
            root.open_archived_record(&key.0, &key.1, true, cx);
            root.open_archived_record(&key.0, &key.1, false, cx);
            assert!(
                root.session
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .flame_model()
                    .is_none(),
                "Full record must close the timeline"
            );
            assert!(root.archive_review.is_none());
        });
    }

    #[ev_gui::test]
    fn navigation_discards_pending_review_and_next_archive_is_fresh(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let root = cx.new(|cx| {
            crate::root::fixture::root(
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(cx, |root, cx| {
            let key = ("mac".to_string(), super::super::fixture::session(5).id);
            let other = ("mac".to_string(), super::super::fixture::session(6).id);
            root.machines = Ok(super::super::fixture::listing(
                (5..7).map(super::super::fixture::session),
            ));
            for navigation in 0..7 {
                root.begin_archive_review(&key, cx);
                let previous = root.archive_review.clone().unwrap();
                previous.update(cx, |review, cx| {
                    review
                        .summary
                        .update(cx, |editor, cx| editor.set_text("unsaved draft", cx));
                });
                // a review is an operation: history waits for it to resolve.
                root.traverse_history(super::super::workbench::Direction::Previous, cx);
                assert_eq!(root.archive_review.as_ref(), Some(&previous));
                match navigation {
                    0 => root.request_settings(cx),
                    1 => root.select_tab(&key, cx),
                    2 => root.select_tab(&other, cx),
                    3 => root.show_archive(None, cx),
                    4 => root.show_work_projects(cx),
                    5 => root.dismiss_page(cx),
                    _ => root.close_selected_tab(cx),
                }
                assert!(root.archive_review.is_none(), "navigation {navigation}");
                assert!(root.archive_review_key.is_none());
                root.begin_archive_review(&key, cx);
                let fresh = root.archive_review.as_ref().unwrap();
                assert_ne!(fresh, &previous);
                assert_ne!(fresh.read(cx).summary.read(cx).text(), "unsaved draft");
            }
        });
    }

    #[ev_gui::test]
    fn navigation_cannot_detach_inflight_archive(cx: &mut ev_gui::TestAppContext) {
        let root = cx.new(|cx| {
            crate::root::fixture::root(
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(cx, |root, cx| {
            let key = ("mac".to_string(), super::super::fixture::session(5).id);
            let other = ("mac".to_string(), super::super::fixture::session(6).id);
            root.machines = Ok(super::super::fixture::listing(
                (5..7).map(super::super::fixture::session),
            ));
            root.select_tab(&key, cx);
            // no event subscription: keep a deterministic in-flight request.
            let review =
                cx.new(|cx| crate::archive_review::Review::new("Chat", "Summary", None, 1, cx));
            root.archive_review = Some(review.clone());
            root.archive_review_key = Some(key.clone());
            review.update(cx, crate::archive_review::Review::submit);
            assert!(review.read(cx).working());
            root.request_settings(cx);
            root.select_tab(&other, cx);
            root.open_archived_record(&other.0, &other.1, false, cx);
            root.show_archive(None, cx);
            root.traverse_history(super::super::workbench::Direction::Previous, cx);
            root.close_selected_tab(cx);
            root.begin_archive_review(&other, cx);
            assert!(!root.settings.visible);
            assert!(root.page.is_none());
            assert_eq!(root.selected, Some(key.clone()));
            assert!(root.tabs.contains(&key));
            assert_eq!(root.archive_review.as_ref(), Some(&review));
            assert_eq!(root.archive_review_key, Some(key));
        });
    }

    #[ev_gui::test]
    fn background_tab_eviction_preserves_archive_review(cx: &mut ev_gui::TestAppContext) {
        for working in [false, true] {
            let root = cx.new(|cx| {
                crate::root::fixture::root(
                    crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                    cx,
                )
            });
            let key = |id| (String::from("mac"), super::super::fixture::session(id).id);
            let (source, review) = root.update(cx, |root, cx| {
                root.machines = Ok(super::super::fixture::listing(
                    (5..30).map(super::super::fixture::session),
                ));
                for id in 5..17 {
                    root.select_tab(&key(id), cx);
                }
                root.select_tab(&key(5), cx);
                assert_eq!(root.tabs.len(), super::super::tabs::MAX_TABS);
                let review =
                    cx.new(|cx| crate::archive_review::Review::new("Chat", "Summary", None, 1, cx));
                review.update(cx, |review, cx| {
                    review.summary.update(cx, |editor, cx| {
                        editor.set_text("unsaved review", cx);
                    });
                    if working {
                        review.submit(cx);
                    }
                });
                root.archive_review = Some(review.clone());
                root.archive_review_key = Some(key(5));
                (root.retained[&key(5)].clone(), review)
            });
            source.update(cx, |_, cx| {
                cx.emit(crate::session::CompanionCreated {
                    session: crate::session::OpenSession {
                        machine: "mac".into(),
                        session: key(20).1,
                    },
                    dock: false,
                });
            });
            cx.run_until_parked();
            root.update(cx, |root, cx| {
                assert_eq!(root.tabs.len(), super::super::tabs::MAX_TABS);
                assert!(root.tabs.contains(&key(20)));
                assert_eq!(root.archive_review.as_ref(), Some(&review));
                assert_eq!(root.archive_review_key, Some(key(5)));
                assert_eq!(review.read(cx).summary.read(cx).text(), "unsaved review");
                assert_eq!(review.read(cx).working(), working);
            });
        }
    }

    #[ev_gui::test]
    fn archive_review_allows_quit_unless_request_is_inflight(cx: &mut ev_gui::TestAppContext) {
        let root = cx.new(|cx| {
            crate::root::fixture::root(
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(cx, |root, cx| {
            let review =
                cx.new(|cx| crate::archive_review::Review::new("Chat", "Suggested", None, 1, cx));
            review.update(cx, |review, cx| {
                review
                    .summary
                    .update(cx, |editor, cx| editor.set_text("My edited summary", cx));
            });
            root.archive_review = Some(review.clone());
            for close_window in [false, true] {
                assert!(
                    !root.keep_window_open(close_window, cx),
                    "unsubmitted review must allow quitting or closing the window"
                );
            }
            review.update(cx, crate::archive_review::Review::submit);
            for close_window in [false, true] {
                assert!(
                    root.keep_window_open(close_window, cx),
                    "in-flight archive must block quitting or closing the window"
                );
            }
            assert_eq!(root.archive_review.as_ref(), Some(&review));
        });
    }
}
