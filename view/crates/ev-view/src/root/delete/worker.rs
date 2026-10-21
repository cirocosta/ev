//! Execute only the scope whose destructive effects the dialog disclosed.
use super::super::archived;
use super::super::listing::is_child;
use super::{Confirmation, Failure, Outcome, Target};
use std::collections::HashSet;

pub(super) fn send_deletes(plan: &Confirmation) -> Outcome {
    let mut out = Outcome::default();
    if plan.targets.is_empty() {
        return out;
    }
    let result = prepare(plan).and_then(|fresh| close_targets(plan, &fresh, &mut out));
    if let Err(failure) = result {
        out.failures.push(failure);
        return out;
    }
    delete_targets(plan, &mut out);
    out
}

fn failure(target: &Target, reason: impl std::fmt::Display) -> Failure {
    Failure {
        reason: format!("{} / {}: {reason}", target.key.0, target.key.1),
        dirty: None,
    }
}

/// A server's refusal to discard a workspace's work, with what it found
/// there: the detail after its fixed message, such as "modified,
/// untracked, or ignored files".
fn dirty(target: &Target, e: &ev_client::Error) -> Failure {
    let text = match e {
        ev_client::Error::Refused { text, .. } => text.as_str(),
        _ => "",
    };
    let detail = text.rsplit_once(": ").map_or(text, |(_, detail)| detail);
    let name = match target.session.display_title() {
        "" => target.key.1.as_str(),
        title => title,
    };
    Failure {
        reason: format!(
            "{name}: its workspace has uncommitted files or unpushed commits ({detail})."
        ),
        dirty: Some(target.key.clone()),
    }
}

fn prepare(plan: &Confirmation) -> Result<Vec<Target>, Failure> {
    let mut checked = HashSet::new();
    for target in &plan.targets {
        if !checked.insert(&target.key.0) {
            continue;
        }
        let info = target.client.info().map_err(|e| failure(target, e))?;
        if !info.capabilities.iter().any(|c| c == "session-delete") {
            return Err(failure(
                target,
                "Upgrade ev on this machine to delete sessions",
            ));
        }
    }
    refresh(plan, false)
}

fn refresh(plan: &Confirmation, closed: bool) -> Result<Vec<Target>, Failure> {
    let mut fresh = Vec::new();
    for (machine, client) in &plan.peers {
        let sessions = client.list().map_err(|e| {
            let reason = format!("Could not refresh {machine}: {e}. Refresh and confirm again");
            failure(&plan.targets[0], reason)
        })?;
        fresh.extend(sessions.into_iter().map(|session| Target {
            key: (machine.clone(), session.id.clone()),
            session,
            client: client.clone(),
        }));
    }
    validate(plan, &fresh, closed)?;
    Ok(fresh)
}

pub(super) fn validate(plan: &Confirmation, fresh: &[Target], closed: bool) -> Result<(), Failure> {
    for target in &plan.targets {
        if !plan
            .peers
            .iter()
            .any(|(machine, _)| machine == &target.key.0)
        {
            return Err(failure(
                target,
                "Target machine is missing; refresh and confirm again",
            ));
        }
        if let Some(now) = fresh.iter().find(|t| t.key == target.key) {
            validate_binding(target, now, closed)?;
        }
        validate_relations(plan, fresh, target)?;
    }
    Ok(())
}

fn validate_binding(target: &Target, now: &Target, closed: bool) -> Result<(), Failure> {
    let before = &target.session;
    let after = &now.session;
    if before.workspace != after.workspace
        || before.cwd != after.cwd
        || before.repo != after.repo
        || before.parent != after.parent
    {
        return Err(failure(
            target,
            "Session bindings changed; refresh and confirm again",
        ));
    }
    if archived(before) && !archived(after) {
        return Err(failure(
            target,
            "An archived session was resumed; refresh and confirm again",
        ));
    }
    if closed && !archived(after) {
        return Err(failure(
            target,
            "Session remains open; no sessions deleted. Refresh and confirm again",
        ));
    }
    Ok(())
}

