//! Archive navigation reuses session readers and the normal creation flow.

use gpui::{AppContext as _, Context};

use super::{Page, Root};
use crate::archives::{Action, Library, Record};

impl Root {
    fn archive_records(&self) -> Vec<Record> {
        let mut records: Vec<_> = self
            .machines
            .as_ref()
            .ok()
            .into_iter()
            .flatten()
            .flat_map(|machine| {
                machine
                    .sessions
                    .as_ref()
                    .ok()
                    .into_iter()
                    .flatten()
                    .filter(|s| super::archived(s) || s.review.is_some())
                    .map(|s| Record {
                        machine: machine.server.machine.clone(),
                        session: s.clone(),
                        offline: machine.stale.is_some(),
                    })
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
        selected: Option<(String, String)>,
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
            }),
        ];
        self.show_page(Page::Archive(page), events, cx);
    }

    pub(super) fn refresh_archive_page(&self, cx: &mut Context<Self>) {
        if let Some(page) = &self.archive_library {
            let records = self.archive_records();
            page.update(cx, |page, cx| page.refresh(records, cx));
        }
    }

    pub(super) fn open_archived_record(
        &mut self,
        machine: &str,
        id: &str,
        timeline: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client(machine) else {
            return;
        };
        self.hide_settings(cx);
        self.select(machine.into(), id.into(), &client, cx);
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

    #[gpui::test]
    fn full_record_closes_timeline_without_replacing_review(cx: &mut gpui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(cx, |root, cx| {
            let session = super::super::fixture::session(5);
            let key = ("mac".to_string(), session.id.clone());
            root.machines = Ok(super::super::fixture::listing(std::iter::once(session)));
            root.begin_archive_review(&key, cx);
            let review = root.archive_review.clone();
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
            assert_eq!(root.archive_review, review);
        });
    }

    #[gpui::test]
    fn archive_review_follows_target_and_preserves_inspection(cx: &mut gpui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(cx, |root, cx| {
            let key = ("machine".into(), "session".into());
            root.archive_review =
                Some(cx.new(|cx| crate::archive_review::Review::new("Chat", "Draft", None, 1, cx)));
            root.archive_review_key = Some(key.clone());
            root.archive_presentation = crate::root::archive_review::Presentation::Reviewing;
            root.selected = Some(key);
            assert!(root.archive_review_visible());
            root.archive_presentation = crate::root::archive_review::Presentation::Inspecting;
            assert!(!root.archive_review_visible());
            root.archive_presentation = crate::root::archive_review::Presentation::Reviewing;
            root.selected = Some(("machine".into(), "other".into()));
            assert!(
                !root.archive_review_visible(),
                "navigation must not show a review for another session"
            );
            assert!(
                root.archive_review.is_some(),
                "navigation must preserve the draft"
            );
            let review = root.archive_review.clone();
            root.show_archive(None, cx);
            assert!(matches!(root.page, Some(Page::Archive(_))));
            assert!(
                !root.archive_review_visible(),
                "opening the library must not resume a suspended review"
            );
            assert_eq!(root.archive_review, review);
        });
    }

    #[gpui::test]
    fn archive_regression_review_drafts_and_inflight_requests_block_quit(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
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
            assert!(
                root.keep_drafts(cx),
                "edited archive review must block quitting"
            );
            review.update(cx, crate::archive_review::Review::submit);
            assert!(
                root.keep_drafts(cx),
                "in-flight archive must block quitting"
            );
            assert_eq!(root.archive_review.as_ref(), Some(&review));
        });
    }
}
