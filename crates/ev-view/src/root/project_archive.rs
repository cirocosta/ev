//! A frozen project operation queues ordinary conversation reviews, never bulk approval.
use super::{Key, Root};
use crate::archive_review::{ConfirmationPhase, Review, ReviewEvent};
use ev_client::{Client, SessionInfo, WorkProject};
use ev_gui::{AppContext as _, Context};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

#[derive(Clone)]
struct CatalogTarget {
    machine: String,
    client: Client,
    previous: WorkProject,
}

pub(super) struct Batch {
    catalogs: Vec<CatalogTarget>,
    clients: HashMap<String, Client>,
    jobs: VecDeque<Vec<(Key, SessionInfo)>>,
}

fn capture(id: &str, machines: Vec<(String, Client)>) -> Result<Batch, String> {
    let clients = machines.iter().cloned().collect();
    let mut catalogs = Vec::new();
    let mut all = Vec::new();
    // every known machine participates; a failed listing never becomes an empty one.
    for (machine, client) in machines {
        let sessions = client.list().map_err(|e| format!("{machine}: {e}"))?;
        let projects = client
            .work_projects()
            .map_err(|e| format!("{machine}: {e}"))?;
        for previous in projects.into_iter().filter(|p| p.id == id && !p.archived) {
            catalogs.push(CatalogTarget {
                machine: machine.clone(),
                client: client.clone(),
                previous,
            });
        }
        all.extend(
            sessions
                .into_iter()
                .map(|s| ((machine.clone(), s.id.clone()), s)),
        );
    }
    if catalogs.is_empty() {
        return Err("No active catalog record; refresh and try again.".into());
    }
    let jobs = freeze_jobs(id, &all)?;
    Ok(Batch {
        catalogs,
        clients,
        jobs,
    })
}

fn freeze_jobs(
    id: &str,
    all: &[(Key, SessionInfo)],
) -> Result<VecDeque<Vec<(Key, SessionInfo)>>, String> {
    let mut jobs = VecDeque::new();
    let mut seen = HashSet::new();
    for root in all
        .iter()
        .filter(|(_, s)| s.project_id.as_deref() == Some(id) && s.parent.is_none())
    {
        if seen.contains(&root.0) {
            continue;
        }
        let mut tree = vec![root.clone()];
        let mut i = 0;
        while i < tree.len() {
            let parent = tree[i].0.clone();
            seen.insert(parent.clone());
            for child in all
                .iter()
                .filter(|(_, s)| s.parent.as_ref().is_some_and(|p| p.session == parent.1))
            {
                let link = child.1.parent.as_ref().expect("filtered parent");
                let matches = if link.machine.is_empty() {
                    child.0.0 == parent.0
                } else {
                    link.machine.eq_ignore_ascii_case(&parent.0)
                };
                if !matches {
                    // a hostname or renamed route is not necessarily the listing key.
                    // without a captured identity mapping, never claim it is unrelated.
                    if !link.machine.is_empty()
                        && !all
                            .iter()
                            .any(|(key, _)| key.0.eq_ignore_ascii_case(&link.machine))
                    {
                        return Err(format!(
                            "Cannot resolve parent machine {:?} for {} / {}; refresh machine identities before archiving.",
                            link.machine, child.0.0, child.0.1
                        ));
                    }
                    continue;
                }
                if !seen.contains(&child.0) && !tree.iter().any(|(key, _)| key == &child.0) {
                    tree.push(child.clone());
                }
            }
            i += 1;
        }
        // even a durable complete flag may precede unfinished resource cleanup.
        // re-close captured targets; successful replies alone confirm completion.
        jobs.push_back(tree);
    }
    // forks share their source's workspace, but still require an independent review.
    // retire these dependents before a source owner can attempt workspace cleanup.
    let mut ordered = VecDeque::new();
    while !jobs.is_empty() {
        let index =
            jobs.iter()
                .position(|tree| {
                    !jobs.iter().any(|other| {
                        other[0].1.fork.as_ref().is_some_and(|f| {
                            f.session == tree[0].1.id && other[0].0.0 == tree[0].0.0
                        })
                    })
                })
                .ok_or("Project scope has cyclic fork ownership; inspect it before archival.")?;
        ordered.push_back(jobs.remove(index).expect("existing job"));
    }
    Ok(ordered)
}