fn validate_relations(
    plan: &Confirmation,
    fresh: &[Target],
    target: &Target,
) -> Result<(), Failure> {
    for other in fresh {
        if plan.targets.iter().any(|t| t.key == other.key) {
            continue;
        }
        if child(other, target) {
            return Err(failure(
                target,
                "A new subagent appeared; no sessions deleted. Refresh and confirm again",
            ));
        }
        if child(target, other) && !archived(&other.session) {
            return Err(failure(
                target,
                "Archive the parent session before deleting its subagent",
            ));
        }
    }
    Ok(())
}

fn child(child: &Target, parent: &Target) -> bool {
    is_child(
        (&child.key.0, &child.session),
        (&parent.key.0, &parent.session),
    )
}

fn close_targets(plan: &Confirmation, fresh: &[Target], out: &mut Outcome) -> Result<(), Failure> {
    for target in plan.targets.iter().rev() {
        let open = fresh
            .iter()
            .any(|t| t.key == target.key && !archived(&t.session));
        if !open {
            continue;
        }
        close_target(target).map_err(|e| {
            failure(
                target,
                format!("Could not archive it: {e}. Refresh and try again"),
            )
        })?;
        out.archived.push(target.key.clone());
    }
    // the notice counts the sessions archived before a failure.
    refresh(plan, true).map(|_| ())
}

fn close_target(target: &Target) -> Result<(), ev_client::Error> {
    match target.client.close(&target.key.1) {
        Err(e) if e.code() == Some("not_controller") => {
            target.client.claim(&target.key.1)?;
            target.client.close(&target.key.1)
        }
        result => result,
    }
}

