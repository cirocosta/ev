//! Captures a tree once, then archives leaves before their owners off the UI thread.
use super::card::Act;
use super::{Key, Root};
use crate::archive_review::{Review, ReviewEvent};
use ev_client::{ArchiveReview, Client};
use ev_gui::{AppContext as _, Context, Entity, Focusable as _};

#[derive(Clone)]
pub(super) struct Target {
    key: Key,
    client: Client,
    claim: bool,
    cleanup_only: bool,
}

struct Outcome {
    key: Key,
    result: Result<(), ev_client::Error>,
    stored: Option<ev_client::SessionInfo>,
    cleanup_only: bool,
}

#[derive(Default)]
struct Applied {
    failures: Vec<String>,
    completed: Vec<Key>,
    dirty_keys: Vec<Key>,
    takeover_keys: Vec<Key>,
    stored_review: Option<ArchiveReview>,
    owner_known: bool,
}

impl Applied {
    fn failed(&mut self, key: &Key, error: &ev_client::Error) {
        if error.code() == Some("workspace_dirty") {
            self.dirty_keys.push(key.clone());
        }
        if error.code() == Some("not_controller") {
            self.takeover_keys.push(key.clone());
            self.failures.push(format!(
                "{} / {}: Another client has control. Click the archive button again to take control and archive.",
                key.0, key.1
            ));
        } else {
            self.failures
                .push(format!("{} / {}: {error}", key.0, key.1));
        }
    }
}

impl Target {
    fn archive(self, owner: Option<&Key>, review: &ArchiveReview, force: bool) -> Outcome {
        let result = self.send(owner, review, force);
        // a failed response cannot tell whether approval reached the journal.
        let stored = if result.is_err() {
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
            cleanup_only: self.cleanup_only,
        }
    }

    fn send(
        &self,
        owner: Option<&Key>,
        review: &ArchiveReview,
        force: bool,
    ) -> Result<(), ev_client::Error> {
        if self.cleanup_only {
            return self.client.confirm_archive_cleanup(&self.key.1);
        }
        if self.claim {
            self.client.claim(&self.key.1)?;
        }
        let review = (Some(&self.key) == owner).then(|| review.clone());
        self.client.close(
            &self.key.1,
            &ev_client::Close {
                keep_workspace: false,
                force,
                review,
            },
        )
    }
}

fn archive_targets(
    targets: Vec<Target>,
    completed: &[Key],
    review: &ArchiveReview,
    discard_key: Option<&Key>,
) -> Vec<Outcome> {
    let owner = targets.last().map(|t| t.key.clone());
    let mut outcomes = Vec::new();
    for target in targets.into_iter().filter(|t| !completed.contains(&t.key)) {
        let discard = discard_key == Some(&target.key);
        let outcome = target.archive(owner.as_ref(), review, discard);
        // the durable archive flag precedes tool cleanup. only a successful
        // close response confirms resources have settled; readback cannot.
        let stop = outcome.result.is_err();
        outcomes.push(outcome);
        // never archive an owner while a descendant's cleanup is unconfirmed.
        if stop {
            break;
        }
    }
    outcomes
}

impl Root {
    fn reconcile_archive_readback(&mut self, key: &Key, stored: ev_client::SessionInfo) {
        if let Some(session) = self.listed_mut(key) {
            *session = stored;
        }
    }

    pub(super) fn archive_review_visible(&self, cx: &ev_gui::App) -> bool {
        self.archive_review.as_ref().is_some_and(|view| {
            let view = view.read(cx);
            !view.direct || !view.working()
        }) && !self.settings.visible
            && (self.selected == self.archive_review_key
                || matches!(self.page, Some(super::Page::Archive(_))))
    }

