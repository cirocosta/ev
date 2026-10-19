//! Captured, irreversible deletion plans; network work never runs on the UI owner.
use super::listing::{Keys, Slot, configured_groups, is_child, nest, project_slots};
use super::sidebar::Archive;
use super::{Key, Root, archived, entries};
use crate::theme;
use ev_client::{Client, SessionInfo};
use gpui::{AnyElement, Context, ParentElement, Styled, div, prelude::*, px};
use std::collections::HashSet;

#[derive(Default, PartialEq, Eq)]
pub(super) enum Execution {
    #[default]
    Idle,
    Running,
}

#[derive(Clone)]
struct Target {
    key: Key,
    session: SessionInfo,
    client: Client,
}
#[derive(Clone)]
pub(super) struct Confirmation {
    targets: Vec<Target>,
    workspace: bool,
    dirty: bool,
}

impl Confirmation {
    fn toggle_workspace(&mut self) {
        self.workspace = !self.workspace;
        self.dirty = false;
    }
}

// reject cycles rather than treating an incomplete traversal as safe.
fn visit(
    key: &Key,
    all: &[Target],
    active: &mut HashSet<Key>,
    done: &mut HashSet<Key>,
    out: &mut Vec<Target>,
) -> Result<(), String> {
    if done.contains(key) {
        return Ok(());
    }
    if !active.insert(key.clone()) {
        return Err("Subagent cycle; deletion refused".into());
    }
    let target = all
        .iter()
        .find(|t| &t.key == key)
        .ok_or("Session is no longer listed")?;
    if !archived(&target.session) {
        return Err("Archive every subagent before deleting this tree".into());
    }
    for child in all
        .iter()
        .filter(|t| is_child((&t.key.0, &t.session), (&target.key.0, &target.session)))
    {
        visit(&child.key, all, active, done, out)?;
    }
    active.remove(key);
    done.insert(key.clone());
    out.push(target.clone());
    Ok(())
}

