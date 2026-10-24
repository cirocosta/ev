//! Captures a tree once, then archives leaves before their owners off the UI thread.
use super::card::Act;
use super::{Key, Root};
use crate::archive_review::{Review, ReviewEvent};
use ev_client::{ArchiveReview, Client};
use gpui::{AppContext as _, Context, Entity, Focusable as _};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Presentation {
    Suspended,
    Reviewing,
    Inspecting,
}

#[derive(Clone)]
struct Target {
    key: Key,
    client: Client,
    claim: bool,
}

struct Outcome {
    key: Key,
    result: Result<(), ev_client::Error>,
    stored: Option<ev_client::SessionInfo>,
}

#[derive(Default)]
struct Applied {
    failures: Vec<String>,
    completed: Vec<Key>,
    dirty_keys: Vec<Key>,
    stored_review: Option<ArchiveReview>,
    owner_known: bool,
}

impl Applied {
    fn failed(&mut self, key: &Key, error: &ev_client::Error) {
        if error.code() == Some("workspace_dirty") {
            self.dirty_keys.push(key.clone());
        }
        self.failures
            .push(format!("{} / {}: {error}", key.0, key.1));
    }
}

impl Target {
    fn archive(self, owner: Option<&Key>, review: &ArchiveReview, force: bool) -> Outcome {
        let result = self.send(owner, review, force);
        // a failed response cannot tell whether approval reached the journal.
        let stored = if Some(&self.key) == owner && result.is_err() {
            self.client
                .list()
                .ok()
                .and_then(|sessions| sessions.into_iter().find(|s| s.id == self.key.1))
        } else {
            None
        };
        Outcome {
            key: self.key,
            result,
            stored,
        }
    }

    fn send(
        &self,
        owner: Option<&Key>,
        review: &ArchiveReview,
        force: bool,
    ) -> Result<(), ev_client::Error> {
        if self.claim {
            self.client.claim(&self.key.1)?;
        }
        if Some(&self.key) == owner {
            self.client.archive_review(&self.key.1, review, force)
        } else {
            self.client.archive(&self.key.1, false, force)
        }
    }
}

impl Root {
    fn reconcile_archive_readback(&mut self, key: &Key, stored: ev_client::SessionInfo) {
        if let Some(session) = self.listed_mut(key) {
            *session = stored;
        }
    }

    pub(super) fn archive_review_visible(&self) -> bool {
        self.archive_review.is_some()
            && !self.settings.visible
            && self.archive_presentation == Presentation::Reviewing
            && (self.selected == self.archive_review_key
                || matches!(self.page, Some(super::Page::Archive(_))))
    }

    pub(super) fn resume_archive_review(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.archive_review_key.clone() else {
            return;
        };
        self.open_archived_record(&key.0, &key.1, false, cx);
        self.archive_presentation = Presentation::Reviewing;
        if let Some(view) = &self.archive_review {
            view.update(cx, |view, cx| {
                view.needs_focus = true;
                cx.notify();
            });
        }
        cx.notify();
    }

    fn restore_archive_focus(&mut self, cx: &mut Context<Self>) {
        self.focus_composer(cx);
        if self.session.is_none() {
            let focus = match &self.page {
                Some(super::Page::Archive(page)) => page.read(cx).focus_handle(cx),
                _ => self.focus.clone(),
            };
            cx.defer(move |cx| {
                if let Some(window) = cx.active_window() {
                    let _ = window.update(cx, |_, window, _| window.focus(&focus));
                }
            });
        }
    }