    /// Navigation discards a pending form, but cannot detach an archive worker.
    pub(super) fn leave_archive_review(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(view) = &self.archive_review
            && view.read(cx).working()
        {
            return view.read(cx).direct;
        }
        if self.archive_review.take().is_some() {
            self.project_archive = None;
            self.archive_review_key = None;
            cx.notify();
        }
        true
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

    pub(super) fn begin_archive(&mut self, key: &Key, cx: &mut Context<Self>) {
        let tree = self.archive_tree(key);
        self.prepare_archive(key, tree, None, true, cx);
    }

    pub(super) fn begin_archive_review(&mut self, key: &Key, cx: &mut Context<Self>) {
        let tree = self.archive_tree(key);
        self.begin_frozen_archive_review(key, tree, None, cx);
    }

    pub(super) fn begin_frozen_archive_review(
        &mut self,
        key: &Key,
        tree: Vec<(Key, ev_client::SessionInfo)>,
        clients: Option<&std::collections::HashMap<String, Client>>,
        cx: &mut Context<Self>,
    ) {
        self.prepare_archive(key, tree, clients, false, cx);
    }

    fn prepare_archive(
        &mut self,
        key: &Key,
        tree: Vec<(Key, ev_client::SessionInfo)>,
        clients: Option<&std::collections::HashMap<String, Client>>,
        direct: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .archive_review
            .as_ref()
            .is_some_and(|view| view.read(cx).working())
            || !self.leave_archive_review(cx)
        {
            return;
        }
        let Some(session) = tree.iter().find(|(k, _)| k == key).map(|(_, s)| s.clone()) else {
            return;
        };
        let mut targets = Vec::new();
        for (key, session) in tree.into_iter().rev() {
            let Some(client) = (match clients {
                Some(clients) => clients.get(&key.0).cloned(),
                None => self.client(&key.0),
            }) else {
                self.report(
                    "failed",
                    "Could not archive",
                    "A machine is unavailable. Refresh and try again.",
                    cx,
                );
                return;
            };
            let claim = !session.controller.is_empty() && session.controller != client.id();
            let cleanup_only = session.archive.as_ref().is_some_and(|a| a.complete);
            targets.push(Target {
                key,
                client,
                claim,
                cleanup_only,
            });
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
        if session.archive.as_ref().is_some_and(|a| a.complete) {
            view.update(cx, |view, _| {
                view.confirmation = Some("Confirm resource cleanup for this existing archive. Its workspace retention, review, and controller remain unchanged.".into());
                view.confirmation_phase = crate::archive_review::ConfirmationPhase::Ready;
            });
        }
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
        let suggest = session.archive.as_ref().is_none_or(|a| !a.complete)
            && session.review.is_none()
            && suggestion.trim().is_empty();
        if direct {
            view.update(cx, |view, _| view.direct = true);
            self.archive_review = Some(view.clone());
            self.archive_review_key = Some(key.clone());
            view.update(cx, Review::submit);
        } else {
            self.hide_settings(cx);
            if !matches!(self.page, Some(super::Page::Archive(_))) {
                self.open_archived_record(&key.0, &key.1, false, cx);
            }
            self.archive_review = Some(view.clone());
            self.archive_review_key = Some(key.clone());
            if suggest {
                view.update(cx, Review::refresh);
            }
        }
        cx.notify();
    }
    fn inspect_archive_workspace(
        &mut self,
        view: &Entity<Review>,
        owner: &Key,
        cx: &mut Context<Self>,
    ) {
        if view.read(cx).working() {
            return;
        }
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
        self.restore_archive_focus(cx);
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
                    self.project_archive = None;
                    self.restore_archive_focus(cx);
                    cx.notify();
                }
            }
            ReviewEvent::Open { timeline } => {
                if view.read(cx).working() {
                    return;
                }
                self.open_archived_record(&owner.0, &owner.1, *timeline, cx);
                self.restore_archive_focus(cx);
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
        let mut applied = Applied {
            owner_known: outcomes.iter().all(|outcome| Some(&outcome.key) != owner),
            ..Applied::default()
        };
        for Outcome {
            key,
            result,
            stored,
            cleanup_only,
        } in outcomes
        {
            if let Some(stored) = stored {
                if Some(&key) == owner {
                    applied.owner_known = true;
                    applied.stored_review.clone_from(&stored.review);
                }
                self.reconcile_archive_readback(&key, stored);
            }
            match result {
                Ok(()) if cleanup_only => applied.completed.push(key),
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

    fn close_archived_tabs(&mut self, completed: &[Key], cx: &mut Context<Self>) {
        let closes_selection = self
            .selected
            .as_ref()
            .is_some_and(|key| completed.contains(key));
        if closes_selection
            && let Some(next) = self
                .tab_used
                .iter()
                .rev()
                .find(|key| !completed.contains(key))
                .cloned()
            && let Some(client) = self.client_for(&next.0)
        {
            // background completion must not dismiss the page or settings above the tabs.
            let page = self.page.take();
            let events = std::mem::take(&mut self.page_events);
            self.select(next.0, next.1, &client, cx);
            self.page = page;
            self.page_events = events;
        }
        for key in completed {
            self.close_tab(key, cx);
        }
        if closes_selection && self.page.is_none() && !self.settings.visible {
            self.focus_composer(cx);
        }
    }

    fn send_archive_review(
        view: Entity<Review>,
        mut targets: Vec<Target>,
        review: ArchiveReview,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let takeover_keys = view.update(cx, |v, _| std::mem::take(&mut v.takeover_keys));
        for target in &mut targets {
            target.claim |= takeover_keys.contains(&target.key);
        }
        let owner = targets.last().map(|target| target.key.clone());
        let completed = view.read(cx).completed.clone();
        let discard_key = force
            .then(|| view.read(cx).dirty_keys.first().cloned())
            .flatten();
        cx.spawn(async move |this, cx| {
            let approved = review.clone();
            let outcomes = cx
                .background_executor()
                .spawn(async move {
                    archive_targets(targets, &completed, &review, discard_key.as_ref())
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                if root.archive_review.as_ref() != Some(&view) {
                    return;
                }
                let applied = root.apply_archive_outcomes(outcomes, owner.as_ref(), &approved, cx);
                if applied.failures.is_empty() {
                    let show_record = root.archive_review_visible(cx) || root.selected == owner;
                    root.archive_review = None;
                    root.archive_review_key = None;
                    if root.project_archive.is_some() {
                        root.advance_project_archive(cx);
                    } else if view.read(cx).direct {
                        root.close_archived_tabs(&applied.completed, cx);
                        root.refresh_archive_page(cx);
                    } else if show_record {
                        root.show_archive(owner, cx);
                    } else {
                        root.refresh_archive_page(cx);
                    }
                } else {
                    view.update(cx, |v, cx| {
                        v.dirty = !applied.dirty_keys.is_empty();
                        v.completed.extend(applied.completed);
                        v.dirty_keys = applied.dirty_keys;
                        v.takeover_keys = applied.takeover_keys;
                        if let Some(stored) = applied.stored_review {
                            v.approved = Some(stored);
                        }
                        let uncertain = !applied.owner_known && v.approved.is_none();
                        v.failed(approved, uncertain, applied.failures.join("\n"), cx);
                    });
                    if view.read(cx).direct
                        && let Some(owner) = owner
                    {
                        root.archive_review = None;
                        root.close_archived_tabs(&view.read(cx).completed.clone(), cx);
                        root.hide_settings(cx);
                        root.open_archived_record(&owner.0, &owner.1, false, cx);
                        root.archive_review = Some(view.clone());
                        root.archive_review_key = Some(owner);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn stub(
        responses: Vec<(u16, serde_json::Value)>,
    ) -> (Client, std::thread::JoinHandle<Vec<serde_json::Value>>) {
        let (client, task, _) = stub_with_requests(responses);
        (client, task)
    }

    fn stub_with_requests(
        responses: Vec<(u16, serde_json::Value)>,
    ) -> (
        Client,
        std::thread::JoinHandle<Vec<serde_json::Value>>,
        std::sync::mpsc::Receiver<String>,
    ) {
        use std::io::{BufRead as _, Read as _, Write as _};
        let (requests, received) = std::sync::mpsc::channel();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let task = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for (status, body) in responses {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let _ = requests.send(line.trim_end().to_owned());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                }
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).unwrap();
                bodies.push(serde_json::from_slice(&bytes).unwrap_or_default());
                let body = body.to_string();
                write!(socket, "HTTP/1.1 {status} Result\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            bodies
        });
        (client, task, received)
    }

    #[ev_gui::test]
    fn archive_control_conflict_arms_takeover_retry(cx: &mut ev_gui::TestAppContext) {
        let session = super::super::fixture::session(5);
        let key = (String::from("mac"), session.id.clone());
        let (client, task) = stub(vec![
            (
                409,
                serde_json::json!({"code":"not_controller", "error":"another client controls this session"}),
            ),
            (200, serde_json::json!([])),
            (200, serde_json::json!({})),
            (200, serde_json::json!({})),
        ]);
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        let view = cx.new(|cx| Review::new("Session", "Keep this summary", None, 1, cx));
        let targets = vec![Target {
            key: key.clone(),
            client,
            claim: false,
            cleanup_only: false,
        }];
        root.update(cx, |root, cx| {
            root.archive_review = Some(view.clone());
            root.archive_review_key = Some(key.clone());
            cx.subscribe(&view, move |root, view, event, cx| {
                root.archive_review_event(&view, &key, &targets, event, cx);
            })
            .detach();
            view.update(cx, Review::submit);
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            assert!(!v.working());
            assert!(
                v.error
                    .as_deref()
                    .unwrap()
                    .contains("again to take control and archive")
            );
            assert_eq!(v.summary.read(cx).text(), "Keep this summary");
        });
        view.update(cx, Review::submit);
        cx.run_until_parked();
        let bodies = task.join().unwrap();
        assert_eq!(bodies.len(), 4);
        assert_eq!(bodies[0]["review"]["summary"], "Keep this summary");
        assert_eq!(bodies[3], bodies[0]);
        root.update(cx, |root, _| assert!(root.archive_review.is_none()));
    }

    #[ev_gui::test]
    fn archive_takeover_retry_skips_completed_descendants(cx: &mut ev_gui::TestAppContext) {
        let key = |id| (String::from("mac"), super::super::fixture::session(id).id);
        let (leaf, child, owner) = (key(8), key(7), key(5));
        let (client, task, requests) = stub_with_requests(vec![
            (200, serde_json::json!({})),
            (
                409,
                serde_json::json!({"code":"not_controller", "error":"another client controls this session"}),
            ),
            (200, serde_json::json!([])),
            (200, serde_json::json!({})),
            (200, serde_json::json!({})),
            (200, serde_json::json!({})),
        ]);
        let targets = [leaf.clone(), child.clone(), owner.clone()]
            .into_iter()
            .map(|key| Target {
                key,
                client: client.clone(),
                claim: false,
                cleanup_only: false,
            })
            .collect::<Vec<_>>();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        let view = cx.new(|cx| Review::new("Owner", "Keep this tree", None, 3, cx));
        root.update(cx, |root, cx| {
            root.archive_review = Some(view.clone());
            root.archive_review_key = Some(owner.clone());
            cx.subscribe(&view, move |root, view, event, cx| {
                root.archive_review_event(&view, &owner, &targets, event, cx);
            })
            .detach();
            view.update(cx, Review::submit);
        });
        cx.run_until_parked();
        assert_eq!(
            requests.try_iter().collect::<Vec<_>>(),
            vec![
                format!("POST /v1/sessions/{}/close HTTP/1.1", leaf.1),
                format!("POST /v1/sessions/{}/close HTTP/1.1", child.1),
                "GET /v1/sessions HTTP/1.1".into(),
            ]
        );
        view.update(cx, |v, _| {
            assert_eq!(v.completed, vec![leaf.clone()]);
            assert!(!v.working());
        });
        view.update(cx, Review::submit);
        cx.run_until_parked();
        let bodies = task.join().unwrap();
        assert_eq!(
            requests.try_iter().collect::<Vec<_>>(),
            vec![
                format!("POST /v1/sessions/{}/claim HTTP/1.1", child.1),
                format!("POST /v1/sessions/{}/close HTTP/1.1", child.1),
                format!("POST /v1/sessions/{}/close HTTP/1.1", key(5).1),
            ]
        );
        assert_eq!(bodies[5]["review"]["summary"], "Keep this tree");
        root.update(cx, |root, _| assert!(root.archive_review.is_none()));
    }

    #[ev_gui::test]
    fn archive_action_submits_without_opening_review(cx: &mut ev_gui::TestAppContext) {
        let (client, task) = stub(vec![(200, serde_json::json!({}))]);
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
            root.machines = Ok(super::super::fixture::listing(
                [5, 8].into_iter().map(super::super::fixture::session),
            ));
            let key = ("mac".into(), super::super::fixture::session(5).id);
            let other = ("mac".into(), super::super::fixture::session(8).id);
            root.select_tab(&other, cx);
            root.machines.as_mut().unwrap()[0].server.client = client;
            root.act(key.clone(), Act::Archive, cx);
            assert!(!root.archive_review_visible(cx));
            assert!(root.archive_review.as_ref().unwrap().read(cx).working());
            assert_eq!(root.selected, Some(other));
            assert!(!root.tabs.contains(&key));
            assert!(root.page.is_none());
        });
        cx.run_until_parked();
        assert_eq!(task.join().unwrap().len(), 1);
        root.update(cx, |root, _| {
            assert!(root.archive_review.is_none());
            assert!(root.page.is_none());
            assert_eq!(
                root.selected,
                Some(("mac".into(), super::super::fixture::session(8).id))
            );
        });
    }

    #[ev_gui::test]
    fn direct_archive_keeps_navigation_available_without_replacing_worker(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (client, task) = stub(vec![(200, serde_json::json!({}))]);
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        let key = |id| (String::from("mac"), super::super::fixture::session(id).id);
        root.update(cx, |root, cx| {
            root.machines = Ok(super::super::fixture::listing(
                [5, 8, 10].into_iter().map(super::super::fixture::session),
            ));
            for id in [5, 10, 8] {
                root.select_tab(&key(id), cx);
            }
            root.machines.as_mut().unwrap()[0].server.client = client;
            root.begin_archive(&key(5), cx);
            let worker = root.archive_review.clone().unwrap();
            assert!(worker.read(cx).working());
            root.select_tab(&key(10), cx);
            assert_eq!(root.selected, Some(key(10)));
            root.close_tab_by_reader(&key(8), cx);
            assert!(!root.tabs.contains(&key(8)));
            root.begin_archive(&key(10), cx);
            root.begin_archive_review(&key(10), cx);
            root.begin_project_archive("project".into(), cx);
            assert_eq!(root.archive_review.as_ref(), Some(&worker));
            assert_eq!(root.archive_review_key, Some(key(5)));
        });
        cx.run_until_parked();
        assert_eq!(task.join().unwrap().len(), 1);
        root.update(cx, |root, _| {
            assert!(root.archive_review.is_none());
            assert!(!root.tabs.contains(&key(5)));
            assert_eq!(root.selected, Some(key(10)));
        });
    }

    #[ev_gui::test]
    fn direct_archive_completion_keeps_settings_open(cx: &mut ev_gui::TestAppContext) {
        let (client, task) = stub(vec![(200, serde_json::json!({}))]);
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        let key = |id| (String::from("mac"), super::super::fixture::session(id).id);
        root.update(cx, |root, cx| {
            root.machines = Ok(super::super::fixture::listing(
                [5, 8].into_iter().map(super::super::fixture::session),
            ));
            for id in [8, 5] {
                root.select_tab(&key(id), cx);
            }
            root.machines.as_mut().unwrap()[0].server.client = client;
            root.begin_archive(&key(5), cx);
            root.request_settings(cx);
            assert!(root.settings.visible);
        });
        cx.run_until_parked();
        assert_eq!(task.join().unwrap().len(), 1);
        root.update(cx, |root, _| {
            assert!(root.settings.visible);
            assert!(root.archive_review.is_none());
            assert_eq!(root.selected, Some(key(8)));
            assert!(!root.tabs.contains(&key(5)));
        });
    }

    #[ev_gui::test]
    fn slash_archive_closes_last_tab_without_opening_review(cx: &mut ev_gui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        let (client, task) = stub(vec![(200, serde_json::json!({}))]);
        root.update(cx, |root, cx| {
            root.machines = Ok(super::super::fixture::listing(std::iter::once(
                super::super::fixture::session(5),
            )));
            let key = ("mac".into(), super::super::fixture::session(5).id);
            root.select_tab(&key, cx);
            root.machines.as_mut().unwrap()[0].server.client = client;
            let session = root.session.clone().unwrap();
            session.update(cx, |_, cx| cx.emit(crate::session::RequestArchive));
        });
        cx.run_until_parked();
        assert_eq!(task.join().unwrap().len(), 1);
        root.update(cx, |root, _| {
            assert!(root.archive_review.is_none());
            assert!(root.selected.is_none());
            assert!(root.session.is_none());
            assert_eq!(root.tabs, Vec::<Key>::new());
            assert!(root.page.is_none());
        });
    }

    #[ev_gui::test]
    fn direct_archive_closes_tree_tabs_and_selects_most_recent_survivor(
        cx: &mut ev_gui::TestAppContext,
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
        let key = |id| (String::from("mac"), super::super::fixture::session(id).id);
        let (client, task) = stub(vec![
            (200, serde_json::json!({})),
            (200, serde_json::json!({})),
        ]);
        root.update(cx, |root, cx| {
            let owner = super::super::fixture::session(5);
            let mut child = super::super::fixture::session(7);
            child.controller.clear();
            child.parent = Some(ev_protocol::Parent {
                session: owner.id.clone(),
                machine: "mac".into(),
                call: "c".into(),
            });
            root.machines = Ok(super::super::fixture::listing(
                [
                    owner,
                    child,
                    super::super::fixture::session(8),
                    super::super::fixture::session(10),
                ]
                .into_iter(),
            ));
            for id in [5, 8, 10, 7, 8, 5] {
                root.select_tab(&key(id), cx);
            }
            root.machines.as_mut().unwrap()[0].server.client = client;
            root.act(key(5), Act::Archive, cx);
            assert!(!root.archive_review_visible(cx));
            assert_eq!(root.selected, Some(key(5)));
        });
        cx.run_until_parked();
        assert_eq!(task.join().unwrap().len(), 2);
        root.update(cx, |root, _| {
            assert!(root.archive_review.is_none());
            assert!(root.page.is_none());
            assert_eq!(root.selected, Some(key(8)));
            assert!(!root.tabs.contains(&key(5)));
            assert!(!root.tabs.contains(&key(7)));
            assert!(root.tabs.contains(&key(10)));
            assert!(
                root.listed(&key(5))
                    .unwrap()
                    .archive
                    .as_ref()
                    .unwrap()
                    .complete
            );
        });
    }

    #[ev_gui::test]
    fn direct_archive_dirty_workspace_opens_blocker_without_force(cx: &mut ev_gui::TestAppContext) {
        let owner = super::super::fixture::session(5);
        let key = (String::from("mac"), owner.id.clone());
        let (client, task) = stub(vec![
            (
                409,
                serde_json::json!({"code":"workspace_dirty", "error":"uncommitted changes"}),
            ),
            (
                200,
                serde_json::json!([{"id":owner.id,"cwd":owner.cwd,"status":"idle","updated":owner.updated}]),
            ),
        ]);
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
            root.machines = Ok(super::super::fixture::listing(std::iter::once(owner)));
            root.select_tab(&key, cx);
            root.machines.as_mut().unwrap()[0].server.client = client;
            root.act(key.clone(), Act::Archive, cx);
        });
        cx.run_until_parked();
        let bodies = task.join().unwrap();
        assert_ne!(bodies[0]["force"], true);
        root.update(cx, |root, cx| {
            assert!(root.archive_review_visible(cx));
            let view = root.archive_review.as_ref().unwrap().read(cx);
            assert!(!view.working());
            assert!(view.dirty);
            assert_eq!(view.dirty_keys, vec![key.clone()]);
            assert_eq!(root.selected, Some(key.clone()));
            assert!(root.tabs.contains(&key));
            assert!(
                !root
                    .listed(&key)
                    .unwrap()
                    .archive
                    .as_ref()
                    .is_some_and(|a| a.complete)
            );
        });
    }

    #[ev_gui::test]
    fn partial_archive_closes_completed_tabs_before_retry_or_cancel(
        cx: &mut ev_gui::TestAppContext,
    ) {
        for retry in [false, true] {
            let owner = super::super::fixture::session(5);
            let key = |id| (String::from("mac"), super::super::fixture::session(id).id);
            let mut dirty = super::super::fixture::session(7);
            dirty.controller.clear();
            let mut clean = super::super::fixture::session(8);
            for child in [&mut dirty, &mut clean] {
                child.parent = Some(ev_protocol::Parent {
                    session: owner.id.clone(),
                    machine: "mac".into(),
                    call: "c".into(),
                });
            }
            let mut responses = vec![
                (200, serde_json::json!({})),
                (
                    409,
                    serde_json::json!({"code":"workspace_dirty", "error":"dirty"}),
                ),
                (200, serde_json::json!([])),
            ];
            if retry {
                responses.extend([(200, serde_json::json!({})), (200, serde_json::json!({}))]);
            }
            let (client, task) = stub(responses);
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
                root.machines = Ok(super::super::fixture::listing(
                    [owner, dirty, clean].into_iter(),
                ));
                for id in [8, 7, 5] {
                    root.select_tab(&key(id), cx);
                }
                root.machines.as_mut().unwrap()[0].server.client = client;
                root.begin_archive(&key(5), cx);
            });
            cx.run_until_parked();
            root.update(cx, |root, cx| {
                assert!(!root.tabs.contains(&key(8)));
                assert!(root.tabs.contains(&key(7)));
                assert!(root.tabs.contains(&key(5)));
                let view = root.archive_review.clone().unwrap();
                assert_eq!(view.read(cx).completed, vec![key(8)]);
                view.update(cx, |view, cx| {
                    if retry {
                        // the workspace was cleaned externally; retry without discarding anything.
                        view.mark_working();
                        cx.emit(ReviewEvent::Submit {
                            review: ArchiveReview::default(),
                            force: false,
                        });
                    } else {
                        cx.emit(ReviewEvent::Cancel);
                    }
                });
            });
            cx.run_until_parked();
            assert_eq!(task.join().unwrap().len(), if retry { 5 } else { 3 });
            root.update(cx, |root, _| {
                assert!(root.archive_review.is_none());
                assert!(!root.tabs.contains(&key(8)));
                assert_eq!(root.tabs.is_empty(), retry);
            });
        }
    }

    #[test]
    fn uncertain_descendant_readback_retains_durable_archive_without_confirming_cleanup() {
        let mut stored = serde_json::to_value(serde_json::json!({"id":"a".repeat(32),"cwd":"/tmp","status":"closed","updated":"2026-10-23T12:00:00Z","archive":{"complete":true,"keep_workspace":false}})).unwrap();
        // real list decoding supplies all legacy defaults just as a normal listing does.
        stored["title"] = serde_json::json!("");
        let (client, task) = stub(vec![
            (500, serde_json::json!({"error":"lost response"})),
            (200, serde_json::json!([stored])),
        ]);
        let target = Target {
            key: ("mac".into(), "a".repeat(32)),
            client,
            claim: false,
            cleanup_only: false,
        };
        let outcome = target.archive(
            Some(&("mac".into(), "b".repeat(32))),
            &ArchiveReview::default(),
            false,
        );
        assert!(outcome.result.is_err());
        assert!(outcome.stored.unwrap().archive.unwrap().complete);
        assert_eq!(task.join().unwrap().len(), 2);
    }

    #[ev_gui::test]
    fn cleanup_confirmation_does_not_claim_or_rewrite_archive(cx: &mut ev_gui::TestAppContext) {
        let (client, task) = stub(vec![(200, serde_json::json!({}))]);
        let key = ("mac".into(), "a".repeat(32));
        let outcome = Target {
            key: key.clone(),
            client,
            claim: true,
            cleanup_only: true,
        }
        .archive(Some(&key), &ArchiveReview::default(), true);
        assert!(outcome.result.is_ok());
        // cleanup sends no body, so it cannot change what archive decided.
        assert_eq!(task.join().unwrap(), vec![serde_json::Value::Null]);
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
            stored.id.clone_from(&key.1);
            stored.status = "closed".into();
            stored.controller = "original-controller".into();
            stored.archive = Some(ev_client::Archive {
                keep_workspace: true,
                complete: true,
            });
            root.machines = Ok(super::super::fixture::listing(std::iter::once(
                stored.clone(),
            )));
            let applied = root.apply_archive_outcomes(
                vec![outcome],
                Some(&key),
                &ArchiveReview::default(),
                cx,
            );
            assert_eq!(applied.completed, vec![key.clone()]);
            assert_eq!(applied.failures, Vec::<String>::new());
            assert!(applied.stored_review.is_none());
            let current = root.listed(&key).unwrap();
            assert_eq!(current.archive, stored.archive);
            assert_eq!(current.review, stored.review);
            assert_eq!(current.controller, stored.controller);
        });
    }

    #[ev_gui::test]
    fn archive_flag_cannot_confirm_failed_resource_cleanup(cx: &mut ev_gui::TestAppContext) {
        let stored = serde_json::json!({"id":"a".repeat(32),"cwd":"/tmp","status":"closed",
            "updated":"2026-10-23T12:00:00Z","archive":{"complete":true,"keep_workspace":false}});
        let (client, task) = stub(vec![
            (
                503,
                serde_json::json!({"code":"unavailable","error":"resource cleanup failed; retry closing"}),
            ),
            (200, serde_json::json!([stored])),
        ]);
        let leaf = ("mac".into(), "a".repeat(32));
        let owner = ("mac".into(), "b".repeat(32));
        let targets = vec![
            Target {
                key: leaf.clone(),
                client,
                claim: false,
                cleanup_only: false,
            },
            Target {
                key: owner.clone(),
                client: Client::new(
                    ev_client::Endpoint::Socket("/nonexistent/owner-must-not-close.sock".into()),
                    "test",
                ),
                claim: false,
                cleanup_only: false,
            },
        ];
        let outcomes = archive_targets(targets, &[], &ArchiveReview::default(), None);
        assert_eq!(task.join().unwrap().len(), 2);
        assert_eq!(
            outcomes.len(),
            1,
            "the owner cannot run after an uncertain child cleanup"
        );
        assert!(outcomes[0].result.is_err());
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
            let applied =
                root.apply_archive_outcomes(outcomes, Some(&owner), &ArchiveReview::default(), cx);
            assert!(
                applied.completed.is_empty(),
                "a listing is not a cleanup acknowledgement"
            );
            assert_eq!(applied.failures.len(), 1);
        });
    }

    #[test]
    fn dirty_discard_is_one_target_only_and_failure_stops_before_owner() {
        let (client, task) = stub(vec![
            (200, serde_json::json!({})),
            (
                409,
                serde_json::json!({"code":"workspace_dirty","error":"dirty"}),
            ),
            (200, serde_json::json!([])),
        ]);
        let keys: Vec<Key> = ["leaf", "other", "root"]
            .map(|id| ("mac".into(), id.into()))
            .into();
        let targets = keys
            .iter()
            .map(|key| Target {
                key: key.clone(),
                client: client.clone(),
                claim: false,
                cleanup_only: false,
            })
            .collect();
        let outcomes = archive_targets(targets, &[], &ArchiveReview::default(), Some(&keys[0]));
        assert_eq!(outcomes.len(), 2);
        let bodies = task.join().unwrap();
        assert_eq!(bodies[0]["force"], true);
        assert_ne!(bodies[1]["force"], true);
        assert!(bodies[0].get("review").is_none());
        assert!(bodies[1].get("review").is_none());
    }

    #[ev_gui::test]
    fn inspection_targets_dirty_workspace_and_discards_review(cx: &mut ev_gui::TestAppContext) {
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
            assert!(root.archive_review.is_none());
            root.begin_archive_review(&owner_key, cx);
            assert_eq!(root.selected, Some(owner_key));
            assert!(root.archive_review_visible(cx));
            assert_ne!(root.archive_review.as_ref(), Some(&review));
        });
    }

    #[ev_gui::test]
    fn confirmed_approval_survives_cancellation_before_feed(cx: &mut ev_gui::TestAppContext) {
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
