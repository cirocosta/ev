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
    workspace: bool,
    peers: Vec<(String, Client)>,
    drafts: bool,
    /// The workspaces servers refused to remove for uncommitted files or
    /// unpushed commits, and why; only these may have their work
    /// discarded, on the next confirmation.
    dirty: Vec<(Key, String)>,
    running: bool,
}

impl Confirmation {
    fn toggle_workspace(&mut self) {
        self.workspace = !self.workspace;
        self.dirty.clear();
    }
}

#[derive(Default)]
struct Outcome {
    removed: Vec<Key>,
    archived: Vec<Key>,
    failures: Vec<Failure>,
}

struct Failure {
    reason: String,
    /// The session whose workspace held work the server would not discard.
    dirty: Option<Key>,
}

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
                let drafts = self.delete_has_drafts(&targets, cx);
                let peers = self
                    .machines
                    .as_ref()
                    .unwrap()
                    .iter()
                    .map(|m| (m.server.machine.clone(), m.server.client.clone()))
                    .collect();
                let workspace = targets.iter().any(|t| t.session.workspace.is_some());
                self.deletion = Some(Confirmation {
                    targets,
                    workspace,
                    peers,
                    drafts,
                    dirty: Vec::new(),
                    running: false,
                });
            }
            Ok(_) => (),
            Err(e) => self.report("failed", "Could not delete sessions", e, cx),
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
            let root = all
                .iter()
                .find(|t| t.key == key)
                .ok_or("Session is no longer listed")?;
            if !archived(&root.session) {
                return Err("Archive the session before deleting it".into());
            }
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

    fn delete_has_drafts(&self, targets: &[Target], cx: &gpui::App) -> bool {
        targets.iter().any(|target| {
            self.retained
                .get(&target.key)
                .is_some_and(|view| view.read(cx).dirty_file(cx))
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
        let current = self.capture_delete(roots)?;
        if current.len() != plan.targets.len()
            || current
                .iter()
                .any(|now| !plan.targets.iter().any(|t| t.key == now.key))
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
            let _ = this.update(cx, |root, cx| root.deleted(plan, outcome, cx));
        })
        .detach();
        cx.notify();
    }

    /// Drops what the deletion removed from the window; failures keep their
    /// drafts. Sessions kept after dirty workspace refusals get the
    /// confirmation again, now naming the work it would discard.
    fn deleted(
        &mut self,
        mut plan: Confirmation,
        Outcome {
            removed,
            archived,
            failures,
        }: Outcome,
        cx: &mut Context<Self>,
    ) {
        self.deletion = None;
        self.deleting_files(&plan.targets, false, cx);
        for key in &removed {
            self.retained.remove(key);
            self.session_events.remove(key);
            self.close_tab(key, cx);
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
        let kind = if removed.len() < plan.targets.len() {
            "failed"
        } else {
            "finished"
        };
        // a confirmation that reopens for dirty workspaces says it all.
        let reopens = removed.is_empty() && failures.iter().all(|f| f.dirty.is_some());
        if failures.is_empty() || !reopens {
            let notice = deletion_notice(&plan, &removed, &archived, &failures);
            self.report(kind, "Session deletion", notice, cx);
        }
        plan.dirty = failures
            .into_iter()
            .filter_map(|f| f.dirty.map(|key| (key, f.reason)))
            .collect();
        if !plan.dirty.is_empty() {
            plan.targets.retain(|t| !removed.contains(&t.key));
            plan.running = false;
            self.deletion = Some(plan);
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
            }))
            .children((managed > 0).then(|| Self::workspace_choice(plan, managed, cx)))
            .children((!plan.dirty.is_empty()).then(|| workspace_refusals(plan)));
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
        let label = match (plan.running, !plan.dirty.is_empty()) {
            (true, _) => "Deleting...",
            (false, true) => "Discard and delete",
            (false, false) => "Delete permanently",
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
                    .debug_selector(|| "delete-workspace".into())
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
            .children(plan.workspace.then(|| workspace_warning(plan)))
            .into_any_element()
    }
}

