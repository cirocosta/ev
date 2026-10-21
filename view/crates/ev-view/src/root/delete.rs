//! Deleting archived sessions for good: a plan captured from the listing,
//! a confirmation, and requests sent off the UI thread, children first.
use super::listing::{Keys, Slot, configured_groups, is_child, nest, project_slots};
use super::sidebar::Archive;
use super::{Key, Root, archived, entries};
use crate::cards::clickable;
use crate::theme;
use ev_client::{Client, SessionInfo};
use gpui::{AnyElement, Context, FontWeight, ParentElement, Styled, div, prelude::*, px};
use std::collections::{HashMap, HashSet};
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
    /// The workspaces servers refused to remove, and why; only these
    /// workspaces may have their work discarded on the next attempt.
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
    failures: Vec<Failure>,
}

struct Failure {
    key: Key,
    reason: String,
    dirty: bool,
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
            self.report(
                "failed",
                "Deletion blocked",
                "Save or explicitly discard file drafts in the targeted sessions before deleting",
                cx,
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
    /// confirmation for the sessions kept after dirty workspace refusals.
    fn deleted(
        &mut self,
        mut plan: Confirmation,
        Outcome { removed, failures }: Outcome,
        cx: &mut Context<Self>,
    ) {
        self.deletion = None;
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
        let kept = plan.targets.len() - removed.len();
        let mut notice = format!("Deleted {}", count(removed.len(), "session", "sessions"));
        if kept > 0 {
            let _ = write!(notice, "; kept {}", count(kept, "session", "sessions"));
        }
        if let Some(failure) = failures.iter().find(|f| !f.dirty) {
            let _ = write!(notice, ". {}", failure.reason);
        }
        let kind = if kept > 0 { "failed" } else { "finished" };
        self.report(kind, "Session deletion", notice, cx);
        plan.targets.retain(|t| !removed.contains(&t.key));
        plan.dirty = failures
            .into_iter()
            .filter(|f| f.dirty)
            .map(|f| (f.key, f.reason))
            .collect();
        if !plan.dirty.is_empty() {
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

/// Checks every server first, then deletes children before parents.
/// A refusal keeps that session and its ancestors, not unrelated targets.
fn send_deletes(plan: &Confirmation) -> Outcome {
    let mut servers = HashMap::new();
    for t in &plan.targets {
        servers.entry(&t.key.0).or_insert_with(|| {
            let info = t.client.info().map_err(|e| format!("{}: {e}", t.key.0))?;
            if info.capabilities.iter().any(|c| c == "session-delete") {
                Ok(())
            } else {
                Err(format!(
                    "Upgrade ev on {} to delete sessions there",
                    t.key.0
                ))
            }
        });
    }
    let mut outcome = Outcome::default();
    let mut kept: Vec<&Target> = Vec::new();
    for t in &plan.targets {
        if kept
            .iter()
            .any(|child| is_child((&child.key.0, &child.session), (&t.key.0, &t.session)))
        {
            kept.push(t);
            continue;
        }
        let result = match &servers[&t.key.0] {
            Ok(()) => delete_target(plan, t),
            Err(reason) => Err(Failure {
                key: t.key.clone(),
                reason: reason.clone(),
                dirty: false,
            }),
        };
        match result {
            Ok(()) => outcome.removed.push(t.key.clone()),
            Err(failure) => {
                kept.push(t);
                outcome.failures.push(failure);
            }
        }
    }
    outcome
}

fn delete_target(plan: &Confirmation, target: &Target) -> Result<(), Failure> {
    let workspace = plan.workspace && target.session.workspace.is_some();
    let force = plan.dirty.iter().any(|(key, _)| key == &target.key);
    target
        .client
        .delete_session(&target.key.1, workspace, force)
        .map_err(|e| {
            let name = match target.session.display_title() {
                "" => target.key.1.as_str(),
                title => title,
            };
            let dirty = e.code() == Some("workspace_dirty");
            Failure {
                key: target.key.clone(),
                reason: if dirty {
                    dirty_reason(name, &e)
                } else {
                    format!("{name}: {e}")
                },
                dirty,
            }
        })
}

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
                .children(plan.dirty.iter().map(|((machine, session), reason)| {
                    let warning = format!("{machine} / {session}: {reason}");
                    div()
                        .flex_shrink_0()
                        .text_color(theme::danger())
                        .debug_selector(|| warning.clone())
                        .child(warning)
                })),
        )
        .child(muted(format!(
            "Delete again to discard work in {} refused {}, or turn off \
             workspace removal to keep the files.",
            plan.dirty.len(),
            if plan.dirty.len() == 1 {
                "workspace"
            } else {
                "workspaces"
            }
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
    about
        .push_str("; if one fails, it and its parents are kept. Other sessions are still deleted.");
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
    fn plan(targets: Vec<Target>) -> Confirmation {
        Confirmation {
            targets,
            workspace: true,
            dirty: Vec::new(),
            running: false,
        }
    }

    fn read_request(socket: &std::net::TcpStream) -> (String, serde_json::Value) {
        use std::io::{BufRead, Read};
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
        let mut path = String::new();
        reader.read_line(&mut path).unwrap();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        (path, serde_json::from_slice(&body).unwrap_or_default())
    }

    fn delete_batch(
        mut plan: Confirmation,
        code: &str,
    ) -> (Outcome, Vec<(String, serde_json::Value)>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let code = code.to_string();
        let (stop, stopped) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            while matches!(
                stopped.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            ) {
                let Ok((mut socket, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    continue;
                };
                let (path, body) = read_request(&socket);
                let (status, reply) = if path.starts_with("GET ") {
                    (
                        "200 OK",
                        serde_json::json!({"api": 4, "capabilities": ["session-delete"]}),
                    )
                } else {
                    let refused = path.contains("/blocked")
                        && body["workspace"] == true
                        && body["force"] != true;
                    requests.push((path, body));
                    if refused {
                        (
                            "409 Conflict",
                            serde_json::json!({"code": code, "error": "workspace refused: modified files"}),
                        )
                    } else {
                        ("200 OK", serde_json::Value::Null)
                    }
                };
                let reply = reply.to_string();
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
            requests
        });
        for t in &mut plan.targets {
            if t.key.0 != "offline" {
                t.client = client.clone();
            }
            t.session.workspace = Some(ev_protocol::WorkspaceIntent::default());
        }
        let outcome = send_deletes(&plan);
        stop.send(()).unwrap();
        (outcome, server.join().unwrap())
    }

    #[test]
    fn refusals_keep_ancestors_but_not_siblings_or_other_trees() {
        for code in ["workspace_dirty", "workspace_in_use"] {
            let (outcome, requests) = delete_batch(
                plan(vec![
                    target("a", "blocked", Some("parent"), "closed"),
                    target("b", "sibling", Some("parent"), "closed"),
                    target("b", "parent", Some("grandparent"), "closed"),
                    target("c", "grandparent", None, "closed"),
                    target("a", "independent", None, "closed"),
                ]),
                code,
            );
            assert_eq!(
                outcome.removed,
                [
                    ("b".into(), "sibling".into()),
                    ("a".into(), "independent".into())
                ]
            );
            assert_eq!(
                requests
                    .iter()
                    .map(|(path, _)| path.as_str())
                    .collect::<Vec<_>>(),
                [
                    "POST /v1/sessions/blocked/delete HTTP/1.1\r\n",
                    "POST /v1/sessions/sibling/delete HTTP/1.1\r\n",
                    "POST /v1/sessions/independent/delete HTTP/1.1\r\n",
                ]
            );
            assert_eq!(outcome.failures.len(), 1);
            assert_eq!(outcome.failures[0].dirty, code == "workspace_dirty");
            assert!(
                requests.iter().all(
                    |(_, body)| body == &serde_json::json!({"workspace": true, "force": false})
                )
            );
        }
    }

    #[test]
    fn unavailable_server_keeps_ancestors_but_not_other_trees() {
        let mut child = target("offline", "child", Some("parent"), "closed");
        child.client = Client::new(
            ev_client::Endpoint::Socket("/nonexistent/ev-delete-test.sock".into()),
            "test",
        );
        let (outcome, requests) = delete_batch(
            plan(vec![
                child,
                target("a", "parent", None, "closed"),
                target("a", "independent", None, "closed"),
            ]),
            "workspace_dirty",
        );
        assert_eq!(outcome.removed, [("a".into(), "independent".into())]);
        assert_eq!(requests.len(), 1);
        assert_eq!(outcome.failures.len(), 1);
        assert!(!outcome.failures[0].dirty);
    }

    #[test]
    fn retry_only_forces_previously_refused_workspaces() {
        let mut plan = plan(vec![
            target("a", "blocked-child", Some("blocked-parent"), "closed"),
            target("b", "blocked-parent", None, "closed"),
            target("a", "blocked-other", None, "closed"),
            target("a", "safe", None, "closed"),
        ]);
        let (outcome, _) = delete_batch(plan.clone(), "workspace_dirty");
        assert_eq!(outcome.removed, [("a".into(), "safe".into())]);
        assert_eq!(outcome.failures.len(), 2);
        plan.targets.retain(|t| !outcome.removed.contains(&t.key));
        plan.dirty = outcome
            .failures
            .into_iter()
            .map(|f| (f.key, f.reason))
            .collect();
        let (outcome, requests) = delete_batch(plan.clone(), "workspace_dirty");
        assert_eq!(outcome.removed.len(), 2);
        assert_eq!(outcome.failures.len(), 1);
        assert_eq!(outcome.failures[0].key.1, "blocked-parent");
        assert_eq!(
            requests
                .iter()
                .map(|(_, body)| body["force"].as_bool().unwrap())
                .collect::<Vec<_>>(),
            [true, false, true]
        );
        plan.toggle_workspace();
        let (outcome, requests) = delete_batch(plan, "workspace_dirty");
        assert_eq!(outcome.removed.len(), 3);
        assert_eq!(outcome.failures.len(), 0);
        assert!(
            requests
                .iter()
                .all(|(_, body)| body == &serde_json::json!({"workspace": false, "force": false}))
        );
    }

    #[gpui::test]
    fn discard_dialog_identifies_every_refused_workspace(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext, Entity, Render, Window};

        struct Dialog(Entity<Root>);
        impl Render for Dialog {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let dialog = self.0.update(cx, |root, cx| root.delete_dialog(cx));
                div()
                    .size_full()
                    .font_family(theme::SANS)
                    .line_height(px(20.))
                    .children(dialog)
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
            let mut plan = plan(vec![
                target("mac", "blocked-one", None, "closed"),
                target("linux", "blocked-two", None, "closed"),
            ]);
            plan.dirty = vec![
                (plan.targets[0].key.clone(), "modified files".into()),
                (plan.targets[1].key.clone(), "unpushed commits".into()),
            ];
            root.deletion = Some(plan);
            root
        });
        let (_, cx) = cx.add_window_view(|_, _| Dialog(root));
        cx.update(|window, cx| window.draw(cx).clear());
        for warning in [
            "mac / blocked-one: modified files",
            "linux / blocked-two: unpushed commits",
        ] {
            let bounds = cx.debug_bounds(warning).expect(warning);
            assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
        }
    }

    #[gpui::test]
    fn partial_completion_only_retries_kept_sessions(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext;
        let plan = plan(vec![
            target("mac", "blocked-one", Some("parent"), "closed"),
            target("mac", "parent", None, "closed"),
            target("mac", "blocked-two", None, "closed"),
            target("mac", "safe", None, "closed"),
        ]);
        let (outcome, _) = delete_batch(plan.clone(), "workspace_dirty");
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::root::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(
                plan.targets.iter().map(|t| t.session.clone()),
            ));
            root.selected = Some(("mac".into(), "safe".into()));
            root
        });
        root.update(cx, |root, cx| {
            root.deleted(plan, outcome, cx);
            let retry = root.deletion.as_ref().unwrap();
            assert_eq!(
                retry
                    .targets
                    .iter()
                    .map(|t| t.key.1.as_str())
                    .collect::<Vec<_>>(),
                ["blocked-one", "parent", "blocked-two"]
            );
            assert_eq!(retry.dirty.len(), 2);
            assert!(!retry.running);
            assert!(root.selected.is_none());
            assert_eq!(
                root.machines.as_ref().unwrap()[0]
                    .sessions
                    .as_ref()
                    .unwrap()
                    .len(),
                3
            );
            assert_eq!(
                root.inbox.read(cx).all().next().unwrap().1.detail,
                "Deleted 1 session; kept 3 sessions"
            );
            assert!(describe(retry).contains("Other sessions are still deleted"));
        });
    }

    #[test]
    fn dirty_refusal_allows_workspace_choice_without_force() {
        for workspace in [false, true] {
            let mut plan = Confirmation {
                targets: Vec::new(),
                workspace,
                dirty: vec![(("mac".into(), "a".into()), "dirty".into())],
                running: false,
            };
            plan.toggle_workspace();
            assert_eq!(plan.workspace, !workspace);
            assert_eq!(plan.dirty, Vec::new());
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
            assert!(
                root.inbox
                    .read(cx)
                    .all()
                    .next()
                    .unwrap()
                    .1
                    .detail
                    .contains("file drafts")
            );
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
            assert!(!plan.workspace);
            assert_eq!(plan.dirty, Vec::new());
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
            assert_eq!(plan.dirty, Vec::new());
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