    pub(super) fn begin_archive_review(&mut self, key: &Key, cx: &mut Context<Self>) {
        if self.archive_review.is_some() {
            self.resume_archive_review(cx);
            return;
        }
        let Some(session) = self.listed(key).cloned() else {
            return;
        };
        let tree = self.archive_tree(key);
        let mut targets = Vec::new();
        for (key, session) in tree.into_iter().rev() {
            let Some(client) = self.client(&key.0) else {
                self.report(
                    "failed",
                    "Could not archive",
                    "A machine is unavailable. Refresh and try again.",
                    cx,
                );
                return;
            };
            let claim = !session.controller.is_empty() && session.controller != client.id();
            targets.push(Target { key, client, claim });
        }
        let suggestion = session.label.as_ref().map_or("", |l| l.summary.as_str());
        let view = cx.new(|cx| {
            Review::new(
                session.display_title(),
                suggestion,
                session.review.clone(),
                targets.len(),
                cx,
            )
        });
        let owner = key.clone();
        cx.subscribe(&view, move |root, view, event, cx| {
            if root.archive_review.as_ref() != Some(&view) {
                return;
            }
            root.archive_review_event(&view, &owner, &targets, event, cx);
        })
        .detach();
        self.menu = None;
        self.hide_card(cx);
        let suggest = session.review.is_none() && suggestion.trim().is_empty();
        self.archive_review = Some(view.clone());
        self.archive_review_key = Some(key.clone());
        self.hide_settings(cx);
        if !matches!(self.page, Some(super::Page::Archive(_))) {
            self.open_archived_record(&key.0, &key.1, false, cx);
        }
        self.archive_presentation = Presentation::Reviewing;
        if suggest {
            view.update(cx, Review::refresh);
        }
        cx.notify();
    }
    fn inspect_archive_workspace(
        &mut self,
        view: &Entity<Review>,
        owner: &Key,
        cx: &mut Context<Self>,
    ) {
        let target = view.read(cx).dirty_keys.first().unwrap_or(owner).clone();
        if self.client(&target.0).is_none() {
            self.report(
                "failed",
                "Could not inspect workspace",
                "The owning machine is unavailable. Reconnect and try again.",
                cx,
            );
            return;
        }
        self.open_archived_record(&target.0, &target.1, false, cx);
        if let Some(session) = &self.session {
            session.update(cx, crate::session::SessionView::show_files_tab);
        }
        self.mark_archive_inspection(cx);
    }

    fn mark_archive_inspection(&mut self, cx: &mut Context<Self>) {
        self.archive_presentation = Presentation::Inspecting;
        let focus = self.archive_return_focus.clone();
        cx.defer(move |cx| {
            if let Some(window) = cx.active_window() {
                let _ = window.update(cx, |_, window, _| window.focus(&focus));
            }
        });
    }