fn deletion_notice(
    plan: &Confirmation,
    removed: &[Key],
    archived: &[Key],
    failures: &[Failure],
) -> String {
    let kept = plan.targets.len() - removed.len();
    let mut notice = format!("Deleted {}", count(removed.len(), "session", "sessions"));
    if kept > 0 {
        let _ = write!(notice, "; kept {}", count(kept, "session", "sessions"));
    }
    let stopped = archived.iter().filter(|key| !removed.contains(key)).count();
    if stopped > 0 {
        let _ = write!(
            notice,
            "; archived {}",
            count(stopped, "kept session", "kept sessions")
        );
    }
    // the confirmation names dirty workspaces itself.
    if let Some(failure) = failures.iter().find(|f| f.dirty.is_none()) {
        let _ = write!(notice, ". {}", failure.reason);
    }
    notice
}

fn workspace_warning(plan: &Confirmation) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(muted(format!(
            "Only the directories ev created for {}; repository caches stay. ev keeps \
             a workspace with uncommitted files or unpushed commits and asks again \
             before discarding them.",
            if plan.targets.len() == 1 {
                "this session"
            } else {
                "these sessions"
            }
        )))
        .child(
            div()
                .id("delete-workspaces")
                .max_h(px(100.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1()
                .children(plan.targets.iter().filter_map(|t| {
                    let workspace = t.session.workspace.as_ref()?;
                    let label = format!("{}: {}", t.key.0, workspace.path);
                    Some(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(theme::muted())
                            .debug_selector(|| label.clone())
                            .child(label),
                    )
                })),
        )
}

/// The workspaces the servers refused, and what deleting again discards.
fn workspace_refusals(plan: &Confirmation) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .text_size(px(12.5))
        .child(
            div()
                .id("delete-refusals")
                .max_h(px(200.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .children(plan.dirty.iter().map(|(key, reason)| {
                    let name = plan
                        .targets
                        .iter()
                        .find(|t| &t.key == key)
                        .map(|t| t.session.display_title())
                        .filter(|title| !title.is_empty())
                        .unwrap_or(&key.1);
                    let warning = format!("{} / {name}: {reason}.", key.0);
                    div()
                        .flex_shrink_0()
                        .text_color(theme::danger())
                        .debug_selector(|| warning.clone())
                        .child(warning)
                })),
        )
        .child(muted(format!(
            "Delete again to discard the work in {}, or turn off workspace removal \
             to keep the files.",
            count(plan.dirty.len(), "refused workspace", "refused workspaces")
        )))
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
    if plan.targets.iter().any(|t| !archived(&t.session)) {
        about.push_str(
            " Open subagents are stopped and archived first, taking control if needed; \
             their queued input is dropped.",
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
    fn plan(targets: Vec<Target>) -> Confirmation {
        Confirmation {
            targets,
            workspace: true,
            peers: Vec::new(),
            drafts: false,
            dirty: Vec::new(),
            running: false,
        }
    }

    fn last_report(root: &Root, cx: &gpui::App) -> String {
        root.inbox.read(cx).all().next().unwrap().1.detail.clone()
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
            root.deleted(plan.clone(), Outcome::default(), cx);
            assert!(root.retained.contains_key(&key));
            assert!(view.read(cx).dirty_file(cx));
            root.deleted(
                plan.clone(),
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
            root.machines.as_mut().unwrap()[0]
                .sessions
                .as_mut()
                .unwrap()[0]
                .workspace = Some(ev_protocol::WorkspaceIntent::default());
            assert!(root.recheck_delete(&plan).is_err());
            root.machines = original.clone();
            root.machines.as_mut().unwrap()[0]
                .sessions
                .as_mut()
                .unwrap()
                .push(target("mac", "new-child", Some("parent"), "idle").session);
            assert!(root.recheck_delete(&plan).is_err());
            root.machines = original;
            root.machines.as_mut().unwrap()[0]
                .sessions
                .as_mut()
                .unwrap()[0]
                .status = "idle".into();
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
    fn dirty_refusals_reopen_the_confirmation_for_kept_sessions(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            let p = plan(vec![
                target("mac", "blocked", Some("parent"), "closed"),
                target("mac", "parent", None, "closed"),
                target("mac", "safe", None, "closed"),
            ]);
            let blocked = p.targets[0].key.clone();
            root.deleted(
                p,
                Outcome {
                    removed: vec![("mac".into(), "safe".into())],
                    failures: vec![Failure {
                        reason: "blocked: its workspace has uncommitted files".into(),
                        dirty: Some(blocked.clone()),
                    }],
                    ..Outcome::default()
                },
                cx,
            );
            let retry = root.deletion.as_ref().expect("a second confirmation");
            assert_eq!(
                retry
                    .targets
                    .iter()
                    .map(|t| t.key.1.as_str())
                    .collect::<Vec<_>>(),
                ["blocked", "parent"]
            );
            assert_eq!(retry.dirty.len(), 1);
            assert_eq!(retry.dirty[0].0, blocked);
            assert!(!retry.running);
            assert_eq!(last_report(root, cx), "Deleted 1 session; kept 2 sessions");
            root.deletion.as_mut().unwrap().toggle_workspace();
            assert!(
                root.deletion.as_ref().unwrap().dirty.is_empty(),
                "keeping the files withdraws the consent to discard them"
            );
        });
    }

    #[gpui::test]
    fn a_refusal_alone_reopens_without_a_toast(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            let p = plan(vec![target("mac", "blocked", None, "closed")]);
            let key = p.targets[0].key.clone();
            root.deleted(
                p,
                Outcome {
                    failures: vec![Failure {
                        reason: "its workspace has uncommitted files".into(),
                        dirty: Some(key),
                    }],
                    ..Outcome::default()
                },
                cx,
            );
            assert!(root.deletion.is_some());
            assert_eq!(root.inbox.read(cx).all().count(), 0);
        });
    }

    #[gpui::test]
    fn archived_side_effects_are_reported_when_deletion_fails(cx: &mut gpui::TestAppContext) {
        let root = root(cx);
        root.update(cx, |root, cx| {
            root.deleted(
                plan(vec![target("mac", "child", None, "idle")]),
                Outcome {
                    archived: vec![("mac".into(), "child".into())],
                    failures: vec![Failure {
                        reason: "Refresh failed; deletion stopped".into(),
                        dirty: None,
                    }],
                    ..Outcome::default()
                },
                cx,
            );
            let notice = last_report(root, cx);
            assert!(notice.contains("Deleted 0 sessions; kept 1 session; archived 1 kept session"));
            assert!(notice.contains("Refresh failed"));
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
    fn open_descendants_are_captured_for_confirmation() {
        for status in ["idle", "running", "approval", "question"] {
            let targets = ordered(&[
                target("a", "parent", None, "closed"),
                target("b", "child", Some("parent"), status),
            ])
            .expect("deletion should offer to archive descendants after confirmation");
            assert_eq!(targets.len(), 2);
            assert_eq!(targets[0].session.status, status);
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
                            &gpui::SharedString::default(),
                            (0, false),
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
    fn workspace_paths_toggle_and_escape_cancel_in_one_dialog(cx: &mut gpui::TestAppContext) {
        use gpui::{Entity, Modifiers, Render, Window};
        struct Screen(Entity<Root>);
        impl Render for Screen {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }
        let root = root(cx);
        root.update(cx, |root, cx| {
            root.machines.as_mut().unwrap()[0]
                .sessions
                .as_mut()
                .unwrap()[0]
                .workspace = Some(ev_protocol::WorkspaceIntent {
                path: "/tmp/delete-workspace".into(),
                ..Default::default()
            });
            root.prepare_delete(vec![("mac".into(), "parent".into())], cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| Screen(root.clone()));
        cx.update(|window, cx| {
            root.read(cx).focus.focus(window);
            window.draw(cx).clear();
        });
        assert!(cx.debug_bounds("mac: /tmp/delete-workspace").is_some());
        let toggle = cx.debug_bounds("delete-workspace").unwrap();
        cx.simulate_click(toggle.center(), Modifiers::default());
        root.read_with(cx, |r, _| assert!(!r.deletion.as_ref().unwrap().workspace));
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        cx.simulate_keystrokes("escape");
        root.read_with(cx, |r, _| assert!(r.deletion.is_none()));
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
