//! Captures a tree once, then archives leaves before their owners off the UI thread.
use super::card::Act;
use super::{Key, Root};
use crate::archive_review::{Review, ReviewEvent};
use ev_client::{ArchiveReview, Client};
use gpui::{AppContext as _, Context, Entity};

#[derive(Clone)]
struct Target {
    key: Key,
    client: Client,
    claim: bool,
}

impl Target {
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
    fn restore_archive_focus(&mut self, cx: &mut Context<Self>) {
        self.focus_composer(cx);
        if self.session.is_none() {
            let focus = self.focus.clone();
            cx.defer(move |cx| {
                if let Some(window) = cx.active_window() {
                    let _ = window.update(cx, |_, window, _| window.focus(&focus));
                }
            });
        }
    }

    pub(super) fn begin_archive_review(&mut self, key: &Key, cx: &mut Context<Self>) {
        if self.archive_review.is_some() {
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
        cx.subscribe(&view, move |root, view, event, cx| {
            if root.archive_review.as_ref() != Some(&view) {
                return;
            }
            match event {
                ReviewEvent::Cancel => {
                    if !view.read(cx).working() {
                        root.archive_review = None;
                        root.restore_archive_focus(cx);
                        cx.notify();
                    }
                }
                ReviewEvent::Refresh => Self::refresh_archive_suggestion(&view, &targets, cx),
                ReviewEvent::Submit { review, force } => Self::send_archive_review(
                    view.clone(),
                    targets.clone(),
                    review.clone(),
                    *force,
                    cx,
                ),
            }
        })
        .detach();
        self.menu = None;
        self.hide_card(cx);
        let suggest = session.review.is_none() && suggestion.trim().is_empty();
        self.archive_review = Some(view.clone());
        if suggest {
            view.update(cx, Review::refresh);
        }
        cx.notify();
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
    fn send_archive_review(
        view: Entity<Review>,
        targets: Vec<Target>,
        review: ArchiveReview,
        force: bool,
        cx: &mut Context<Self>,
    ) {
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
                            let result = t.send(
                                owner.as_ref(),
                                &review,
                                force && dirty_keys.contains(&t.key),
                            );
                            // read after a failed request: the response alone cannot tell
                            // whether the immutable review reached the journal.
                            let stored = if Some(&t.key) == owner.as_ref() {
                                if result.is_ok() {
                                    Some(Some(review.clone()))
                                } else {
                                    t.client.list().ok().and_then(|sessions| {
                                        sessions
                                            .into_iter()
                                            .find(|s| s.id == t.key.1)
                                            .map(|s| s.review)
                                    })
                                }
                            } else {
                                None
                            };
                            (t.key, result, stored)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                if root.archive_review.as_ref() != Some(&view) {
                    return;
                }
                let mut failures = Vec::new();
                let mut dirty = false;
                let mut completed = Vec::new();
                let mut dirty_keys = Vec::new();
                let mut stored_review = None;
                let mut owner_known = false;
                for (key, result, stored) in outcomes {
                    if let Some(stored) = stored {
                        owner_known = true;
                        stored_review = stored;
                    }
                    match result {
                        Ok(()) => {
                            root.applied(&key, &Act::Archive, cx);
                            completed.push(key);
                        }
                        Err(e) => {
                            if e.code() == Some("workspace_dirty") {
                                dirty = true;
                                dirty_keys.push(key.clone());
                            }
                            failures.push(format!("{} / {}: {e}", key.0, key.1));
                        }
                    }
                }
                if failures.is_empty() {
                    root.archive_review = None;
                    root.restore_archive_focus(cx);
                } else {
                    view.update(cx, |v, cx| {
                        v.dirty = dirty;
                        v.completed.extend(completed);
                        v.dirty_keys = dirty_keys;
                        if let Some(stored) = stored_review {
                            v.approved = Some(stored);
                        }
                        v.failed(approved, !owner_known, failures.join("\n"), cx);
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }
}