impl Root {
    pub(super) fn delete_group(&mut self, archive: &Archive, cx: &mut Context<Self>) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let all = entries(machines);
        let keys = Keys::new(&all);
        let machine = match archive {
            Archive::Sessions(group) => group.machine.as_deref(),
            Archive::Projects(machine) => machine.as_deref(),
        };
        // match the sidebar's scope before nesting: machine lists include routine runs.
        let scoped: Vec<_> = all
            .iter()
            .copied()
            .filter(|(m, s)| machine.map_or_else(|| s.routine.is_none(), |name| name == *m))
            .collect();
        let (top, _) = nest(&scoped);
        let (groups, configured) = configured_groups(&top, &keys, machines, machine);
        let mut gone = false;
        let mut roots = Vec::new();
        for slot in project_slots(groups, true, &configured) {
            match slot {
                Slot::Archived(_) => gone = true,
                Slot::Project(key, members) => {
                    let selected = match archive {
                        Archive::Sessions(group) => key == group.key,
                        Archive::Projects(_) => gone,
                    };
                    if selected {
                        roots.extend(
                            members
                                .into_iter()
                                .filter(|(_, s)| archived(s))
                                .map(|(m, s)| (m.to_string(), s.id.clone())),
                        );
                    }
                }
            }
        }
        self.prepare_delete(roots, cx);
    }

    pub(super) fn prepare_delete(&mut self, roots: Vec<Key>, cx: &mut Context<Self>) {
        self.menu = None;
        if self.deleting == Execution::Running {
            return;
        }
        let result = self.capture_delete(roots);
        match result {
            Ok(targets) if !targets.is_empty() => {
                if self.delete_blocked_by_drafts(&targets, cx) {
                    cx.notify();
                    return;
                }
                let workspace = targets.iter().any(|t| t.session.workspace.is_some());
                self.deletion = Some(Confirmation {
                    targets,
                    workspace,
                    dirty: false,
                });
            }
            Ok(_) => (),
            Err(e) => self.notice = Some(e),
        }
        cx.notify();
    }

    fn capture_delete(&self, roots: Vec<Key>) -> Result<Vec<Target>, String> {
        let machines = self.machines.as_ref().map_err(Clone::clone)?;
        // an unavailable peer could hide a child; do not discard its parent.
        if machines
            .iter()
            .any(|m| m.stale.is_some() || m.sessions.is_err())
        {
            return Err("Refresh all machines before deleting; a peer is offline".into());
        }
        let all: Vec<_> = entries(machines)
            .into_iter()
            .map(|(m, s)| Target {
                key: (m.into(), s.id.clone()),
                session: s.clone(),
                client: machines
                    .iter()
                    .find(|v| v.server.machine == m)
                    .unwrap()
                    .server
                    .client
                    .clone(),
            })
            .collect();
        let mut out = Vec::new();
        let (mut active, mut done) = (HashSet::new(), HashSet::new());
        for key in roots {
            visit(&key, &all, &mut active, &mut done, &mut out)?;
        }
        Ok(out)
    }

    fn delete_blocked_by_drafts(&mut self, targets: &[Target], cx: &mut Context<Self>) -> bool {
        let blocked = targets.iter().any(|target| {
            self.retained
                .get(&target.key)
                .is_some_and(|view| view.read(cx).file_blocks_close(cx))
        });
        if blocked {
            self.notice = Some(
                "Save or explicitly discard file drafts in the targeted sessions before deleting"
                    .into(),
            );
        }
        blocked
    }

    fn execute_delete(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.deletion.take() else {
            return;
        };
        // drafts can change while the confirmation is open.
        if self.delete_blocked_by_drafts(&plan.targets, cx) {
            self.deletion = Some(plan);
            cx.notify();
            return;
        }
        self.deleting = Execution::Running;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut removed = Vec::new();
                    let mut error = None;
                    // preflight every target before the first irreversible request.
                    for t in &plan.targets {
                        match t.client.info() {
                            Ok(info) if info.capabilities.iter().any(|c| c == "session-delete") => {
                            }
                            Ok(_) => {
                                error = Some((
                                    false,
                                    format!(
                                        "{}: upgrade server (session-delete required)",
                                        t.key.0
                                    ),
                                ));
                                break;
                            }
                            Err(e) => {
                                error = Some((false, format!("{}: {e}", t.key.0)));
                                break;
                            }
                        }
                    }
                    if error.is_none() {
                        for t in &plan.targets {
                            match t.client.delete_session(
                                &t.key.1,
                                plan.workspace && t.session.workspace.is_some(),
                                plan.dirty,
                            ) {
                                Ok(()) => removed.push(t.key.clone()),
                                Err(e) => {
                                    error = Some((
                                        e.code() == Some("workspace_dirty"),
                                        format!(
                                            "{}/{}: {e}; remaining parents kept",
                                            t.key.0, t.key.1
                                        ),
                                    ));
                                    break;
                                }
                            }
                        }
                    }
                    (plan, removed, error)
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                let (mut plan, removed, error) = result;
                root.deleting = Execution::Idle;
                for key in &removed {
                    root.retained.remove(key);
                    if root.selected.as_ref() == Some(key) {
                        root.selected = None;
                        root.session = None;
                    }
                }
                if let Ok(machines) = &mut root.machines {
                    for m in machines {
                        if let Ok(sessions) = &mut m.sessions {
                            sessions.retain(|s| {
                                !removed.contains(&(m.server.machine.clone(), s.id.clone()))
                            });
                        }
                    }
                }
                root.notice = Some(format!("Permanently deleted {} sessions", removed.len()));
                if let Some((dirty, text)) = error {
                    root.notice = Some(text);
                    if dirty {
                        plan.targets.retain(|t| !removed.contains(&t.key));
                        plan.dirty = true;
                        root.deletion = Some(plan);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn delete_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let plan = self.deletion.as_ref()?;
        let managed = plan
            .targets
            .iter()
            .filter(|t| t.session.workspace.is_some())
            .count();
        let children = plan
            .targets
            .iter()
            .filter(|t| t.session.parent.is_some())
            .count();
        let label = if plan.dirty {
            "Discard local changes and commits not known on a remote, then permanently delete"
        } else {
            "Permanently delete"
        };
        Some(div().absolute().inset_0().flex().items_center().justify_center().occlude()
            .child(div().w(px(480.)).p_4().rounded_lg().bg(theme::raised()).text_color(theme::text()).flex().flex_col().gap_3()
                .child(format!("Permanently delete {} archived sessions ({} subagents, including other machines)?", plan.targets.len(), children))
                .child("History and attachments cannot be recovered. Children are deleted first. A failure keeps remaining parents.")
                .child(div().id("delete-workspace")
                    .cursor_pointer()
                    .child(format!("[{}] Remove {} managed workspaces (not shared or unowned directories)", if plan.workspace { "x" } else { " " }, managed))
                    .on_click(cx.listener(|root, _, _, cx| { if let Some(p) = &mut root.deletion { p.toggle_workspace(); } cx.notify(); })))
                .children(plan.dirty.then(|| div().child("Workspace has local changes or commits not known on a remote. Cancel to view history, uncheck workspace removal to keep files, or discard these changes irreversibly. Force does not bypass ownership or sharing checks.")))
                .child(div().id("confirm-delete").cursor_pointer().child(label).on_click(cx.listener(|root, _, window, cx| { root.focus.focus(window); root.execute_delete(cx); })))
                .child(div().id("cancel-delete").cursor_pointer().child("Cancel").on_click(cx.listener(|root, _, _, cx| { root.deletion = None; cx.notify(); }))))
            .into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target(machine: &str, id: &str, parent: Option<&str>, status: &str) -> Target {
        let session = serde_json::from_value(serde_json::json!({
            "id": id, "cwd": "/tmp", "status": status, "updated": "2026-01-01T00:00:00Z",
            "parent": parent.map(|p| serde_json::json!({"session": p, "machine": "other", "call": "tool-1"}))
        }))
        .unwrap();
        Target {
            key: (machine.into(), id.into()),
            session,
            client: Client::new(ev_client::Endpoint::Tcp("localhost:1".into()), "test"),
        }
    }
    fn ordered(all: &[Target]) -> Result<Vec<Target>, String> {
        let mut out = Vec::new();
        visit(
            &all[0].key,
            all,
            &mut HashSet::new(),
            &mut HashSet::new(),
            &mut out,
        )?;
        Ok(out)
    }
    #[test]
    fn dirty_refusal_allows_workspace_choice_without_force() {
        for workspace in [false, true] {
            let mut plan = Confirmation {
                targets: Vec::new(),
                workspace,
                dirty: true,
            };
            plan.toggle_workspace();
            assert_eq!(plan.workspace, !workspace);
            assert!(!plan.dirty);
        }
        let mut plan = Confirmation {
            targets: Vec::new(),
            workspace: true,
            dirty: false,
        };
        plan.toggle_workspace();
        assert!(!plan.workspace);
    }

    #[gpui::test]
    fn targeted_retained_draft_blocks_prepare_and_execute(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext;
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::root::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(std::iter::once(
                target("mac", "parent", None, "closed").session,
            )));
            root
        });
        let (_, rx) = async_channel::unbounded();
        let view = cx.new(|cx| {
            crate::session::SessionView::with_feed(
                "mac".into(),
                "parent".into(),
                target("mac", "parent", None, "closed").client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        view.update(cx, crate::session::SessionView::stage_file_draft);
        let key = ("mac".into(), "parent".into());
        root.update(cx, |root, cx| {
            root.retained.insert(key.clone(), view.clone());
            root.prepare_delete(vec![key.clone()], cx);
            assert!(root.deletion.is_none());
            assert!(root.deleting == Execution::Idle);
            assert!(root.notice.as_ref().unwrap().contains("file drafts"));
            root.retained.clear();
            root.prepare_delete(vec![key.clone()], cx);
            assert!(root.deletion.is_some());
            // a draft appeared after confirmation opened.
            root.retained.insert(key.clone(), view.clone());
            root.execute_delete(cx);
            assert!(root.deleting == Execution::Idle);
            assert!(root.deletion.is_some());
            assert!(root.retained.contains_key(&key));
            assert_eq!(
                root.machines.as_ref().unwrap()[0]
                    .sessions
                    .as_ref()
                    .unwrap()
                    .len(),
                1
            );
            // drafts in unrelated retained sessions must not veto this target.
            root.retained.clear();
            root.retained
                .insert(("mac".into(), "unrelated".into()), view);
            let targets = root.deletion.as_ref().unwrap().targets.clone();
            assert!(!root.delete_blocked_by_drafts(&targets, cx));
        });
    }

    #[gpui::test]
    fn bulk_delete_matches_sidebar_roots(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext;
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::root::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            let sessions = [
                ("configured", "host/a", None, "closed"),
                ("archived", "host/b", None, "closed"),
                ("live-parent", "host/c", None, "idle"),
                ("nested", "host/b", Some("live-parent"), "closed"),
            ]
            .map(|(id, repo, parent, status)| {
                let mut s = target("mac", id, parent, status).session;
                s.repo = repo.into();
                s
            });
            let mut machines = super::super::fixture::listing(sessions.into_iter());
            machines[0].projects = Ok(vec![ev_client::ConfiguredProject {
                alias: "a".into(),
                repository: "https://host/a".into(),
                base_branch: "main".into(),
                repository_key: "host/a".into(),
                endpoint_hash: "hash".into(),
            }]);
            let mut remote = machines[0].clone();
            remote.server.machine = "remote".into();
            remote.projects = Ok(vec![]);
            remote.sessions = Ok(vec![
                target("remote", "child", Some("archived"), "closed").session,
            ]);
            machines.push(remote);
            root.machines = Ok(machines);
            root
        });
        root.update(cx, |root, cx| {
            for machine in [None, Some("mac".to_string())] {
                for archive in [
                    Archive::Projects(machine.clone()),
                    Archive::Sessions(super::super::sidebar::Group {
                        machine,
                        key: "host/b".into(),
                    }),
                ] {
                    root.deletion = None;
                    root.delete_group(&archive, cx);
                    let ids: Vec<_> = root
                        .deletion
                        .as_ref()
                        .unwrap()
                        .targets
                        .iter()
                        .map(|t| t.key.1.as_str())
                        .collect();
                    assert_eq!(ids, ["child", "archived"]);
                }
            }
        });
    }

    #[test]
    fn cross_machine_descendants_precede_parent() {
        let all = [
            target("a", "parent", None, "closed"),
            target("b", "child", Some("parent"), "closed"),
            target("c", "grandchild", Some("child"), "closed"),
        ];
        let out = ordered(&all).unwrap();
        assert_eq!(
            out.iter().map(|t| t.key.1.as_str()).collect::<Vec<_>>(),
            ["grandchild", "child", "parent"]
        );
    }
    #[test]
    fn running_child_blocks_tree() {
        assert!(
            ordered(&[
                target("a", "parent", None, "closed"),
                target("b", "child", Some("parent"), "running")
            ])
            .is_err()
        );
    }
    #[test]
    fn cycle_blocks_tree() {
        assert!(
            ordered(&[
                target("a", "parent", Some("child"), "closed"),
                target("b", "child", Some("parent"), "closed")
            ])
            .is_err()
        );
    }
    #[gpui::test]
    fn confirmation_captures_targets_without_sending(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext;
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::root::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(std::iter::once(
                target("mac", "parent", None, "closed").session,
            )));
            root
        });
        root.update(cx, |root, cx| {
            root.prepare_delete(vec![("mac".into(), "parent".into())], cx);
            let plan = root.deletion.as_ref().unwrap();
            assert_eq!(plan.targets.len(), 1);
            assert!(!plan.workspace);
            assert!(!plan.dirty);
            assert!(root.deleting == Execution::Idle);
            assert_eq!(
                root.machines.as_ref().unwrap()[0]
                    .sessions
                    .as_ref()
                    .unwrap()
                    .len(),
                1
            );
        });
    }
    #[gpui::test]
    fn managed_workspace_is_checked_by_default(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext;
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::root::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(std::iter::once({
                let mut s = target("mac", "parent", None, "closed").session;
                s.workspace = Some(ev_protocol::WorkspaceIntent::default());
                s
            })));
            root
        });
        root.update(cx, |root, cx| {
            root.prepare_delete(vec![("mac".into(), "parent".into())], cx);
            let plan = root.deletion.as_ref().unwrap();
            assert_eq!(plan.targets.len(), 1);
            assert!(plan.workspace);
            assert!(!plan.dirty);
            assert!(root.deleting == Execution::Idle);
            assert_eq!(
                root.machines.as_ref().unwrap()[0]
                    .sessions
                    .as_ref()
                    .unwrap()
                    .len(),
                1
            );
        });
    }
}
