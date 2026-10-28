//! Deleting archived sessions for good: a plan captured from the listing,
//! a confirmation, and requests sent off the UI thread, children first.
use super::ancestry::{Forest, top_level};
use super::listing::{Slot, configured_groups, project_slots};
use super::sidebar::Archive;
use super::{Key, Root, archived, entries};
use crate::cards::clickable;
use crate::theme;
use ev_client::{Client, SessionInfo};
use gpui::{AnyElement, Context, FontWeight, ParentElement, Styled, div, prelude::*, px};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

mod worker;
use worker::send_deletes;

#[derive(Clone)]
struct Target {
    key: Key,
    session: SessionInfo,
    client: Client,
}

#[derive(Clone)]
pub(super) struct Confirmation {
    targets: Vec<Target>,
    peers: Vec<(String, Client)>,
    skipped: Vec<String>,
    drafts: bool,
    running: bool,
}

#[derive(Default)]
struct Outcome {
    removed: Vec<Key>,
    failures: Vec<Failure>,
}

struct Failure {
    reason: String,
}

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// The listed sessions, indexed once so a tree walk looks each up
/// directly. Session ids are random, so a link names its parent by id
/// alone, as `listing::is_child` matches it.
struct Index<'a> {
    all: &'a [Target],
    by_key: HashMap<&'a Key, usize>,
    by_id: HashMap<&'a str, Vec<usize>>,
    children: HashMap<&'a str, Vec<usize>>,
}

impl<'a> Index<'a> {
    fn new(all: &'a [Target]) -> Self {
        let mut index = Self {
            all,
            by_key: HashMap::with_capacity(all.len()),
            by_id: HashMap::with_capacity(all.len()),
            children: HashMap::new(),
        };
        for (i, target) in all.iter().enumerate() {
            index.by_key.entry(&target.key).or_insert(i);
            index
                .by_id
                .entry(target.session.id.as_str())
                .or_default()
                .push(i);
            if let Some(link) = &target.session.parent {
                index
                    .children
                    .entry(link.session.as_str())
                    .or_default()
                    .push(i);
            }
        }
        index
    }

    /// Whether a listed session that is not archived started `target`.
    fn live_parent(&self, target: &Target) -> bool {
        target
            .session
            .parent
            .as_ref()
            .and_then(|link| self.by_id.get(link.session.as_str()))
            .is_some_and(|parents| parents.iter().any(|&p| !archived(&self.all[p].session)))
    }
}

// reject cycles rather than treating an incomplete traversal as safe.
fn visit(
    key: &Key,
    index: &Index,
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
    let target = index
        .by_key
        .get(key)
        .map(|&i| &index.all[i])
        .ok_or("Session is no longer listed")?;
    if !archived(&target.session) {
        return Err(
            "Active subagent history cannot be deleted; archive it separately first".into(),
        );
    }
    for &child in index
        .children
        .get(target.session.id.as_str())
        .into_iter()
        .flatten()
    {
        visit(&index.all[child].key, index, active, done, out)?;
    }
    active.remove(key);
    done.insert(key.clone());
    out.push(target.clone());
    Ok(())
}