impl Root {
    pub(super) fn begin_project_archive(&mut self, id: String, cx: &mut Context<Self>) {
        if self
            .archive_review
            .as_ref()
            .is_some_and(|view| view.read(cx).working())
            || !self.leave_archive_review(cx)
        {
            return;
        }
        let Ok(machines) = &self.machines else {
            return;
        };
        let peers: Vec<_> = machines
            .iter()
            .map(|m| (m.server.machine.clone(), m.server.client.clone()))
            .collect();
        self.show_archive(None, cx);
        let view = cx.new(|cx| Review::new("Capture project archive scope", "", None, 0, cx));
        view.update(cx, |v, _| {
            v.confirmation_phase = ConfirmationPhase::Capturing;
            v.confirmation = Some(
                "Loading fresh listings from every known machine. Nothing has been archived."
                    .into(),
            );
        });
        cx.subscribe(&view, |root, view, event, cx| {
            if root.archive_review.as_ref() != Some(&view) {
                return;
            }
            match event {
                ReviewEvent::Cancel => {
                    root.archive_review = None;
                    root.project_archive = None;
                }
                ReviewEvent::Submit { .. } if root.project_archive.is_some() => {
                    root.archive_review = None;
                    root.advance_project_archive(cx);
                }
                _ => {}
            }
            cx.notify();
        })
        .detach();
        self.archive_review = Some(view.clone());
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { capture(&id, peers) }).await;
            let _ = this.update(cx, |root, cx| {
                if root.archive_review.as_ref() != Some(&view) { return; }
                match result {
                    Err(error) => {
                        root.archive_review = None;
                        root.report("failed", "Could not capture project", &error, cx);
                    }
                    Ok(batch) => {
                        let mut scope = format!("Frozen known-machine scope: {} conversations on {} catalog records. Each conversation receives a separate review. New or reassociated sessions after capture are not included. Cancel between conversation reviews; in-flight conversation cleanup must finish first. Prior completions remain, and unfinished catalog records stay active.\n", batch.jobs.len(), batch.catalogs.len());
                        if batch.jobs.is_empty() { scope.push_str("No unfinished conversations. Confirm catalog-only archival.\n"); }
                        for catalog in &batch.catalogs { let _ = writeln!(scope, "Catalog: {} / {}", catalog.machine, catalog.previous.name); }
                        for tree in &batch.jobs { for (key, s) in tree { let _ = writeln!(scope, "{} / {}: {}", key.0, key.1, s.display_title()); } }
                        view.update(cx, |v, _| { v.confirmation = Some(scope); v.confirmation_phase = ConfirmationPhase::Ready; });
                        root.project_archive = Some(batch);

                    }
                }
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn advance_project_archive(&mut self, cx: &mut Context<Self>) {
        let Some(mut batch) = self.project_archive.take() else {
            return;
        };
        if let Some(tree) = batch.jobs.pop_front() {
            let owner = tree[0].0.clone();
            self.begin_frozen_archive_review(&owner, tree, Some(&batch.clients), cx);
            self.project_archive = Some(batch);
            return;
        }
        // only reached through successful completion callbacks or explicit empty-scope confirmation.
        let catalogs = batch.catalogs;
        let view = cx.new(|cx| Review::new("Retiring project catalog", "", None, 0, cx));
        view.update(cx, |v, _| {
            v.confirmation =
                Some("All frozen conversations completed. Saving catalog retirement...".into());
            v.mark_working();
        });
        self.archive_review = Some(view.clone());
        cx.spawn(async move |this, cx| {
            let results = cx.background_executor().spawn(async move {
                let mut results = Vec::new();
                for target in catalogs {
                    let desired = WorkProject { archived: true, ..target.previous.clone() };
                    let result = match target.client.put_work_project(&desired, Some(&target.previous)) {
                        Ok(_) => Ok(()),
                        Err(error) => match target.client.work_projects() {
                            Ok(records) if records.iter().any(|p| p == &desired) => Ok(()),
                            _ => Err(format!("{}: {error}. Reload and confirm a new frozen scope; concurrent edits were not overwritten.", target.machine)),
                        },
                    };
                    results.push((target.machine, desired, result));
                }
                results
            }).await;
            let _ = this.update(cx, |root, cx| {
                let mut errors = Vec::new();
                for (machine, desired, result) in results {
                    match result {
                        Err(error) => errors.push(error),
                        Ok(()) => if let Ok(machines) = &mut root.machines
                            && let Some(m) = machines.iter_mut().find(|m| m.server.machine == machine)
                            && let Ok(projects) = &mut m.work_projects
                            && let Some(p) = projects.iter_mut().find(|p| p.id == desired.id) { *p = desired; },
                    }
                }
                if root.archive_review.as_ref() == Some(&view) { root.archive_review = None; }
                root.place_projects();
                if !errors.is_empty() { root.report("failed", "Project archive partially completed", errors.join("\n"), cx); }
                cx.notify();
            });
        }).detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[ev_gui::test]
    fn project_requires_scope_and_separate_root_reviews_before_catalog(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let id = "f".repeat(32);
        let catalog = WorkProject {
            archived: false,
            id: id.clone(),
            name: "Research".into(),
            description: None,
        };
        let one = serde_json::json!({"id":"a".repeat(32),"cwd":"/one","status":"idle","updated":"2026-10-23T12:00:00Z","project_id":id,"label":{"summary":"one"}});
        let two = serde_json::json!({"id":"b".repeat(32),"cwd":"/two","status":"idle","updated":"2026-10-23T12:00:00Z","project_id":id,"label":{"summary":"two"}});
        let (client, task) = super::super::archive_review::tests::stub(vec![
            (200, serde_json::json!([one, two])),
            (200, serde_json::json!([catalog])),
            (200, serde_json::json!({})),
            (200, serde_json::json!({})),
            (
                200,
                serde_json::json!(WorkProject {
                    archived: true,
                    ..catalog
                }),
            ),
        ]);
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            let mut machines = super::super::fixture::listing(std::iter::empty());
            machines[0].server.client = client;
            root.machines = Ok(machines);
            root
        });
        root.update(cx, |root, cx| root.begin_project_archive(id, cx));
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert_eq!(root.project_archive.as_ref().unwrap().jobs.len(), 2);
            assert!(root.archive_review_visible(cx));
            let view = root.archive_review.clone().unwrap();
            assert!(view.read(cx).confirmation.is_some());
            view.update(cx, Review::submit);
        });
        root.update(cx, |root, cx| {
            let view = root.archive_review.clone().unwrap();
            assert!(view.read(cx).confirmation.is_none());
            assert_eq!(view.read(cx).summary.read(cx).text(), "one");
            view.update(cx, Review::submit);
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert!(root.project_archive.is_some());
            let view = root.archive_review.clone().unwrap();
            assert_eq!(view.read(cx).summary.read(cx).text(), "two");
            view.update(cx, Review::submit);
        });
        cx.run_until_parked();
        let bodies = task.join().unwrap();
        assert_eq!(bodies[2]["review"]["summary"], "one");
        assert_eq!(bodies[3]["review"]["summary"], "two");
        assert_eq!(bodies[4]["definition"]["archived"], true);
    }

    #[ev_gui::test]
    fn empty_project_requires_explicit_catalog_confirmation_and_cancel_has_no_effect(
        cx: &mut ev_gui::TestAppContext,
    ) {
        for confirm in [false, true] {
            let project = WorkProject {
                archived: false,
                id: "a".repeat(32),
                name: "Empty".into(),
                description: Some("keep identity".into()),
            };
            let mut responses = vec![
                (200, serde_json::json!([])),
                (200, serde_json::json!([project])),
            ];
            if confirm {
                responses.push((
                    200,
                    serde_json::json!(WorkProject {
                        archived: true,
                        ..project.clone()
                    }),
                ));
            }
            let (client, task) = super::super::archive_review::tests::stub(responses);
            let (_, rx) = async_channel::bounded(1);
            let root = cx.new(|cx| {
                let mut root = Root::with_feed(
                    None,
                    rx,
                    crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                    cx,
                );
                let mut machines = super::super::fixture::listing(std::iter::empty());
                machines[0].server.client = client;
                root.machines = Ok(machines);
                root
            });
            root.update(cx, |root, cx| {
                root.begin_project_archive(project.id.clone(), cx);
            });
            cx.run_until_parked();
            root.update(cx, |root, cx| {
                assert!(root.archive_review_visible(cx));
                let view = root.archive_review.clone().unwrap();
                assert!(
                    view.read(cx)
                        .confirmation
                        .as_ref()
                        .unwrap()
                        .contains("catalog-only")
                );
                if confirm {
                    view.update(cx, Review::submit);
                } else {
                    view.update(cx, |_, cx| cx.emit(ReviewEvent::Cancel));
                }
            });
            cx.run_until_parked();
            let bodies = task.join().unwrap();
            assert_eq!(bodies.len(), if confirm { 3 } else { 2 });
            if confirm {
                assert_eq!(bodies[2]["definition"]["id"], project.id);
                assert_eq!(bodies[2]["definition"]["archived"], true);
                assert_eq!(bodies[2]["previous"]["description"], "keep identity");
            }
        }
    }

    #[ev_gui::test]
    fn pending_capture_cannot_submit_and_cancel_invalidates_late_listing(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let project = WorkProject {
            archived: false,
            id: "a".repeat(32),
            name: "Empty".into(),
            description: None,
        };
        let (client, task) = super::super::archive_review::tests::stub(vec![
            (200, serde_json::json!([])),
            (200, serde_json::json!([project])),
        ]);
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            let mut machines = super::super::fixture::listing(std::iter::empty());
            machines[0].server.client = client;
            root.machines = Ok(machines);
            root
        });
        // both actions happen before the UI executor can publish capture completion.
        root.update(cx, |root, cx| {
            root.begin_project_archive(project.id, cx);
            let view = root.archive_review.clone().unwrap();
            assert_eq!(
                view.read(cx).confirmation_phase,
                ConfirmationPhase::Capturing
            );
            view.update(cx, Review::submit);
            assert!(
                !view.read(cx).working(),
                "loading is not an archive approval"
            );
            assert!(root.project_archive.is_none());
            view.update(cx, |_, cx| cx.emit(ReviewEvent::Cancel));
        });
        cx.run_until_parked();
        root.update(cx, |root, _| {
            assert!(root.archive_review.is_none());
            assert!(root.project_archive.is_none());
        });
        assert_eq!(task.join().unwrap().len(), 2);
    }

    #[test]
    fn frozen_scope_rejects_unknown_parent_machine_alias() {
        let mut owner = super::super::fixture::session(1);
        owner.project_id = Some("p".into());
        let mut child = super::super::fixture::session(2);
        child.parent = Some(ev_protocol::Parent {
            session: owner.id.clone(),
            machine: "host-name".into(),
            call: "c".into(),
        });
        let all = vec![
            (("local".into(), owner.id.clone()), owner),
            (("worker".into(), child.id.clone()), child),
        ];
        assert!(
            freeze_jobs("p", &all).is_err(),
            "an unresolved durable identity must not silently omit a descendant"
        );
    }

    #[test]
    fn frozen_scope_matches_route_case_and_rechecks_archived_resources() {
        let mut owner = super::super::fixture::session(1);
        owner.project_id = Some("p".into());
        owner.archive = Some(ev_client::Archive {
            complete: true,
            keep_workspace: false,
        });
        let mut child = super::super::fixture::session(2);
        child.parent = Some(ev_protocol::Parent {
            session: owner.id.clone(),
            machine: "MAC".into(),
            call: "c".into(),
        });
        child.archive = owner.archive.clone();
        let all = vec![
            (("mac".into(), owner.id.clone()), owner),
            (("worker".into(), child.id.clone()), child),
        ];
        let jobs = freeze_jobs("p", &all).unwrap();
        assert_eq!(
            jobs.len(),
            1,
            "durable archive flags cannot prove live resource cleanup"
        );
        assert_eq!(jobs[0].len(), 2);
    }

    #[test]
    fn frozen_scope_never_joins_equal_session_ids_on_different_machines() {
        let mut owner = super::super::fixture::session(1);
        owner.project_id = Some("p".into());
        let mut child = super::super::fixture::session(2);
        child.parent = Some(ev_protocol::Parent {
            session: owner.id.clone(),
            machine: "xps".into(),
            call: "c".into(),
        });
        let mut legacy = child.clone();
        legacy.id = "legacy".into();
        legacy.parent.as_mut().unwrap().machine.clear();
        let all = vec![
            (("mac".into(), owner.id.clone()), owner),
            (("xps".into(), child.id.clone()), child),
            (("xps".into(), legacy.id.clone()), legacy),
        ];
        let jobs = freeze_jobs("p", &all).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].len(), 1);
    }

    #[test]
    fn frozen_scope_deduplicates_conversations() {
        let mut normal = super::super::fixture::session(1);
        normal.project_id = Some("p".into());
        let key = |s: SessionInfo| (("mac".into(), s.id.clone()), s);
        let jobs = freeze_jobs("p", &[key(normal.clone()), key(normal)]).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].len(), 1);
    }

    #[test]
    fn unavailable_machine_blocks_capture_instead_of_proving_empty_project() {
        let client = Client::new(
            ev_client::Endpoint::Socket("/no-such-project-capture.sock".into()),
            "test",
        );
        assert!(capture("p", vec![("offline".into(), client)]).is_err());
    }

    #[test]
    fn frozen_scope_uses_ownership_not_fork_nesting_and_includes_closed_descendants() {
        let mut root = super::super::fixture::session(1);
        root.project_id = Some("p".into());
        root.status = "closed".into();
        let mut child = super::super::fixture::session(2);
        child.parent = Some(ev_protocol::Parent {
            session: root.id.clone(),
            machine: "mac".into(),
            call: "c".into(),
        });
        let mut fork = super::super::fixture::session(3);
        fork.project_id = Some("p".into());
        fork.fork = Some(ev_protocol::Fork {
            session: root.id.clone(),
            seq: 1,
        });
        let all = vec![root, child, fork]
            .into_iter()
            .map(|s| (("mac".into(), s.id.clone()), s))
            .collect::<Vec<_>>();
        let jobs = freeze_jobs("p", &all).unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(
            jobs[0].len(),
            1,
            "independent fork is reviewed before its workspace owner"
        );
        assert_eq!(jobs[1].len(), 2);
    }
}
