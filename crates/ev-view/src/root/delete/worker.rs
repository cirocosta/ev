//! Execute only the scope whose destructive effects the dialog disclosed.
use super::super::Key;
use super::super::archived;
use super::super::listing::is_child;
use super::{Confirmation, Failure, Outcome, Target};
use rustc_hash::{FxHashMap, FxHashSet};

pub(super) fn send_deletes(plan: &Confirmation) -> Outcome {
    let mut out = Outcome::default();
    if plan.targets.is_empty() {
        return out;
    }
    let result = prepare(plan);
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
    }
}

fn prepare(plan: &Confirmation) -> Result<Vec<Target>, Failure> {
    if let Some(target) = plan.targets.iter().find(|t| !archived(&t.session)) {
        return Err(failure(
            target,
            "Active history cannot be deleted; archive separately first",
        ));
    }
    refresh(plan, true)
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
    // a group may hold thousands of targets among tens of thousands of
    // sessions: index them once rather than search the listing for each.
    let targets: FxHashSet<&Key> = plan.targets.iter().map(|t| &t.key).collect();
    let mut at: FxHashMap<&Key, usize> = FxHashMap::default();
    // the first session outside the plan that each id delegated, and the
    // first live one that holds each id.
    let mut delegated: FxHashMap<&str, usize> = FxHashMap::default();
    let mut live: FxHashMap<&str, usize> = FxHashMap::default();
    for (i, t) in fresh.iter().enumerate() {
        at.entry(&t.key).or_insert(i);
        if targets.contains(&t.key) {
            continue;
        }
        if let Some(link) = &t.session.parent {
            delegated.entry(link.session.as_str()).or_insert(i);
        }
        if !archived(&t.session) {
            live.entry(t.session.id.as_str()).or_insert(i);
        }
    }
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
        if let Some(&i) = at.get(&target.key) {
            validate_binding(target, &fresh[i], closed)?;
        }
        // whichever relation the listing shows first is the one to name.
        let child = delegated.get(target.session.id.as_str()).copied();
        let parent = target
            .session
            .parent
            .as_ref()
            .and_then(|link| live.get(link.session.as_str()).copied());
        match (child, parent) {
            (Some(c), p) if p.is_none_or(|p| c <= p) => {
                return Err(failure(
                    target,
                    "A new subagent appeared; no sessions deleted. Refresh and confirm again",
                ));
            }
            (_, Some(_)) => {
                return Err(failure(
                    target,
                    "Archive the parent session before deleting its subagent",
                ));
            }
            _ => {}
        }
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

fn child(child: &Target, parent: &Target) -> bool {
    is_child(
        (&child.key.0, &child.session),
        (&parent.key.0, &parent.session),
    )
}

fn delete_targets(plan: &Confirmation, out: &mut Outcome) {
    let mut kept: Vec<&Target> = Vec::new();
    for target in &plan.targets {
        if kept.iter().any(|t| child(t, target)) {
            kept.push(target);
            continue;
        }
        match target.client.delete_session(&target.key.1) {
            Ok(()) => out.removed.push(target.key.clone()),
            Err(e) => {
                kept.push(target);
                out.failures.push(failure(target, e));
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
            skipped: Vec::new(),
            drafts: false,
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
                    assert_eq!(body, json!({}));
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
    fn active_descendants_never_trigger_archive_or_delete_requests() {
        let p = plan(vec![
            target("child", Some("root"), "idle"),
            target("root", None, "closed"),
        ]);
        let out = run(p, vec![]);
        assert_eq!(out.removed, Vec::<(String, String)>::new());
        assert_eq!(out.failures.len(), 1);
    }

    #[test]
    fn managed_history_deletion_always_sends_false_flags() {
        let mut p = plan(vec![target("root", None, "closed")]);
        p.targets[0].session.workspace = Some(ev_protocol::WorkspaceIntent::default());
        let out = run(
            p.clone(),
            vec![
                listing(&p.targets),
                ("POST /v1/sessions/root/delete", 200, Value::Null),
            ],
        );
        assert_eq!(out.removed.len(), 1);
    }

    /// A group of thousands among tens of thousands of sessions checks in
    /// one pass over the listing, not once per target and session.
    #[test]
    fn large_groups_validate_in_one_pass() {
        let targets: Vec<Target> = (0..2_000)
            .map(|i| target(&format!("t{i}"), (i > 0).then_some("t0"), "closed"))
            .collect();
        let mut fresh = targets.clone();
        fresh.extend((0..40_000).map(|i| target(&format!("o{i}"), None, "idle")));
        let mut p = plan(targets);
        assert!(validate(&p, &fresh, true).is_ok());
        // a live session outside the group that one of them delegated.
        fresh.push(target("late", Some("t1999"), "idle"));
        let err = validate(&p, &fresh, true).unwrap_err();
        assert!(err.reason.contains("new subagent"), "{}", err.reason);
        fresh.pop();
        // a live parent outside the group, listed before the subagent.
        p.targets[1999].session.parent = Some(ev_protocol::Parent {
            session: "o7".into(),
            machine: "a".into(),
            call: "tool".into(),
        });
        let at = fresh.iter().position(|t| t.key.1 == "t1999").unwrap();
        fresh[at]
            .session
            .parent
            .clone_from(&p.targets[1999].session.parent);
        let err = validate(&p, &fresh, true).unwrap_err();
        assert!(err.reason.contains("Archive the parent"), "{}", err.reason);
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
    fn offline_peer_prevents_mutation() {
        let mut p = plan(vec![target("root", None, "closed")]);
        p.peers.push((
            "offline".into(),
            Client::new(
                Endpoint::Socket("/nonexistent/ev-worker.sock".into()),
                "test",
            ),
        ));
        let initial = listing(&p.targets);
        let out = run(p, vec![initial]);
        assert_eq!(out.failures.len(), 1);
        assert_eq!(out.removed, Vec::<super::super::Key>::new());
    }

    #[test]
    fn skipped_tree_in_refresh_is_not_deleted() {
        let mut p = plan(vec![target("safe", None, "closed")]);
        p.skipped.push("a / blocked: active subagent".into());
        let fresh = vec![
            p.targets[0].clone(),
            target("blocked", None, "closed"),
            target("active", Some("blocked"), "idle"),
        ];
        let out = run(
            p.clone(),
            vec![
                listing(&fresh),
                ("POST /v1/sessions/safe/delete", 200, Value::Null),
            ],
        );
        assert_eq!(out.removed, vec![p.targets[0].key.clone()]);
        assert!(out.failures.is_empty());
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
}