fn delete_targets(plan: &Confirmation, out: &mut Outcome) {
    let mut kept: Vec<&Target> = Vec::new();
    for target in &plan.targets {
        if kept.iter().any(|t| child(t, target)) {
            kept.push(target);
            continue;
        }
        let workspace = plan.workspace && target.session.workspace.is_some();
        // only a workspace the server refused, after a second confirmation.
        let force = workspace && plan.dirty.iter().any(|(key, _)| key == &target.key);
        match target
            .client
            .delete_session(&target.key.1, workspace, force)
        {
            Ok(()) => out.removed.push(target.key.clone()),
            Err(e) => {
                kept.push(target);
                out.failures.push(if e.code() == Some("workspace_dirty") {
                    dirty(target, &e)
                } else {
                    failure(target, e)
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_client::{Client, Endpoint};
    use serde_json::{Value, json};
    use std::io::{BufRead, Read, Write};

    fn target(id: &str, parent: Option<&str>, status: &str) -> Target {
        Target {
            key: ("a".into(), id.into()),
            client: Client::new(Endpoint::Tcp("127.0.0.1:1".into()), "test"),
            session: serde_json::from_value(json!({
                "id": id, "cwd": "/tmp", "status": status,
                "updated": "2026-01-01T00:00:00Z",
                "parent": parent.map(|p| json!({"session": p, "machine": "a", "call": "tool"}))
            }))
            .unwrap(),
        }
    }

    fn plan(targets: Vec<Target>) -> Confirmation {
        Confirmation {
            peers: vec![("a".into(), targets[0].client.clone())],
            targets,
            workspace: true,
            drafts: false,
            dirty: Vec::new(),
            running: false,
        }
    }

    // each test owns its listener and checks every request, including absence of mutation.
    fn run(mut plan: Confirmation, steps: Vec<(&str, u16, Value)>) -> Outcome {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = Client::new(
            Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        for t in &mut plan.targets {
            t.client = client.clone();
        }
        plan.peers[0].1 = client;
        let (tx, rx) = std::sync::mpsc::channel();
        let steps: Vec<_> = steps
            .into_iter()
            .map(|(p, s, b)| (p.to_string(), s, b))
            .collect();
        let flags: Vec<_> = plan
            .targets
            .iter()
            .map(|t| {
                let workspace = plan.workspace && t.session.workspace.is_some();
                let force = workspace && plan.dirty.iter().any(|(key, _)| key == &t.key);
                (
                    format!("POST /v1/sessions/{}/delete", t.key.1),
                    (workspace, force),
                )
            })
            .collect();
        let server = std::thread::spawn(move || {
            let mut steps = steps.into_iter();
            loop {
                let Ok((mut socket, _)) = listener.accept() else {
                    if rx.try_recv().is_ok() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    continue;
                };
                let (path, body) = read_request(&socket);
                let (expected, status, reply) = steps.next().expect("unexpected request");
                assert_eq!(
                    path.split_whitespace()
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" "),
                    expected
                );
                if expected.ends_with("/delete") {
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    let (workspace, force) =
                        flags.iter().find(|(path, _)| path == &expected).unwrap().1;
                    assert_eq!(body, json!({"workspace": workspace, "force": force}));
                }
                let reply = reply.to_string();
                write!(
                    socket,
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
            assert!(steps.next().is_none(), "missing requests");
        });
        let out = send_deletes(&plan);
        tx.send(()).unwrap();
        server.join().unwrap();
        out
    }

    fn read_request(socket: &std::net::TcpStream) -> (String, Vec<u8>) {
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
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
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        (path, body)
    }

    fn info() -> (&'static str, u16, Value) {
        (
            "GET /v1/info",
            200,
            json!({"api": 4, "capabilities": ["session-delete"]}),
        )
    }

    fn listing(targets: &[Target]) -> (&'static str, u16, Value) {
        // session info is deserialize-only; retain the immutable bindings in the fixture.
        (
            "GET /v1/sessions",
            200,
            Value::Array(
                targets
                    .iter()
                    .map(|t| {
                        json!({
                            "id": t.session.id, "cwd": t.session.cwd, "status": t.session.status,
                            "workspace": t.session.workspace.as_ref().map(|_| json!({})),
                            "parent": t.session.parent.as_ref().map(|p| json!({"session":p.session,"machine":p.machine,"call":p.call})),
                            "updated": "2026-01-01T00:00:00Z"
                        })
                    })
                    .collect(),
            ),
        )
    }

    #[test]
    fn resumed_archived_target_requires_new_confirmation() {
        let p = plan(vec![target("root", None, "closed")]);
        let mut fresh = p.targets.clone();
        fresh[0].session.status = "running".into();
        assert!(validate(&p, &fresh, false).is_err());
    }

    #[test]
    fn changed_binding_and_new_descendant_refused() {
        let p = plan(vec![target("root", None, "closed")]);
        let mut fresh = p.targets.clone();
        fresh[0].session.cwd = "/elsewhere".into();
        assert!(validate(&p, &fresh, false).is_err());
        fresh = p.targets.clone();
        let mut extra = target("new", Some("root"), "idle");
        extra.key.0 = "previously-untargeted-peer".into();
        fresh.push(extra);
        assert!(validate(&p, &fresh, false).is_err());
        assert!(validate(&p, &fresh, true).is_err());
        fresh = p.targets.clone();
        fresh[0].session.workspace = Some(ev_protocol::WorkspaceIntent::default());
        assert!(validate(&p, &fresh, false).is_err());
    }

    #[test]
    fn missing_targets_are_idempotent_but_live_external_parents_are_refused() {
        let p = plan(vec![target("child", Some("parent"), "idle")]);
        assert!(validate(&p, &[], true).is_ok());
        let fresh = vec![target("parent", None, "idle")];
        assert!(validate(&p, &fresh, false).is_err());
        let mut fresh = p.targets.clone();
        fresh[0].session.parent.as_mut().unwrap().call = "different".into();
        assert!(validate(&p, &fresh, false).is_err());
        assert!(validate(&p, &p.targets, true).is_err());
    }

    #[test]
    fn controller_refusal_on_retry_never_claims_twice() {
        let p = plan(vec![target("root", None, "idle")]);
        let refused = json!({"code":"not_controller", "error":"claim first"});
        let out = run(
            p.clone(),
            vec![
                info(),
                listing(&p.targets),
                ("POST /v1/sessions/root/close", 409, refused.clone()),
                ("POST /v1/sessions/root/claim", 200, Value::Null),
                ("POST /v1/sessions/root/close", 409, refused),
            ],
        );
        assert_eq!(out.removed, Vec::<super::super::Key>::new());
        assert_eq!(out.archived, Vec::<super::super::Key>::new());
        assert_eq!(out.failures.len(), 1);
    }

    #[test]
    fn ancestors_close_first_claim_only_on_not_controller_then_children_delete() {
        let p = plan(vec![
            target("grandchild", Some("child"), "idle"),
            target("child", Some("root"), "idle"),
            target("root", None, "closed"),
        ]);
        let mut closed = p.targets.clone();
        for t in &mut closed {
            t.session.status = "closed".into();
        }
        let out = run(
            p.clone(),
            vec![
                info(),
                listing(&p.targets),
                (
                    "POST /v1/sessions/child/close",
                    409,
                    json!({"code":"not_controller", "error":"claim first"}),
                ),
                ("POST /v1/sessions/child/claim", 200, Value::Null),
                ("POST /v1/sessions/child/close", 200, Value::Null),
                ("POST /v1/sessions/grandchild/close", 200, Value::Null),
                listing(&closed),
                ("POST /v1/sessions/grandchild/delete", 200, Value::Null),
                ("POST /v1/sessions/child/delete", 200, Value::Null),
                ("POST /v1/sessions/root/delete", 200, Value::Null),
            ],
        );
        assert_eq!(out.removed.len(), 3);
        assert_eq!(
            out.archived,
            vec![p.targets[1].key.clone(), p.targets[0].key.clone()]
        );
    }

    #[test]
    fn close_failure_stops_deletion_and_reports_archived() {
        let p = plan(vec![
            target("child", Some("root"), "idle"),
            target("root", None, "idle"),
        ]);
        let out = run(
            p.clone(),
            vec![
                info(),
                listing(&p.targets),
                ("POST /v1/sessions/root/close", 200, Value::Null),
                (
                    "POST /v1/sessions/child/close",
                    409,
                    json!({"code":"busy", "error":"retry later"}),
                ),
            ],
        );
        assert_eq!(out.removed, Vec::<super::super::Key>::new());
        assert_eq!(out.archived, vec![p.targets[1].key.clone()]);
        assert!(out.failures[0].reason.contains("Could not archive it: retry later"));
    }

    #[test]
    fn new_descendant_before_close_prevents_mutation() {
        let p = plan(vec![target("root", None, "idle")]);
        let fresh = vec![p.targets[0].clone(), target("new", Some("root"), "idle")];
        let out = run(p, vec![info(), listing(&fresh)]);
        assert_eq!(out.archived, Vec::<super::super::Key>::new());
        assert_eq!(out.removed, Vec::<super::super::Key>::new());
        assert_eq!(out.failures.len(), 1);
    }

    #[test]
    fn new_descendant_after_close_prevents_delete() {
        let p = plan(vec![target("root", None, "idle")]);
        let fresh = vec![
            target("root", None, "closed"),
            target("new", Some("root"), "idle"),
        ];
        let out = run(
            p.clone(),
            vec![
                info(),
                listing(&p.targets),
                ("POST /v1/sessions/root/close", 200, Value::Null),
                listing(&fresh),
            ],
        );
        assert_eq!(out.archived.len(), 1);
        assert_eq!(out.removed, Vec::<super::super::Key>::new());
        assert_eq!(out.failures.len(), 1);
    }

    #[test]
    fn capability_and_offline_peer_prevent_mutation() {
        let p = plan(vec![target("root", None, "idle")]);
        let out = run(
            p.clone(),
            vec![("GET /v1/info", 200, json!({"api":4,"capabilities":[]}))],
        );
        assert_eq!(out.failures.len(), 1);
        let mut p = p;
        p.peers.push((
            "offline".into(),
            Client::new(
                Endpoint::Socket("/nonexistent/ev-worker.sock".into()),
                "test",
            ),
        ));
        let initial = listing(&p.targets);
        let out = run(p, vec![info(), initial]);
        assert_eq!(out.failures.len(), 1);
        assert_eq!(out.removed, Vec::<super::super::Key>::new());
    }

    #[test]
    fn failed_child_keeps_ancestors_but_independent_tree_proceeds() {
        let p = plan(vec![
            target("child", Some("root"), "closed"),
            target("root", None, "closed"),
            target("other", None, "closed"),
        ]);
        let out = run(
            p.clone(),
            vec![
                info(),
                listing(&p.targets),
                listing(&p.targets),
                (
                    "POST /v1/sessions/child/delete",
                    409,
                    json!({"code":"session_in_use", "error":"retained"}),
                ),
                ("POST /v1/sessions/other/delete", 200, Value::Null),
            ],
        );
        assert_eq!(out.removed, vec![p.targets[2].key.clone()]);
        assert_eq!(out.failures.len(), 1);
    }

    #[test]
    fn workspace_opt_out_and_unmanaged_targets_never_force() {
        for workspace in [false, true] {
            let mut p = plan(vec![
                target("managed", None, "closed"),
                target("plain", None, "closed"),
            ]);
            p.workspace = workspace;
            p.targets[0].session.workspace = Some(ev_protocol::WorkspaceIntent::default());
            let out = run(
                p.clone(),
                vec![
                    info(),
                    listing(&p.targets),
                    listing(&p.targets),
                    ("POST /v1/sessions/managed/delete", 200, Value::Null),
                    ("POST /v1/sessions/plain/delete", 200, Value::Null),
                ],
            );
            assert_eq!(out.removed.len(), 2);
        }
    }

    #[test]
    fn dirty_workspaces_are_never_forced_until_refused_and_confirmed() {
        let mut p = plan(vec![
            target("child", Some("root"), "closed"),
            target("root", None, "closed"),
            target("clean", None, "closed"),
        ]);
        for t in &mut p.targets {
            t.session.workspace = Some(ev_protocol::WorkspaceIntent::default());
        }
        let refused = json!({
            "code": "workspace_dirty",
            "error": "workspace has work: modified files"
        });
        let out = run(
            p.clone(),
            vec![
                info(),
                listing(&p.targets),
                listing(&p.targets),
                ("POST /v1/sessions/child/delete", 409, refused.clone()),
                ("POST /v1/sessions/clean/delete", 200, Value::Null),
            ],
        );
        assert_eq!(out.removed, vec![p.targets[2].key.clone()]);
        assert_eq!(out.failures.len(), 1);
        assert_eq!(out.failures[0].dirty, Some(p.targets[0].key.clone()));
        assert!(out.failures[0].reason.contains("(modified files)"));
        // the second confirmation forces the refused workspace alone.
        p.targets.truncate(2);
        p.dirty = vec![(p.targets[0].key.clone(), out.failures[0].reason.clone())];
        let out = run(
            p.clone(),
            vec![
                info(),
                listing(&p.targets),
                listing(&p.targets),
                ("POST /v1/sessions/child/delete", 200, Value::Null),
                ("POST /v1/sessions/root/delete", 409, refused),
            ],
        );
        assert_eq!(out.removed, vec![p.targets[0].key.clone()]);
        assert_eq!(out.failures[0].dirty, Some(p.targets[1].key.clone()));
    }
}