    fn archive_review_event(
        &mut self,
        view: &Entity<Review>,
        owner: &Key,
        targets: &[Target],
        event: &ReviewEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            ReviewEvent::Cancel => {
                if !view.read(cx).working() {
                    self.archive_review = None;
                    self.archive_review_key = None;
                    self.archive_presentation = Presentation::Suspended;
                    self.restore_archive_focus(cx);
                    cx.notify();
                }
            }
            ReviewEvent::Open { timeline } => {
                self.open_archived_record(&owner.0, &owner.1, *timeline, cx);
                self.mark_archive_inspection(cx);
            }
            ReviewEvent::InspectChanges => self.inspect_archive_workspace(view, owner, cx),
            ReviewEvent::Refresh => Self::refresh_archive_suggestion(view, targets, cx),
            ReviewEvent::Submit { review, force } => Self::send_archive_review(
                view.clone(),
                targets.to_vec(),
                review.clone(),
                *force,
                cx,
            ),
        }
    }

    fn refresh_archive_suggestion(
        view: &Entity<Review>,
        targets: &[Target],
        cx: &mut Context<Self>,
    ) {
        let Some(target) = targets.last().cloned() else {
            return;
        };
        let original = view.read(cx).summary.read(cx).text().to_string();
        let view = view.downgrade();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    target
                        .client
                        .refresh_label(&target.key.1)
                        .map(|l| l.summary)
                        .map_err(|e| e.to_string())
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                let Some(view) = view
                    .upgrade()
                    .filter(|v| root.archive_review.as_ref() == Some(v))
                else {
                    return;
                };
                view.update(cx, |v, cx| v.refreshed(&original, result, cx));
            });
        })
        .detach();
    }
    fn archive_completed(
        &mut self,
        key: &Key,
        review: Option<&ArchiveReview>,
        cx: &mut Context<Self>,
    ) {
        self.applied(key, &Act::Archive, cx);
        if let Some(session) = self.listed_mut(key) {
            session.archive = Some(ev_client::Archive {
                keep_workspace: false,
                complete: true,
            });
            if let Some(review) = review {
                session.review = Some(review.clone());
            }
        }
    }

    fn apply_archive_outcomes(
        &mut self,
        outcomes: Vec<Outcome>,
        owner: Option<&Key>,
        review: &ArchiveReview,
        cx: &mut Context<Self>,
    ) -> Applied {
        let mut applied = Applied::default();
        for Outcome {
            key,
            result,
            stored,
        } in outcomes
        {
            if let Some(stored) = stored {
                applied.owner_known = true;
                applied.stored_review.clone_from(&stored.review);
                self.reconcile_archive_readback(&key, stored);
            }
            match result {
                Ok(()) => {
                    let owner_review = (Some(&key) == owner).then_some(review);
                    self.archive_completed(&key, owner_review, cx);
                    if owner_review.is_some() {
                        applied.owner_known = true;
                        applied.stored_review = Some(review.clone());
                    }
                    applied.completed.push(key);
                }
                Err(error) => applied.failed(&key, &error),
            }
        }
        applied
    }

    fn send_archive_review(
        view: Entity<Review>,
        targets: Vec<Target>,
        review: ArchiveReview,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let owner = targets.last().map(|target| target.key.clone());
        let completed = view.read(cx).completed.clone();
        let dirty_keys = view.read(cx).dirty_keys.clone();
        cx.spawn(async move |this, cx| {
            let approved = review.clone();
            let outcomes = cx
                .background_executor()
                .spawn(async move {
                    let owner = targets.last().map(|t| t.key.clone());
                    targets
                        .into_iter()
                        .filter(|t| !completed.contains(&t.key))
                        .map(|t| {
                            let discard = force && dirty_keys.contains(&t.key);
                            t.archive(owner.as_ref(), &review, discard)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                if root.archive_review.as_ref() != Some(&view) {
                    return;
                }
                let applied = root.apply_archive_outcomes(outcomes, owner.as_ref(), &approved, cx);
                if applied.failures.is_empty() {
                    let show_record = root.archive_review_visible() || root.selected == owner;
                    root.archive_review = None;
                    root.archive_review_key = None;
                    root.archive_presentation = Presentation::Suspended;
                    if show_record {
                        root.show_archive(owner, cx);
                    } else {
                        root.refresh_archive_page(cx);
                    }
                } else {
                    view.update(cx, |v, cx| {
                        v.dirty = !applied.dirty_keys.is_empty();
                        v.completed.extend(applied.completed);
                        v.dirty_keys = applied.dirty_keys;
                        if let Some(stored) = applied.stored_review {
                            v.approved = Some(stored);
                        }
                        let uncertain = !applied.owner_known && v.approved.is_none();
                        v.failed(approved, uncertain, applied.failures.join("\n"), cx);
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn inspection_targets_dirty_workspace_and_keeps_review(cx: &mut gpui::TestAppContext) {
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
            let owner = super::super::fixture::session(5);
            let dirty = super::super::fixture::session(8);
            let owner_key = ("mac".to_string(), owner.id.clone());
            let dirty_key = ("mac".to_string(), dirty.id.clone());
            root.machines = Ok(super::super::fixture::listing([owner, dirty].into_iter()));
            root.begin_archive_review(&owner_key, cx);
            let review = root.archive_review.clone().unwrap();
            review.update(cx, |review, _| review.dirty_keys = vec![dirty_key.clone()]);
            root.inspect_archive_workspace(&review, &owner_key, cx);
            assert_eq!(root.selected, Some(dirty_key));
            assert_eq!(root.archive_review.as_ref(), Some(&review));
            assert!(root.archive_presentation == Presentation::Inspecting);
            root.resume_archive_review(cx);
            assert_eq!(root.selected, Some(owner_key));
            assert!(root.archive_review_visible());
            assert_eq!(root.archive_review.as_ref(), Some(&review));
        });
    }

    #[gpui::test]
    fn confirmed_approval_survives_cancellation_before_feed(cx: &mut gpui::TestAppContext) {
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
            let mut stored = super::super::fixture::session(5);
            let key = ("mac".into(), stored.id.clone());
            root.machines = Ok(super::super::fixture::listing(std::iter::once(
                stored.clone(),
            )));
            stored.status = "closed".into();
            stored.review = Some(ArchiveReview {
                summary: "Immutable approved context".into(),
                labels: vec!["decisions".into()],
                ..Default::default()
            });
            stored.archive = Some(ev_client::Archive {
                keep_workspace: false,
                complete: false,
            });
            root.reconcile_archive_readback(&key, stored.clone());
            root.archive_review = None;
            root.begin_archive_review(&key, cx);
            let review = root.archive_review.as_ref().unwrap().read(cx);
            assert_eq!(review.approved, stored.review);
            assert_eq!(root.listed(&key).unwrap().archive, stored.archive);
            assert_eq!(root.listed(&key).unwrap().status, "closed");
        });
    }
}