impl Root {
    pub(super) fn delete_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        _: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" && self.deletion.as_ref().is_some_and(|p| !p.running) {
            self.deletion = None;
            cx.notify();
        }
        cx.stop_propagation();
    }

    pub(super) fn delete_group(&mut self, archive: &Archive, cx: &mut Context<Self>) {
        let Ok(machines) = &self.machines else {
            return;
        };
        // the same order as the sidebar, so children attach to the same copy.
        let mut all = entries(machines);
        super::listing::sort_created(&mut all);
        let machine = match archive {
            Archive::Sessions(group) => group.machine.as_deref(),
            Archive::Projects(machine) => machine.as_deref(),
        };
        // match the sidebar's scope and top level, so this deletes what its
        // archived row shows.
        let scoped: Vec<_> = all
            .iter()
            .copied()
            .filter(|(m, _)| machine.is_none_or(|name| name == *m))
            .collect();
        let forest = Forest::new(&scoped, &self.seen);
        let top = top_level(forest.as_ref(), &scoped);
        let (groups, configured) = configured_groups(&top, machines, machine);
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
        self.deletion = None;
        match self.capture_delete(roots) {
            Ok((targets, skipped)) if !targets.is_empty() => {
                let drafts = self.delete_has_drafts(&targets, cx);
                let peers = self
                    .machines
                    .as_ref()
                    .unwrap()
                    .iter()
                    .map(|m| (m.server.machine.clone(), m.server.client.clone()))
                    .collect();
                self.deletion = Some(Confirmation {
                    targets,
                    skipped,
                    peers,
                    drafts,
                    running: false,
                });
            }
            Ok((_, skipped)) => {
                if !skipped.is_empty() {
                    self.report(
                        "failed",
                        "Could not delete sessions",
                        skipped.join("\n"),
                        cx,
                    );
                }
            }
            Err(e) => self.report("failed", "Could not delete sessions", e, cx),
        }
        cx.notify();
    }

    fn capture_delete(&self, roots: Vec<Key>) -> Result<(Vec<Target>, Vec<String>), String> {
        let machines = self.machines.as_ref().map_err(Clone::clone)?;
        // an unavailable peer could hide a child; do not discard its parent.
        if machines
            .iter()
            .any(|m| m.stale.is_some() || m.sessions.is_err())
        {
            return Err("Refresh all machines before deleting; a peer is offline".into());
        }
        let clients: HashMap<&str, &Client> = machines
            .iter()
            .map(|m| (m.server.machine.as_str(), &m.server.client))
            .collect();
        let all: Vec<_> = entries(machines)
            .into_iter()
            .map(|(m, s)| Target {
                key: (m.into(), s.id.clone()),
                session: s.clone(),
                client: clients[m].clone(),
            })
            .collect();
        let index = Index::new(&all);
        let mut out = Vec::new();
        let mut taken = HashSet::new();
        let mut skipped = Vec::new();
        for key in roots {
            // stage each tree separately so a refusal cannot leak partial targets.
            let mut tree = Vec::new();
            let result = visit(
                &key,
                &index,
                &mut HashSet::new(),
                &mut HashSet::new(),
                &mut tree,
            );
            let result = result.and_then(|()| {
                if tree.iter().any(|t| index.live_parent(t)) {
                    Err("Archive the parent session before deleting its subagent".into())
                } else {
                    Ok(())
                }
            });
            match result {
                Ok(()) => {
                    for target in tree {
                        if taken.insert(target.key.clone()) {
                            out.push(target);
                        }
                    }
                }
                Err(reason) => {
                    // a reader knows sessions by title, not by id.
                    let name = index
                        .by_key
                        .get(&key)
                        .map(|&i| index.all[i].session.display_title().trim())
                        .filter(|title| !title.is_empty())
                        .map_or_else(|| crate::session::short(&key.1).to_string(), str::to_owned);
                    skipped.push(format!("{name}: {reason}"));
                }
            }
        }
        Ok((out, skipped))
    }

    fn delete_has_drafts(&self, targets: &[Target], cx: &gpui::App) -> bool {
        targets.iter().any(|target| {
            self.retained.get(&target.key).is_some_and(|view| {
                let view = view.read(cx);
                view.dirty_file(cx) || view.dirty_draft(cx)
            })
        })
    }

    fn delete_save_pending(&self, targets: &[Target], cx: &gpui::App) -> bool {
        targets.iter().any(|target| {
            self.retained
                .get(&target.key)
                .is_some_and(|view| view.read(cx).file_save_pending())
        })
    }

    fn deleting_files(&self, targets: &[Target], deleting: bool, cx: &mut Context<Self>) {
        for target in targets {
            if let Some(view) = self.retained.get(&target.key) {
                view.update(cx, |view, cx| view.set_file_deleting(deleting, cx));
            }
        }
    }

    fn recheck_delete(&self, plan: &Confirmation) -> Result<(), String> {
        let machines = self.machines.as_ref().map_err(Clone::clone)?;
        let unchanged = |(machine, client): &(String, Client)| {
            machines.iter().any(|m| {
                &m.server.machine == machine
                    && m.server.client.endpoint() == client.endpoint()
                    && m.server.client.id() == client.id()
            })
        };
        if machines.len() != plan.peers.len() || !plan.peers.iter().all(unchanged) {
            return Err("Known machines changed; refresh and confirm again".into());
        }
        let roots = plan
            .targets
            .iter()
            .filter(|t| archived(&t.session))
            .map(|t| t.key.clone())
            .collect();
        let (current, skipped) = self.capture_delete(roots)?;
        if !skipped.is_empty() {
            return Err("Session tree changed; refresh and confirm again".into());
        }
        let planned: HashSet<&Key> = plan.targets.iter().map(|t| &t.key).collect();
        if current.len() != plan.targets.len()
            || current.iter().any(|now| !planned.contains(&now.key))
        {
            return Err("Session tree changed; refresh and confirm again".into());
        }
        worker::validate(plan, &current, false).map_err(|f| f.reason)
    }

    fn execute_delete(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.deletion.as_mut().filter(|p| !p.running) else {
            return;
        };
        let plan = plan.clone();
        if let Err(reason) = self.recheck_delete(&plan) {
            self.deletion = None;
            self.report("failed", "Could not delete sessions", reason, cx);
            cx.notify();
            return;
        }
        // a new draft needs explicit consent, not a trip back to the editor.
        if !plan.drafts && self.delete_has_drafts(&plan.targets, cx) {
            self.deletion.as_mut().unwrap().drafts = true;
            cx.notify();
            return;
        }
        // the dialog says to wait.
        if self.delete_save_pending(&plan.targets, cx) {
            cx.notify();
            return;
        }
        self.deleting_files(&plan.targets, true, cx);
        if let Some(open) = &mut self.deletion {
            open.running = true;
        }
        let task = cx.background_executor().spawn(async move {
            let outcome = send_deletes(&plan);
            (plan, outcome)
        });
        cx.spawn(async move |this, cx| {
            let (plan, outcome) = task.await;
            let _ = this.update(cx, |root, cx| root.deleted(&plan, outcome, cx));
        })
        .detach();
        cx.notify();
    }

    /// Drops deleted history from the window; failures keep their drafts.
    fn deleted(
        &mut self,
        plan: &Confirmation,
        Outcome { removed, failures }: Outcome,
        cx: &mut Context<Self>,
    ) {
        self.deletion = None;
        self.deleting_files(&plan.targets, false, cx);
        for key in &removed {
            self.retained.remove(key);
            self.session_events.remove(key);
            self.file_tabs.remove(key);
            self.workbench.clear_dock(key);
            if self.tabs.contains(key) {
                self.remove_tab(key, cx);
            }
            if self.selected.as_ref() == Some(key) {
                self.selected = None;
                self.session = None;
            }
        }
        // docks bind once for the whole batch, not once per session.
        self.bind_context_docks(cx);
        let gone: HashSet<(&str, &str)> = removed
            .iter()
            .map(|(machine, id)| (machine.as_str(), id.as_str()))
            .collect();
        self.listing_changes += 1;
        if let Ok(machines) = &mut self.machines {
            for m in machines {
                let machine = m.server.machine.as_str();
                let listed = |s: &SessionInfo| gone.contains(&(machine, s.id.as_str()));
                // a listing the feed shares is copied only where it loses one.
                if m.sessions.as_deref().is_ok_and(|s| s.iter().any(listed))
                    && let Ok(sessions) = m.sessions.as_mut().map(std::sync::Arc::make_mut)
                {
                    sessions.retain(|s| !listed(s));
                }
            }
        }
        let kind = if removed.len() < plan.targets.len() || !plan.skipped.is_empty() {
            "failed"
        } else {
            "finished"
        };
        self.refresh_archive_page(cx);
        let notice = deletion_notice(plan, &removed, &failures);
        self.report(kind, "Session deletion", notice, cx);
        cx.notify();
    }

    pub(super) fn delete_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let plan = self.deletion.as_ref()?;
        let title = match plan.targets.len() {
            1 => "Delete this archived session?".to_string(),
            n => format!("Delete {n} sessions?"),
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
            .children(self.delete_save_pending(&plan.targets, cx).then(|| {
                muted("Wait for file saves to finish, then click Delete permanently again.".into())
            }))
            .children(plan.drafts.then(|| {
                muted("Unsaved file drafts in these sessions will also be discarded.".into())
            }));
        let dialog = div()
            .id("delete-dialog")
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|root, _, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            if root.deletion.as_ref().is_some_and(|plan| !plan.running) {
                                root.deletion = None;
                                cx.notify();
                            }
                        }),
                    )
                    .occlude()
                    .child(dialog),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    fn dialog_footer(plan: &Confirmation, cx: &mut Context<Self>) -> gpui::Div {
        let label = if plan.running {
            "Deleting..."
        } else {
            "Delete permanently"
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
}

fn deletion_notice(plan: &Confirmation, removed: &[Key], failures: &[Failure]) -> String {
    let kept = plan.targets.len() - removed.len();
    let mut notice = format!("Deleted {}", count(removed.len(), "session", "sessions"));
    if kept > 0 {
        let _ = write!(notice, "; kept {}", count(kept, "session", "sessions"));
    }
    if !plan.skipped.is_empty() {
        let _ = write!(
            notice,
            "; skipped {}.\n{}",
            count(
                plan.skipped.len(),
                "selected session tree",
                "selected session trees"
            ),
            plan.skipped.join("\n")
        );
    }
    if let Some(failure) = failures.first() {
        let _ = write!(notice, ". {}", failure.reason);
    }
    notice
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
    if children > 0 {
        let _ = write!(
            about,
            " Includes {}.",
            count(children, "subagent", "subagents")
        );
    }
    about.push_str(" Workspace files are not removed.");
    if !plan.skipped.is_empty() {
        let _ = write!(
            about,
            " Skipping {} that cannot be safely deleted. {}",
            count(
                plan.skipped.len(),
                "selected session tree",
                "selected session trees"
            ),
            plan.skipped[0]
        );
    }
    about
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
    use crate::root::PROJECT_PREFIX;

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
            &Index::new(all),
            &mut HashSet::new(),
            &mut HashSet::new(),
            &mut out,
        )?;
        Ok(out)
    }
    fn last_report(root: &Root, cx: &gpui::App) -> String {
        root.inbox.read(cx).all().next().unwrap().1.detail.clone()
    }

    #[gpui::test]
    fn bulk_delete_skips_unsafe_trees_without_leaking_children(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            let sessions = [
                target("mac", "blocked", None, "closed").session,
                target("mac", "closed-child", Some("blocked"), "closed").session,
                target("mac", "active-child", Some("blocked"), "idle").session,
                target("mac", "safe", None, "closed").session,
            ];
            root.machines = Ok(super::super::fixture::listing(sessions.into_iter()));
            for ids in [["blocked", "safe"], ["safe", "blocked"]] {
                root.prepare_delete(ids.map(|id| ("mac".into(), id.into())).to_vec(), cx);
                let plan = root.deletion.as_ref().expect("safe tree still confirms");
                assert_eq!(plan.targets.len(), 1);
                assert_eq!(plan.targets[0].key.1, "safe");
                assert_eq!(plan.skipped.len(), 1);
                assert!(describe(plan).contains("Skipping 1"));
                assert!(root.recheck_delete(plan).is_ok());
                let notice = deletion_notice(plan, &[plan.targets[0].key.clone()], &[]);
                assert!(notice.contains("Deleted 1 session; skipped 1"));
            }
        });
    }

    #[gpui::test]
    fn archive_library_bulk_delete_confirms_and_refreshes(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            let sessions =
                ["one", "two", "kept"].map(|id| target("mac", id, None, "closed").session);
            root.machines = Ok(super::super::fixture::listing(sessions.into_iter()));
            root.show_archive(None, cx);
        });
        let page = root.read_with(cx, |root, _| root.archive_library.clone().unwrap());
        page.update(cx, |_, cx| {
            cx.emit(crate::archives::Action::Delete(vec![
                ("mac".into(), "one".into()),
                ("mac".into(), "two".into()),
            ]));
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            let plan = root.deletion.clone().expect("checked records confirm");
            let mut ids: Vec<_> = plan.targets.iter().map(|t| t.key.1.as_str()).collect();
            ids.sort_unstable();
            assert_eq!(ids, ["one", "two"]);
            let removed = plan.targets.iter().map(|t| t.key.clone()).collect();
            root.deleted(
                &plan,
                Outcome {
                    removed,
                    failures: Vec::new(),
                },
                cx,
            );
        });
        assert_eq!(page.read_with(cx, |page, _| page.listed()), 1);
    }

    #[gpui::test]
    fn deleted_sessions_close_their_tabs_and_docks_in_one_pass(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            let sessions =
                ["one", "two", "kept"].map(|id| target("mac", id, None, "closed").session);
            root.machines = Ok(super::super::fixture::listing(sessions.into_iter()));
            let key = |id: &str| -> Key { ("mac".into(), id.into()) };
            for id in ["kept", "one", "two"] {
                root.select_tab(&key(id), cx);
            }
            root.workbench.dock(&key("kept"), &key("one"));
            root.prepare_delete(vec![key("one"), key("two")], cx);
            let plan = root.deletion.clone().expect("archived roots confirm");
            let removed = plan.targets.iter().map(|t| t.key.clone()).collect();
            root.deleted(
                &plan,
                Outcome {
                    removed,
                    failures: Vec::new(),
                },
                cx,
            );
            assert_eq!(root.tabs, [key("kept")]);
            assert_eq!(root.selected, Some(key("kept")));
            assert!(root.workbench.groups.iter().all(|g| g.dock.is_none()));
            assert!(!root.retained.contains_key(&key("one")));
            assert!(!root.retained.contains_key(&key("two")));
            let listed: Vec<_> = root.machines.as_ref().unwrap()[0]
                .sessions
                .as_ref()
                .unwrap()
                .iter()
                .map(|s| s.id.as_str())
                .collect();
            assert_eq!(listed, ["kept"]);
        });
    }

    #[gpui::test]
    fn unrelated_roots_survive_other_planning_refusals(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            let sessions = [
                target("mac", "safe", None, "closed").session,
                target("mac", "live", None, "idle").session,
                target("mac", "child", Some("live"), "closed").session,
                target("mac", "cycle-a", Some("cycle-b"), "closed").session,
                target("mac", "cycle-b", Some("cycle-a"), "closed").session,
            ];
            root.machines = Ok(super::super::fixture::listing(sessions.into_iter()));
            for blocked in ["child", "cycle-a", "missing", "live"] {
                root.prepare_delete(
                    vec![
                        ("mac".into(), blocked.into()),
                        ("mac".into(), "safe".into()),
                    ],
                    cx,
                );
                let plan = root.deletion.as_ref().expect("safe root confirms");
                assert_eq!(plan.targets.len(), 1);
                assert_eq!(plan.targets[0].key.1, "safe");
                assert_eq!(plan.skipped.len(), 1);
                assert!(root.recheck_delete(plan).is_ok());
            }
        });
    }

    #[gpui::test]
    fn skipped_tree_stays_excluded_when_it_becomes_safe(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            let sessions = [
                target("mac", "safe", None, "closed").session,
                target("mac", "blocked", None, "closed").session,
                target("mac", "active", Some("blocked"), "idle").session,
            ];
            root.machines = Ok(super::super::fixture::listing(sessions.into_iter()));
            root.prepare_delete(
                vec![
                    ("mac".into(), "safe".into()),
                    ("mac".into(), "blocked".into()),
                ],
                cx,
            );
            let plan = root.deletion.clone().unwrap();
            root.machines.as_mut().unwrap()[0].sessions_mut().unwrap()[2].status = "closed".into();
            assert!(root.recheck_delete(&plan).is_ok());
            assert_eq!(plan.targets.len(), 1);
            let key = plan.targets[0].key.clone();
            root.deleted(
                &plan,
                Outcome {
                    removed: vec![key],
                    ..Outcome::default()
                },
                cx,
            );
            let inbox = root.inbox.read(cx);
            let (_, notice) = inbox.all().next().unwrap();
            assert!(
                notice.important(),
                "partial deletion must remain a failure notice"
            );
            assert!(notice.detail.contains("skipped 1"));
            let sessions = root.machines.as_ref().unwrap()[0]
                .sessions
                .as_ref()
                .unwrap();
            assert_eq!(sessions.len(), 2);
            assert!(sessions.iter().all(|s| s.id != "safe"));
        });
    }

    #[gpui::test]
    fn refused_selection_clears_previous_confirmation(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            root.prepare_delete(vec![("mac".into(), "parent".into())], cx);
            assert!(root.deletion.is_some());
            root.prepare_delete(vec![("mac".into(), "missing".into())], cx);
            assert!(root.deletion.is_none());
        });
    }

    #[gpui::test]
    fn all_skipped_reasons_are_reported(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            let missing = vec![
                ("mac".into(), "missing-a".into()),
                ("mac".into(), "missing-b".into()),
            ];
            root.prepare_delete(missing.clone(), cx);
            let notice = last_report(root, cx);
            assert!(notice.contains("missing-a"));
            assert!(notice.contains("missing-b"));
            let mut mixed = missing;
            mixed.push(("mac".into(), "parent".into()));
            root.prepare_delete(mixed, cx);
            let plan = root.deletion.as_ref().unwrap();
            let notice = deletion_notice(plan, &[plan.targets[0].key.clone()], &[]);
            assert!(notice.contains("missing-a"));
            assert!(notice.contains("missing-b"));
        });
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
            let before = root.side_rows(None).0;
            root.prepare_delete(vec![("mac".into(), "child".into())], cx);
            assert!(root.deletion.is_none());
            let inbox = root.inbox.read(cx);
            let (_, notice) = inbox.all().next().expect("deletion refusal in the center");
            assert!(notice.detail.contains("parent"));
            assert!(notice.important());
            assert_eq!(inbox.unread(), 1);
            assert_eq!(
                root.side_rows(None).0,
                before,
                "feedback must not add a sidebar row"
            );
        });
    }

    fn draft_view(cx: &mut gpui::TestAppContext) -> gpui::Entity<crate::session::SessionView> {
        use gpui::AppContext;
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
        view
    }

    fn root(cx: &mut gpui::TestAppContext) -> gpui::Entity<Root> {
        use gpui::AppContext;
        let (_, rx) = async_channel::bounded(1);
        cx.new(|cx| {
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
        })
    }

    #[gpui::test]
    fn targeted_drafts_are_confirmed_and_kept_until_success(cx: &mut gpui::TestAppContext) {
        let view = draft_view(cx);
        let unrelated = draft_view(cx);
        let root = root(cx);
        let key = ("mac".into(), "parent".into());
        let other = ("mac".into(), "unrelated".into());
        root.update(cx, |root, cx| {
            root.retained.insert(key.clone(), view.clone());
            root.retained.insert(other.clone(), unrelated.clone());
            root.prepare_delete(vec![key.clone()], cx);
            assert!(root.deletion.as_ref().unwrap().drafts);
            assert!(view.read(cx).dirty_file(cx));
            // cancel does not discard text.
            root.deletion = None;
            assert!(view.read(cx).dirty_file(cx));
            root.prepare_delete(vec![key.clone()], cx);
            let plan = root.deletion.clone().unwrap();
            root.deleting_files(&plan.targets, true, cx);
            root.deleted(&plan, Outcome::default(), cx);
            assert!(root.retained.contains_key(&key));
            assert!(view.read(cx).dirty_file(cx));
            root.deleted(
                &plan,
                Outcome {
                    removed: vec![key.clone()],
                    ..Outcome::default()
                },
                cx,
            );
            assert!(!root.retained.contains_key(&key));
            assert!(root.retained.contains_key(&other));
            assert!(unrelated.read(cx).dirty_file(cx));
        });
    }

    #[gpui::test]
    fn late_draft_requires_renewed_consent(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        let view = draft_view(cx);
        let key = ("mac".into(), "parent".into());
        root.update(cx, |root, cx| {
            root.prepare_delete(vec![key.clone()], cx);
            assert!(!root.deletion.as_ref().unwrap().drafts);
            root.retained.insert(key.clone(), view.clone());
            root.execute_delete(cx);
            let plan = root.deletion.as_ref().unwrap();
            assert!(plan.drafts);
            assert!(!plan.running);
            assert!(view.read(cx).dirty_file(cx));
            root.retained.clear();
            root.retained
                .insert(("mac".into(), "unrelated".into()), view);
            assert!(!root.delete_has_drafts(&plan.targets, cx));
        });
    }

    #[gpui::test]
    fn new_ui_peer_invalidates_confirmation_before_execution(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            root.prepare_delete(vec![("mac".into(), "parent".into())], cx);
            let machines = root.machines.as_mut().unwrap();
            let mut peer = machines[0].clone();
            peer.server.machine = "new-peer".into();
            machines.push(peer);
            root.execute_delete(cx);
            assert!(root.deletion.is_none());
            assert!(last_report(root, cx).contains("confirm again"));
        });
    }

    #[gpui::test]
    fn ui_scope_and_bindings_must_still_match_confirmation(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            let key = ("mac".into(), "parent".into());
            root.prepare_delete(vec![key.clone()], cx);
            let plan = root.deletion.clone().unwrap();
            assert!(root.recheck_delete(&plan).is_ok());
            let original = root.machines.clone();
            root.machines.as_mut().unwrap()[0].server.client =
                Client::new(ev_client::Endpoint::Tcp("localhost:2".into()), "test");
            assert!(root.recheck_delete(&plan).is_err());
            root.machines = original.clone();
            root.machines.as_mut().unwrap()[0].stale = Some("offline".into());
            assert!(root.recheck_delete(&plan).is_err());
            root.machines = original.clone();
            root.machines.as_mut().unwrap()[0].sessions_mut().unwrap()[0].workspace =
                Some(ev_protocol::WorkspaceIntent::default());
            assert!(root.recheck_delete(&plan).is_err());
            root.machines = original.clone();
            root.machines.as_mut().unwrap()[0]
                .sessions_mut()
                .unwrap()
                .push(target("mac", "new-child", Some("parent"), "idle").session);
            assert!(root.recheck_delete(&plan).is_err());
            root.machines = original;
            root.machines.as_mut().unwrap()[0].sessions_mut().unwrap()[0].status = "idle".into();
            assert!(root.recheck_delete(&plan).is_err());
            root.deletion = None;
            root.prepare_delete(vec![key], cx);
            assert!(root.deletion.is_none(), "roots must remain archived");
        });
    }

    #[gpui::test]
    fn in_flight_save_waits_without_deleting_or_discarding(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        let view = draft_view(cx);
        view.update(cx, |v, _| v.stage_file_save());
        root.update(cx, |root, cx| {
            let key = ("mac".into(), "parent".into());
            root.retained.insert(key.clone(), view.clone());
            root.prepare_delete(vec![key], cx);
            root.execute_delete(cx);
            assert!(!root.deletion.as_ref().unwrap().running);
            assert!(root.delete_save_pending(&root.deletion.as_ref().unwrap().targets, cx));
            assert!(view.read(cx).file_save_pending());
            assert!(view.read(cx).dirty_file(cx));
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
                ("configured", "a", None, "closed"),
                ("archived", "b", None, "closed"),
                ("live-parent", "c", None, "idle"),
                ("nested", "b", Some("live-parent"), "closed"),
            ]
            .map(|(id, project, parent, status)| {
                let mut s = target("mac", id, parent, status).session;
                s.project_id = Some(project.into());
                s
            });
            let mut machines = super::super::fixture::listing(sessions.into_iter());
            // a cataloged project stays live after its sessions close.
            machines[0].work_projects = Ok(vec![ev_client::WorkProject {
                id: "a".into(),
                name: "Configured".into(),
                description: None,
                archived: false,
            }]);
            let mut remote = machines[0].clone();
            remote.server.machine = "remote".into();
            remote.work_projects = Ok(vec![]);
            remote.sessions =
                Ok(vec![target("remote", "child", Some("archived"), "closed").session].into());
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
                        key: format!("{PROJECT_PREFIX}b"),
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

    #[gpui::test]
    fn group_delete_takes_what_the_archived_row_shows(cx: &mut gpui::TestAppContext) {
        use super::super::sidebar::{Group, Side};
        use gpui::AppContext;
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::root::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            // an archived fork of a live origin, and an archived session
            // with its subagent.
            let sessions = [
                ("origin", None, None, "idle"),
                ("fork", None, Some("origin"), "closed"),
                ("old", None, None, "closed"),
                ("kid", Some("old"), None, "closed"),
            ]
            .map(|(id, parent, fork, status)| {
                let mut s = target("mac", id, parent, status).session;
                s.project_id = Some("b".into());
                s.fork = fork.map(|f: &str| ev_protocol::Fork {
                    session: f.into(),
                    seq: 1,
                });
                s
            });
            root.machines = Ok(super::super::fixture::listing(sessions.into_iter()));
            root
        });
        root.update(cx, |root, cx| {
            let group = Group::project(format!("{PROJECT_PREFIX}b"));
            let archive = Archive::Sessions(group.clone());
            root.opened.insert(group);
            root.archives.insert(archive.clone());
            for id in ["origin", "old"] {
                root.unfolded.insert(("mac".into(), id.into()));
            }
            let machines = root.machines.as_ref().unwrap();
            let mut shown = HashSet::new();
            let mut archived_rows = false;
            for row in root.side_rows(None).0 {
                match row.side {
                    Side::Archived { archive: a, .. } => archived_rows = a == archive,
                    Side::Project { .. } | Side::NewGeneral => archived_rows = false,
                    Side::Session { at: (mi, si), .. } if archived_rows => {
                        shown.insert(machines[mi].sessions.as_deref().unwrap()[si].id.clone());
                    }
                    _ => {}
                }
            }
            assert_eq!(
                shown,
                HashSet::from(["fork".into(), "old".into(), "kid".into()])
            );
            root.delete_group(&archive, cx);
            let targets: HashSet<String> = root
                .deletion
                .as_ref()
                .unwrap()
                .targets
                .iter()
                .map(|t| t.key.1.clone())
                .collect();
            assert_eq!(targets, shown);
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
    fn open_descendants_are_refused() {
        for status in ["idle", "running", "approval", "question"] {
            assert!(
                ordered(&[
                    target("a", "parent", None, "closed"),
                    target("b", "child", Some("parent"), status),
                ])
                .is_err()
            );
        }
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
    fn archived_row_hover_delete_confirms_only_that_session(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, Entity, Modifiers, Render, Window};

        // the chosen archived row, an open subagent of an archived parent,
        // which shows neither delete nor archive, and an active row.
        struct Row(Entity<Root>);
        impl Render for Row {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let rows = self.0.update(cx, |root, cx| {
                    let sessions = root.machines.as_ref().unwrap()[0].sessions.clone().unwrap();
                    [(0, false), (2, true), (3, false)].map(|(ix, parent_gone)| {
                        root.session_row(
                            ("mac", &sessions[ix]),
                            (0, false),
                            crate::attention::Mark::Quiet,
                            parent_gone,
                            super::super::fixture::at(0),
                            cx,
                        )
                    })
                });
                div()
                    .size_full()
                    .font_family(theme::SANS)
                    .line_height(px(20.))
                    .child(div().w(px(240.)).children(rows))
            }
        }

        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::root::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(
                [
                    target("mac", "chosen", None, "closed").session,
                    target("mac", "other", None, "closed").session,
                    target("mac", "kid", Some("other"), "idle").session,
                    target("mac", "live", None, "idle").session,
                ]
                .into_iter(),
            ));
            root
        });
        let (_, cx) = cx.add_window_view(|_, _| Row(root.clone()));
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("archive/mac/chosen").is_none());
        assert!(cx.debug_bounds("archive/mac/live").is_none());
        let live = cx.debug_bounds("mac/live").expect("active row");
        cx.simulate_mouse_move(live.center(), None, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("archive/mac/live").is_some());
        let kid = cx.debug_bounds("mac/kid").expect("subagent row");
        cx.simulate_mouse_move(kid.center(), None, Modifiers::default());
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        assert!(cx.debug_bounds("delete/mac/kid").is_none());
        assert!(cx.debug_bounds("archive/mac/kid").is_none());
        let row = cx.debug_bounds("mac/chosen").expect("session row");
        cx.simulate_mouse_move(row.center(), None, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        let button = cx
            .debug_bounds("delete/mac/chosen")
            .expect("hover delete button");
        cx.simulate_click(button.center(), Modifiers::default());
        root.read_with(cx, |root, _| {
            let plan = root.deletion.as_ref().expect("delete confirmation");
            assert_eq!(plan.targets.len(), 1);
            assert_eq!(plan.targets[0].key, ("mac".into(), "chosen".into()));
            assert!(!plan.running);
            assert!(
                root.selected.is_none(),
                "delete click must not open the session"
            );
            assert_eq!(
                root.machines.as_ref().unwrap()[0]
                    .sessions
                    .as_ref()
                    .unwrap()
                    .len(),
                4
            );
        });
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
            assert!(!plan.drafts);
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
    fn managed_workspace_does_not_change_history_confirmation(cx: &mut gpui::TestAppContext) {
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
            assert!(!plan.drafts);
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
