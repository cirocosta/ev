//! Deleting archived sessions for good: a plan captured from the listing,
//! a confirmation, and requests sent off the UI thread, children first.
use super::listing::{Keys, Slot, configured_groups, is_child, nest, project_slots};
use super::sidebar::Archive;
use super::{Key, Root, archived, entries};
use crate::cards::clickable;
use crate::theme;
use ev_client::{Client, SessionInfo};
use gpui::{AnyElement, Context, FontWeight, ParentElement, Styled, div, prelude::*, px};
use std::collections::HashSet;
use std::fmt::Write;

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
    /// The session whose workspace a server refused to remove, and why;
    /// the next attempt discards that workspace's work, and only its.
    dirty: Option<(Key, String)>,
    running: bool,
}

impl Confirmation {
    fn toggle_workspace(&mut self) {
        self.workspace = !self.workspace;
        self.dirty = None;
    }
}

/// What a deletion did: the sessions it removed, and the error that
/// stopped it, with the session when its workspace was dirty.
type Outcome = (Vec<Key>, Option<(Option<Key>, String)>);

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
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
        if self.deletion.as_ref().is_some_and(|d| d.running) {
            return;
        }
        match self.capture_delete(roots) {
            Ok(targets) if !targets.is_empty() => {
                if self.delete_blocked_by_drafts(&targets, cx) {
                    cx.notify();
                    return;
                }
                let workspace = targets.iter().any(|t| t.session.workspace.is_some());
                self.deletion = Some(Confirmation {
                    targets,
                    workspace,
                    dirty: None,
                    running: false,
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
        // a live parent may follow its delegation again and start the
        // child afresh.
        let kept = |t: &Target| !out.iter().any(|o| o.key == t.key);
        let live_parent = out.iter().any(|t| {
            all.iter().any(|p| {
                is_child((&t.key.0, &t.session), (&p.key.0, &p.session))
                    && !archived(&p.session)
                    && kept(p)
            })
        });
        if live_parent {
            return Err("Archive the parent session before deleting its subagent".into());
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
        let Some(plan) = self.deletion.as_mut().filter(|p| !p.running) else {
            return;
        };
        let plan = plan.clone();
        // drafts can change while the confirmation is open.
        if self.delete_blocked_by_drafts(&plan.targets, cx) {
            cx.notify();
            return;
        }
        if let Some(open) = &mut self.deletion {
            open.running = true;
        }
        let task = cx.background_executor().spawn(async move {
            let outcome = send_deletes(&plan);
            (plan, outcome)
        });
        cx.spawn(async move |this, cx| {
            let (plan, outcome) = task.await;
            let _ = this.update(cx, |root, cx| root.deleted(plan, outcome, cx));
        })
        .detach();
        cx.notify();
    }

    /// Drops what the deletion removed from the window, and reopens the
    /// confirmation when a dirty workspace stopped it.
    fn deleted(
        &mut self,
        mut plan: Confirmation,
        (removed, error): Outcome,
        cx: &mut Context<Self>,
    ) {
        self.deletion = None;
        for key in &removed {
            self.retained.remove(key);
            if self.selected.as_ref() == Some(key) {
                self.selected = None;
                self.session = None;
            }
        }
        if let Ok(machines) = &mut self.machines {
            for m in machines {
                if let Ok(sessions) = &mut m.sessions {
                    sessions
                        .retain(|s| !removed.contains(&(m.server.machine.clone(), s.id.clone())));
                }
            }
        }
        if !removed.is_empty() {
            self.notice = Some(format!(
                "Deleted {}",
                count(removed.len(), "session", "sessions")
            ));
        }
        match error {
            Some((Some(key), text)) => {
                plan.targets.retain(|t| !removed.contains(&t.key));
                plan.dirty = Some((key, text));
                plan.running = false;
                self.deletion = Some(plan);
            }
            Some((None, text)) => self.notice = Some(text),
            None => (),
        }
        cx.notify();
    }

    pub(super) fn delete_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let plan = self.deletion.as_ref()?;
        let managed = plan
            .targets
            .iter()
            .filter(|t| t.session.workspace.is_some())
            .count();
        let title = match plan.targets.len() {
            1 => "Delete this archived session?".to_string(),
            n => format!("Delete {n} archived sessions?"),
        };
        let body = div()
            .px_6()
            .pt_5()
            .pb_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(muted(describe(plan)))
            .children((managed > 0).then(|| Self::workspace_choice(plan, managed, cx)))
            .children(plan.dirty.clone().map(|(_, reason)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(12.5))
                    .child(div().text_color(theme::danger()).child(reason))
                    .child(muted(
                        "Delete again to discard that work, or turn off workspace \
                         removal to keep the files."
                            .into(),
                    ))
            }));
        let dialog = div()
            .id("delete-dialog")
            .occlude()
            .w(px(440.))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_lg()
            .text_color(theme::text())
            .child(body)
            .child(Self::dialog_footer(plan, cx));
        Some(
            gpui::deferred(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(backdrop())
                    .occlude()
                    .child(dialog),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    fn dialog_footer(plan: &Confirmation, cx: &mut Context<Self>) -> gpui::Div {
        let label = match (plan.running, plan.dirty.is_some()) {
            (true, _) => "Deleting...",
            (false, true) => "Discard and delete",
            (false, false) => "Delete",
        };
        div()
            .px_6()
            .py_3()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .rounded_b(px(12.))
            .border_t_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(
                crate::notify::button("delete-cancel".into(), "Cancel", false, false)
                    .h(px(30.))
                    .px_3()
                    .text_size(px(13.))
                    .when(!plan.running, |b| {
                        b.on_click(cx.listener(|root, _, _, cx| {
                            root.deletion = None;
                            cx.notify();
                        }))
                    }),
            )
            .child(
                clickable("delete-confirm")
                    .h(px(30.))
                    .px_4()
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .bg(theme::danger())
                    .text_color(theme::on_attention())
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .when(plan.running, |b| b.opacity(0.6))
                    .when(!plan.running, |b| {
                        b.hover(|b| b.opacity(0.88))
                            .on_click(cx.listener(|root, _, window, cx| {
                                root.focus.focus(window);
                                root.execute_delete(cx);
                            }))
                    })
                    .child(label),
            )
    }

    fn workspace_choice(plan: &Confirmation, managed: usize, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                clickable("delete-workspace")
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(13.))
                    .when(!plan.running, |b| {
                        b.on_click(cx.listener(|root, _, _, cx| {
                            if let Some(p) = &mut root.deletion {
                                p.toggle_workspace();
                            }
                            cx.notify();
                        }))
                    })
                    .child(crate::notify::center::switch(plan.workspace))
                    .child(format!(
                        "Also remove {}",
                        count(managed, "managed workspace", "managed workspaces")
                    )),
            )
            .child(muted(
                "Only directories ev created for these sessions; repository caches stay. \
                 ev refuses a workspace another session still uses."
                    .into(),
            ))
            .into_any_element()
    }
}

/// Checks every server first, then deletes in order, stopping at the
/// first failure.
fn send_deletes(plan: &Confirmation) -> Outcome {
    let mut checked = HashSet::new();
    for t in &plan.targets {
        if !checked.insert(&t.key.0) {
            continue;
        }
        match t.client.info() {
            Ok(info) if info.capabilities.iter().any(|c| c == "session-delete") => {}
            Ok(_) => {
                let text = format!("Upgrade ev on {} to delete sessions there", t.key.0);
                return (Vec::new(), Some((None, text)));
            }
            Err(e) => return (Vec::new(), Some((None, format!("{}: {e}", t.key.0)))),
        }
    }
    let mut removed = Vec::new();
    for t in &plan.targets {
        let workspace = plan.workspace && t.session.workspace.is_some();
        let force = plan.dirty.as_ref().is_some_and(|(key, _)| key == &t.key);
        if let Err(e) = t.client.delete_session(&t.key.1, workspace, force) {
            let name = match t.session.display_title() {
                "" => t.key.1.as_str(),
                title => title,
            };
            if e.code() == Some("workspace_dirty") {
                return (removed, Some((Some(t.key.clone()), dirty_reason(name, &e))));
            }
            return (removed, Some((None, format!("{name}: {e}"))));
        }
        removed.push(t.key.clone());
    }
    (removed, None)
}

/// What the deletion removes, in a sentence or two.
fn describe(plan: &Confirmation) -> String {
    let mut about = if plan.targets.len() == 1 {
        "Its history and attachments are removed for good."
    } else {
        "Their history and attachments are removed for good."
    }
    .to_string();
    let children = plan
        .targets
        .iter()
        .filter(|t| t.session.parent.is_some())
        .count();
    if children == 0 {
        return about;
    }
    let machines = plan
        .targets
        .iter()
        .map(|t| &t.key.0)
        .collect::<HashSet<_>>()
        .len();
    let _ = write!(
        about,
        " This includes {}, deleted first",
        count(children, "subagent", "subagents")
    );
    if machines > 1 {
        let _ = write!(about, ", on {machines} machines");
    }
    about.push_str("; if one fails, the rest are kept.");
    about
}

/// Says what a server found in a workspace it refused to remove: the
/// detail after its fixed message, such as "modified, untracked, or
/// ignored files".
fn dirty_reason(name: &str, e: &ev_client::Error) -> String {
    let text = match e {
        ev_client::Error::Refused { text, .. } => text.as_str(),
        _ => "",
    };
    let detail = text.rsplit_once(": ").map_or(text, |(_, detail)| detail);
    format!("{name}: its workspace has uncommitted files or unpushed commits ({detail}).")
}

fn muted(text: String) -> gpui::Div {
    div()
        .text_size(px(12.5))
        .text_color(theme::muted())
        .child(text)
}

/// The dim layer under a dialog.
fn backdrop() -> gpui::Rgba {
    let mut c = gpui::rgb(0x0000_0000);
    c.a = if theme::is_dark() { 0.45 } else { 0.18 };
    c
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
                dirty: Some((("mac".into(), "a".into()), "dirty".into())),
                running: false,
            };
            plan.toggle_workspace();
            assert_eq!(plan.workspace, !workspace);
            assert!(plan.dirty.is_none());
        }
    }

    #[gpui::test]
    fn live_parent_blocks_child(cx: &mut gpui::TestAppContext) {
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
                target("mac", "parent", None, "idle").session,
                target("mac", "child", Some("parent"), "closed").session,
            ];
            root.machines = Ok(super::super::fixture::listing(sessions.into_iter()));
            root
        });
        root.update(cx, |root, cx| {
            root.prepare_delete(vec![("mac".into(), "child".into())], cx);
            assert!(root.deletion.is_none());
            assert!(root.notice.as_ref().unwrap().contains("parent"));
        });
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
            assert!(root.deletion.as_ref().is_none_or(|d| !d.running));
            assert!(root.notice.as_ref().unwrap().contains("file drafts"));
            root.retained.clear();
            root.prepare_delete(vec![key.clone()], cx);
            assert!(root.deletion.is_some());
            // a draft appeared after confirmation opened.
            root.retained.insert(key.clone(), view.clone());
            root.execute_delete(cx);
            assert!(root.deletion.as_ref().is_none_or(|d| !d.running));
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
            assert!(plan.dirty.is_none());
            assert!(root.deletion.as_ref().is_none_or(|d| !d.running));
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
            assert!(plan.dirty.is_none());
            assert!(root.deletion.as_ref().is_none_or(|d| !d.running));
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
