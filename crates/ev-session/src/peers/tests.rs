use super::*;
use crate::{Config, Decision, Input, Parent, RuntimeFactory, Settings, new_id};
use ev_protocol::model::{Message, ToolCall, Usage};
use ev_provider::{Error, Progress, Provider, Request, Response};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Default)]
struct Script {
    replies: Arc<Mutex<VecDeque<Message>>>,
    requests: Arc<Mutex<Vec<Request>>>,
    hold: Arc<AtomicBool>,
}
impl Script {
    fn reply(&self, message: Message) {
        lock(&self.replies).push_back(message);
    }
    fn requests(&self) -> Vec<Request> {
        lock(&self.requests).clone()
    }
}
impl Provider for Script {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        lock(&self.requests).push(request.clone());
        while self.hold.load(Ordering::Acquire) {
            if cancel.load(Ordering::Acquire) {
                return Err(Error::Cancelled);
            }
            thread::sleep(Duration::from_millis(2));
        }
        Ok(Response {
            message: lock(&self.replies).pop_front().unwrap_or_else(|| Message {
                role: "assistant".into(),
                text: "done".into(),
                ..Message::default()
            }),
            usage: Usage::default(),
            ..Response::default()
        })
    }
}
/// Routes each session to its own script by model name.
#[derive(Default)]
struct Router(Mutex<HashMap<String, Script>>);
impl RuntimeFactory for Router {
    fn provider(&self, settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(
            lock(&self.0)
                .entry(settings.model.clone())
                .or_default()
                .clone(),
        ))
    }
}

struct Fixture {
    root: PathBuf,
    manager: Manager,
    router: Arc<Router>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ev-peers-test-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let router = Arc::new(Router::default());
        let manager = Manager::open(config(&root, router.clone())).unwrap();
        Self {
            root,
            manager,
            router,
        }
    }
    fn policy(&self, value: &Value) {
        let home = self.root.join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(
            home.join("settings.json"),
            json!({"approvals":{"sessions":value}}).to_string(),
        )
        .unwrap();
    }
    fn ask_policy(&self) {
        self.policy(
            &json!({"list_machine":"ask","read_outside_tree":"ask","send_outside_tree":"ask"}),
        );
    }
    fn script(&self, model: &str) -> Script {
        lock(&self.router.0)
            .entry(model.into())
            .or_default()
            .clone()
    }
    fn session(&self, model: &str, id: &str, parent: Option<Parent>) -> Arc<Session> {
        self.script(model);
        self.manager
            .create(
                id,
                self.root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                Settings {
                    provider: "test".into(),
                    model: model.into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                parent,
            )
            .unwrap()
    }
    /// A child recorded by its parent, as the subagent tool records it.
    fn child(&self, parent: &Arc<Session>, model: &str, call: &str) -> Arc<Session> {
        let parent_id = id_of(parent);
        let child = ev_protocol::child_id(&parent_id, call);
        {
            let mut owner = lock(&parent.inner);
            parent
                .append(
                    &mut owner,
                    "delegation",
                    "delegation",
                    json!({"action":"start","child":child,"call":call,"task":"task","permissions":"full-access","status":"starting"}),
                    AppendClass::Normal,
                )
                .unwrap();
        }
        self.session(
            model,
            &child,
            Some(Parent {
                session: parent_id,
                call: call.into(),
                machine: String::new(),
            }),
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.manager.shutdown();
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn config(root: &std::path::Path, router: Arc<Router>) -> Config {
    let mut config = Config::new(root.join("sessions"));
    config.config_directory = root.join("home");
    config.user_home = root.to_path_buf();
    config.provider = Arc::new(ev_provider::Factory {
        home: config.config_directory.clone(),
        codex_home: root.join("codex"),
        environment: BTreeMap::new(),
        version: "test".into(),
    });
    config.runtime = Some(router);
    config
}
fn id_of(session: &Session) -> String {
    text(&session.info(), "id").to_owned()
}
fn input(text: &str) -> Input {
    Input {
        id: new_id(),
        text: text.into(),
        mode: "queue".into(),
        ..Input::default()
    }
}
fn call(id: &str, name: &str, arguments: Value) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: id.into(),
            name: name.into(),
            arguments,
        }],
        ..Message::default()
    }
}
fn wait(mut condition: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < until, "timed out waiting for session");
        thread::sleep(Duration::from_millis(5));
    }
}
fn idle_after_turns(session: &Session, turns: usize) {
    wait(|| {
        text(&session.info(), "status") == "idle"
            && session
                .events()
                .iter()
                .filter(|e| text(e, "type") == "turn.end")
                .count()
                >= turns
    });
}
fn kinds(session: &Session, kind: &str) -> Vec<Value> {
    session
        .events()
        .into_iter()
        .filter(|e| text(e, "type") == kind)
        .collect()
}
fn result_of(session: &Session, call: &str) -> Value {
    session
        .events()
        .into_iter()
        .find(|e| text(&e["message"], "tool_call_id") == call)
        .map_or_else(|| panic!("no result for {call}"), |e| e["message"].clone())
}
fn mail(from: &str, key: &str, to: &str, text: &str) -> Mail {
    Mail {
        id: ev_protocol::peer::mail_id(from, key, to),
        key: key.into(),
        from: ev_protocol::peer::PeerAddress {
            machine: String::new(),
            session: from.into(),
        },
        to: ev_protocol::peer::PeerAddress {
            machine: String::new(),
            session: to.into(),
        },
        text: text.into(),
        evidence: Vec::new(),
    }
}
fn decide(session: &Session, approved: bool) -> Value {
    wait(|| text(&session.info(), "status") == "approval");
    let approval = session.info()["approval"].clone();
    session
        .decide(
            "client",
            Decision {
                approval: text(&approval, "id").into(),
                approved,
                reason: String::new(),
            },
        )
        .unwrap();
    approval
}

#[test]
fn mail_is_durable_idempotent_and_never_wakes_an_idle_recipient() {
    let fixture = Fixture::new();
    let sender = fixture.session("sender", &new_id(), None);
    let recipient = fixture.session("recipient", &new_id(), None);
    let message = mail(&id_of(&sender), "k", &id_of(&recipient), "contract changed");
    let receipt = fixture.manager.receive_mail(&message).unwrap();
    assert_eq!(receipt.id, message.id);
    assert!(!receipt.duplicate);
    assert!(fixture.manager.receive_mail(&message).unwrap().duplicate);
    let mut changed = message.clone();
    changed.text = "different".into();
    assert_eq!(
        fixture.manager.receive_mail(&changed).unwrap_err().code,
        ErrorCode::Conflict
    );
    let mut forged = message.clone();
    forged.id = new_id();
    assert_eq!(
        fixture.manager.receive_mail(&forged).unwrap_err().code,
        ErrorCode::Invalid
    );
    let missing = mail(&id_of(&sender), "k", &new_id(), "nobody");
    assert_eq!(
        fixture.manager.receive_mail(&missing).unwrap_err().code,
        ErrorCode::NotFound
    );
    // acceptance alone schedules nothing.
    thread::sleep(Duration::from_millis(100));
    assert_eq!(text(&recipient.info(), "status"), "idle");
    assert_eq!(kinds(&recipient, "turn.start").len(), 0);
    assert_eq!(fixture.script("recipient").requests().len(), 0);
    assert_eq!(kinds(&recipient, "mail").len(), 1);

    // independently started work delivers it as attributed data.
    recipient.submit("client", input("continue")).unwrap();
    idle_after_turns(&recipient, 1);
    let delivered: Vec<_> = kinds(&recipient, "message")
        .into_iter()
        .filter(|e| !text(&e["message"], "mail").is_empty())
        .collect();
    assert_eq!(delivered.len(), 1);
    let record = &delivered[0]["message"];
    assert_eq!(text(record, "input"), "");
    assert!(text(record, "text").starts_with(ev_protocol::peer::MAIL_HEADER));
    assert!(text(record, "text").contains("not a human request"));
    let request = &fixture.script("recipient").requests()[0];
    assert!(
        request
            .messages
            .iter()
            .any(|m| m.text == message.context() && m.role == "user")
    );
    assert_eq!(lock(&recipient.inner).state.pending_mail().count(), 0);
    // the shared transcript never shows peer mail as the person's message.
    let events: Vec<ev_protocol::Event> = recipient
        .events()
        .into_iter()
        .map(|e| serde_json::from_value(e).unwrap())
        .collect();
    let transcript = ev_protocol::Transcript::from_events(&events);
    let users: Vec<_> = transcript
        .entries
        .iter()
        .filter_map(|entry| match entry {
            ev_protocol::Entry::Turn(turn) => Some(turn),
            _ => None,
        })
        .flat_map(|turn| &turn.items)
        .filter_map(|item| match item {
            ev_protocol::Item::User { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(users, vec!["continue".to_owned()]);
}

#[test]
fn stored_recipient_accepts_mail_without_loading_or_recovery() {
    let root = std::env::temp_dir().join(format!("ev-peers-stored-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let router = Arc::new(Router::default());
    let id = new_id();
    {
        let manager = Manager::open(config(&root, router.clone())).unwrap();
        let session = manager
            .create(
                &id,
                root.to_str().unwrap(),
                vec![],
                Settings {
                    provider: "test".into(),
                    model: "stored".into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"unfinished"}),
                AppendClass::Normal,
            )
            .unwrap();
        drop(owner);
        manager.shutdown().unwrap();
    }
    let manager = Manager::open(config(&root, router)).unwrap();
    let message = mail(&new_id(), "k", &id, "for later");
    assert!(!manager.receive_mail(&message).unwrap().duplicate);
    assert!(manager.receive_mail(&message).unwrap().duplicate);
    assert_eq!(lock(&manager.sessions).len(), 0);
    let raw = manager.raw_events(&id).unwrap();
    assert_eq!(text(raw.last().unwrap(), "type"), "mail");
    // the unfinished turn awaits the next load's recovery, not this write.
    assert!(raw.iter().all(|e| text(e, "type") != "turn.end"));
    let page = manager.peer_page(&id, 0, 0).unwrap();
    assert_eq!(page.session.status, "running");
    assert_eq!(lock(&manager.sessions).len(), 0);
    let session = manager.get(&id).unwrap();
    assert_eq!(kinds(&session, "turn.end").len(), 1);
    assert_eq!(lock(&session.inner).state.pending_mail().count(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn running_turn_delivers_mail_at_its_next_boundary_without_skipping_tools() {
    let fixture = Fixture::new();
    let recipient = fixture.session("busy", &new_id(), None);
    let script = fixture.script("busy");
    script.reply(call("list", "glob_files", json!({"pattern":"*.none"})));
    script.hold.store(true, Ordering::Release);
    recipient.submit("client", input("work")).unwrap();
    wait(|| !script.requests().is_empty());
    let message = mail(&new_id(), "k", &id_of(&recipient), "status update");
    fixture.manager.receive_mail(&message).unwrap();
    script.hold.store(false, Ordering::Release);
    idle_after_turns(&recipient, 1);
    assert_eq!(kinds(&recipient, "turn.start").len(), 1);
    let requests = script.requests();
    assert!(requests.len() >= 2);
    assert!(
        !requests[0]
            .messages
            .iter()
            .any(|m| m.text == message.context())
    );
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| m.text == message.context())
    );
    // mail is not steering: the scheduled call still ran.
    assert_eq!(text(&result_of(&recipient, "list"), "skipped"), "");
}

#[test]
fn final_answer_boundary_extends_the_turn_for_arriving_mail() {
    let fixture = Fixture::new();
    let recipient = fixture.session("answer", &new_id(), None);
    let script = fixture.script("answer");
    script.hold.store(true, Ordering::Release);
    recipient.submit("client", input("work")).unwrap();
    wait(|| !script.requests().is_empty());
    let message = mail(&new_id(), "k", &id_of(&recipient), "late update");
    fixture.manager.receive_mail(&message).unwrap();
    script.hold.store(false, Ordering::Release);
    idle_after_turns(&recipient, 1);
    assert_eq!(kinds(&recipient, "turn.start").len(), 1);
    assert_eq!(script.requests().len(), 2);
}

#[test]
fn mail_alone_cannot_extend_a_turn_without_bound() {
    let fixture = Fixture::new();
    let recipient = fixture.session("bounded", &new_id(), None);
    let script = fixture.script("bounded");
    script.hold.store(true, Ordering::Release);
    recipient.submit("client", input("work")).unwrap();
    wait(|| !script.requests().is_empty());
    for key in 0..25 {
        let message = mail(&new_id(), &format!("k{key}"), &id_of(&recipient), "ping");
        fixture.manager.receive_mail(&message).unwrap();
    }
    script.hold.store(false, Ordering::Release);
    idle_after_turns(&recipient, 1);
    // one batch fills the turn's allowance; the rest waits for a later turn.
    assert_eq!(script.requests().len(), 2);
    let owner = lock(&recipient.inner);
    assert_eq!(owner.state.turn_mail_deliveries(), 20);
    assert_eq!(owner.state.pending_mail().count(), 5);
}

#[test]
fn unrelated_access_needs_required_approval_even_in_full_access() {
    let fixture = Fixture::new();
    fixture.ask_policy();
    let parent = fixture.session("parent", &new_id(), None);
    let child = fixture.child(&parent, "child", "spawn");
    let unrelated = fixture.session("unrelated", &new_id(), None);
    unrelated.submit("client", input("private plan")).unwrap();
    idle_after_turns(&unrelated, 1);
    let before = unrelated.events();
    let script = fixture.script("parent");
    script.reply(call(
        "tree",
        "session_read",
        json!({"session":id_of(&child)}),
    ));
    script.reply(call(
        "outside",
        "session_read",
        json!({"session":id_of(&unrelated)}),
    ));
    script.reply(call("machine", "session_list", json!({"scope":"machine"})));
    parent.submit("client", input("inspect")).unwrap();
    let approval = decide(&parent, false);
    assert_eq!(approval["required"], true);
    assert_eq!(approval["tool"], "session_read");
    assert!(text(&approval, "effect").contains(&id_of(&unrelated)));
    let approval = decide(&parent, true);
    assert_eq!(approval["tool"], "session_list");
    idle_after_turns(&parent, 1);
    let tree = result_of(&parent, "tree");
    assert_eq!(tree["failed"], false, "{tree}");
    let outside = result_of(&parent, "outside");
    assert_eq!(outside["failed"], true);
    assert!(text(&outside, "text").contains("did not approve"));
    assert!(!text(&outside, "text").contains("private plan"));
    let listed: Value = serde_json::from_str(text(&result_of(&parent, "machine"), "text")).unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 3);
    // passive inspection did not change the inspected session.
    assert_eq!(unrelated.events(), before);
    assert_eq!(kinds(&parent, "approval").len(), 2);
}

#[test]
fn child_tree_is_verified_from_both_ends_and_forged_children_fail_closed() {
    let fixture = Fixture::new();
    fixture.ask_policy();
    let parent = fixture.session("root", &new_id(), None);
    let child = fixture.child(&parent, "kid", "first");
    let sibling = fixture.child(&parent, "sibling", "second");
    // a forged claim: the identity derives from the parent, but the parent
    // never recorded this call.
    let forged = fixture.session(
        "forged",
        &ev_protocol::child_id(&id_of(&parent), "forged"),
        Some(Parent {
            session: id_of(&parent),
            call: "forged".into(),
            machine: String::new(),
        }),
    );
    fixture
        .script("kid")
        .reply(call("tree", "session_list", json!({})));
    child.submit("parent", input("list")).unwrap();
    idle_after_turns(&child, 1);
    let listed: Value = serde_json::from_str(text(&result_of(&child, "tree"), "text")).unwrap();
    assert_eq!(listed["verified"], true);
    let members: Vec<_> = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| text(s, "session").to_owned())
        .collect();
    assert_eq!(
        members,
        vec![id_of(&parent), id_of(&child), id_of(&sibling)]
    );

    fixture
        .script("forged")
        .reply(call("tree", "session_list", json!({})));
    fixture.script("forged").reply(call(
        "parent",
        "session_read",
        json!({"session":id_of(&parent)}),
    ));
    forged.submit("client", input("list")).unwrap();
    let approval = decide(&forged, false);
    assert_eq!(approval["required"], true);
    idle_after_turns(&forged, 1);
    let listed: Value = serde_json::from_str(text(&result_of(&forged, "tree"), "text")).unwrap();
    assert_eq!(listed["verified"], false);
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
}

#[test]
fn send_reports_each_recipient_and_retries_with_frozen_evidence() {
    let fixture = Fixture::new();
    fixture.ask_policy();
    let parent = fixture.session("lead", &new_id(), None);
    let child = fixture.child(&parent, "worker", "spawn");
    parent.submit("client", input("record a result")).unwrap();
    idle_after_turns(&parent, 1);
    let page = fixture.manager.peer_page(&id_of(&parent), 0, 20).unwrap();
    let evidence = page
        .records
        .iter()
        .find(|r| r.origin == "human")
        .unwrap()
        .clone();
    let missing = new_id();
    let send = json!({
        "recipients":[{"session":id_of(&child)},{"session":missing},{"session":id_of(&parent)}],
        "key":"contract-v2","text":"use the new contract",
        "evidence":[{"session":id_of(&parent),"seq":evidence.seq,"digest":evidence.digest}],
    });
    let script = fixture.script("lead");
    script.reply(call("first", "session_send", send.clone()));
    script.reply(call("retry", "session_send", send.clone()));
    let mut changed = send.clone();
    changed["text"] = json!("something else");
    script.reply(call("changed", "session_send", changed));
    parent.submit("client", input("tell them")).unwrap();
    // the missing recipient is outside the tree.
    let approval = decide(&parent, true);
    assert!(text(&approval, "effect").contains(&missing));
    // the person sees the in-tree excerpt the outside recipient would get.
    assert!(text(&approval, "effect").contains("excerpt from session"));
    assert!(text(&approval, "effect").contains(&evidence.text));
    decide(&parent, true);
    idle_after_turns(&parent, 2);

    let first = result_of(&parent, "first");
    assert_eq!(first["failed"], true);
    let receipts: Value = serde_json::from_str(text(&first, "text")).unwrap();
    let statuses: Vec<_> = receipts["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| text(r, "status").to_owned())
        .collect();
    assert_eq!(statuses, ["accepted", "rejected", "rejected"]);
    let retry: Value = serde_json::from_str(text(&result_of(&parent, "retry"), "text")).unwrap();
    assert_eq!(retry["receipts"][0]["status"], "accepted");
    assert_eq!(retry["receipts"][0]["duplicate"], true);
    let changed = result_of(&parent, "changed");
    assert_eq!(changed["failed"], true);
    assert!(text(&changed, "text").contains("different text or evidence"));

    let outbox = kinds(&parent, "mail.sent");
    assert_eq!(outbox.len(), 2);
    assert_eq!(outbox[0]["mail_sent"]["evidence"][0]["text"], evidence.text);
    let received = kinds(&child, "mail");
    assert_eq!(received.len(), 1);
    let mail: Mail = serde_json::from_value(received[0]["mail"].clone()).unwrap();
    assert_eq!(mail.evidence[0].digest, evidence.digest);
    assert!(mail.context().contains("Evidence the sender cites"));
    // the child was idle and stays idle.
    assert_eq!(kinds(&child, "turn.start").len(), 0);
}

#[test]
fn fork_keeps_delivered_mail_history_without_the_inbox() {
    let fixture = Fixture::new();
    let recipient = fixture.session("forked", &new_id(), None);
    let message = mail(&new_id(), "k", &id_of(&recipient), "context");
    fixture.manager.receive_mail(&message).unwrap();
    recipient.submit("client", input("go")).unwrap();
    idle_after_turns(&recipient, 1);
    let seq = kinds(&recipient, "message")
        .into_iter()
        .find(|e| !text(&e["message"], "mail").is_empty())
        .and_then(|e| e["seq"].as_u64())
        .unwrap();
    let fork = fixture
        .manager
        .fork(&id_of(&recipient), &new_id(), seq)
        .unwrap();
    assert_eq!(kinds(&fork, "mail").len(), 0);
    assert_eq!(lock(&fork.inner).state.inbox.len(), 0);
}

#[test]
fn public_records_exclude_private_payloads_and_page_by_sequence() {
    let fixture = Fixture::new();
    let session = fixture.session("records", &new_id(), None);
    fixture
        .script("records")
        .reply(call("secret", "glob_files", json!({"pattern":"TOKEN-*"})));
    session.submit("client", input("first")).unwrap();
    idle_after_turns(&session, 1);
    let page = fixture.manager.peer_page(&id_of(&session), 0, 2).unwrap();
    assert_eq!(page.records.len(), 2);
    assert!(page.has_more);
    let encoded = serde_json::to_string(&page).unwrap();
    assert!(!encoded.contains("TOKEN-"), "{encoded}");
    let next = fixture
        .manager
        .peer_page(&id_of(&session), page.next_after, 20)
        .unwrap();
    assert!(!next.has_more);
    assert!(
        next.records
            .iter()
            .all(|r| r.seq > page.next_after && r.digest == r.compute_digest())
    );
    let tool = next.records.iter().find(|r| r.role == "tool").unwrap();
    assert_eq!(tool.tool, "glob_files");
    assert_eq!(
        fixture.manager.peer_page(&new_id(), 0, 1).unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[test]
fn identity_attention_and_context_describe_this_session() {
    let fixture = Fixture::new();
    let session = fixture.session("self", &new_id(), None);
    fixture
        .manager
        .receive_mail(&mail(&new_id(), "k", &id_of(&session), "queued"))
        .unwrap();
    let script = fixture.script("self");
    script.reply(call("self", "session_self", json!({})));
    script.reply(call("attention", "session_attention", json!({})));
    script.reply(call(
        "context",
        "session_context",
        json!({"section":"tools","limit":20}),
    ));
    session.submit("client", input("who am i")).unwrap();
    idle_after_turns(&session, 1);
    let identity: Value = serde_json::from_str(text(&result_of(&session, "self"), "text")).unwrap();
    assert_eq!(identity["session"]["session"], id_of(&session));
    assert_eq!(identity["max_active_children"], 20);
    assert!(
        identity["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool == "session_send")
    );
    // the mail was delivered at the first boundary, so nothing is pending.
    let attention: Value =
        serde_json::from_str(text(&result_of(&session, "attention"), "text")).unwrap();
    assert_eq!(attention["pending_mail"].as_array().unwrap().len(), 0);
    let context: Value =
        serde_json::from_str(text(&result_of(&session, "context"), "text")).unwrap();
    assert!(
        context["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "session_context")
    );
}

#[test]
fn identity_reports_configured_effort_without_resolving_provider_defaults() {
    let fixture = Fixture::new();
    let session = fixture.session("self", &new_id(), None);
    for effort in [
        json!("high"),
        json!("low"),
        json!("auto"),
        json!(""),
        Value::Null,
    ] {
        {
            let mut owner = lock(&session.inner);
            if effort.is_null() {
                owner.state.session["settings"]
                    .as_object_mut()
                    .unwrap()
                    .remove("effort");
            } else {
                owner.state.session["settings"]["effort"] = effort.clone();
            }
        }
        let result = native(&session, "session_self", json!({}));
        assert!(!result.failed, "{}", result.text);
        let identity: Value = serde_json::from_str(&result.text).unwrap();
        assert!(identity.get("configured_effort").is_some());
        assert_eq!(identity["configured_effort"], effort);
        assert!(identity.get("effort").is_none());
    }
}

#[test]
fn required_child_approval_relays_to_a_person_in_the_full_access_parent() {
    let fixture = Fixture::new();
    fixture.ask_policy();
    let parent = fixture.session("relay-parent", &new_id(), None);
    let unrelated = fixture.session("relay-other", &new_id(), None);
    fixture.script("relay-parent").reply(call(
        "spawn",
        "subagent",
        json!({"task":"inspect","provider":"test","model":"relay-child"}),
    ));
    fixture.script("relay-child").reply(call(
        "peek",
        "session_read",
        json!({"session":id_of(&unrelated)}),
    ));
    parent.submit("client", input("delegate")).unwrap();
    // the parent's own turn ends; the child's approval waits on a person.
    let relayed = decide(&parent, false);
    assert_eq!(relayed["required"], true);
    assert_eq!(relayed["tool"], "session_read");
    assert_ne!(text(&relayed, "delegation"), "");
    let child = fixture
        .manager
        .get(&ev_protocol::child_id(&id_of(&parent), "spawn"))
        .unwrap();
    wait(|| {
        child
            .events()
            .iter()
            .any(|e| text(&e["message"], "tool_call_id") == "peek")
    });
    let result = result_of(&child, "peek");
    assert_eq!(result["failed"], true);
    assert!(text(&result, "text").contains("did not approve"));
}

#[test]
fn context_labels_a_compaction_summary_and_aligns_retained_origins() {
    let fixture = Fixture::new();
    let session = fixture.session("compacted", &new_id(), None);
    session.submit("client", input("first request")).unwrap();
    idle_after_turns(&session, 1);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "compact",
                "compact",
                json!({"start":1,"summary":"earlier work"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    fixture.script("compacted").reply(call(
        "context",
        "session_context",
        json!({"section":"messages","limit":20}),
    ));
    session.submit("client", input("second request")).unwrap();
    idle_after_turns(&session, 2);
    let page: Value = serde_json::from_str(text(&result_of(&session, "context"), "text")).unwrap();
    let messages = page["messages"].as_array().unwrap();
    assert_eq!(messages[0]["origin"], "summary", "{page}");
    assert!(text(&messages[0], "text").contains("earlier work"));
    assert_eq!(messages[1]["origin"], "assistant");
    let second = messages
        .iter()
        .find(|m| text(m, "text") == "second request")
        .unwrap();
    assert_eq!(second["origin"], "human");
    assert!(messages.iter().all(|m| text(m, "text") != "first request"));
}

#[test]
fn unloaded_mail_write_and_a_concurrent_load_both_complete_once() {
    let root = std::env::temp_dir().join(format!("ev-peers-race-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let router = Arc::new(Router::default());
    let ids: Vec<String> = (0..8).map(|_| new_id()).collect();
    {
        let manager = Manager::open(config(&root, router.clone())).unwrap();
        for id in &ids {
            manager
                .create(
                    id,
                    root.to_str().unwrap(),
                    vec![],
                    Settings {
                        provider: "test".into(),
                        model: "race".into(),
                        permissions: "full-access".into(),
                        ..Settings::default()
                    },
                    None,
                )
                .unwrap();
        }
        manager.shutdown().unwrap();
    }
    let manager = Manager::open(config(&root, router)).unwrap();
    for id in &ids {
        let message = mail(&new_id(), "k", id, "racing");
        let (received, loaded) = thread::scope(|scope| {
            let sender = scope.spawn(|| manager.receive_mail(&message));
            let loader = scope.spawn(|| manager.get(id));
            (sender.join().unwrap(), loader.join().unwrap())
        });
        received.unwrap();
        let session = loaded.unwrap();
        // either order leaves exactly one durable receipt in the loaded owner.
        assert_eq!(kinds(&session, "mail").len(), 1);
        assert_eq!(lock(&session.inner).state.inbox.len(), 1);
        assert!(manager.receive_mail(&message).unwrap().duplicate);
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unloads_racing_mail_keep_every_receipt() {
    let root = std::env::temp_dir().join(format!("ev-peers-unload-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let manager = Manager::open(config(&root, Arc::new(Router::default()))).unwrap();
    let id = new_id();
    drop(
        manager
            .create(
                &id,
                root.to_str().unwrap(),
                vec![],
                Settings {
                    provider: "test".into(),
                    model: "race".into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap(),
    );
    let stop = std::sync::atomic::AtomicBool::new(false);
    let unloaded = std::sync::atomic::AtomicUsize::new(0);
    thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Acquire) {
                let count = manager.unload_idle(Duration::ZERO).len();
                unloaded.fetch_add(count, Ordering::AcqRel);
                thread::yield_now();
            }
        });
        for n in 0..100 {
            // loaded or not, the recipient's journal is never busy.
            manager
                .receive_mail(&mail(&new_id(), &format!("k{n}"), &id, "racing"))
                .unwrap();
            if n % 5 == 0 {
                let before = unloaded.load(Ordering::Acquire);
                drop(manager.get(&id).unwrap());
                // on one core the unloader may never run between mails;
                // every other load waits for it, and the rest race it.
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while n % 10 == 0 && unloaded.load(Ordering::Acquire) == before {
                    assert!(std::time::Instant::now() < deadline, "never unloaded");
                    thread::yield_now();
                }
            }
        }
        stop.store(true, Ordering::Release);
    });
    assert!(unloaded.into_inner() >= 10);
    let session = manager.get(&id).unwrap();
    assert_eq!(kinds(&session, "mail").len(), 100);
    assert_eq!(lock(&session.inner).state.inbox.len(), 100);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Routes peer operations to other managers by machine name, as discovery
/// would route them to other servers.
#[derive(Default)]
struct Machines(Mutex<HashMap<String, Manager>>);
impl Machines {
    fn manager(&self, machine: &str) -> Result<Manager> {
        lock(&self.0)
            .get(machine)
            .cloned()
            .ok_or_else(|| SessionError::unavailable(format!("no machine {machine}")))
    }
}
impl crate::RemoteChildren for Machines {
    fn models(&self, _: &str, _: &AtomicBool) -> Result<Value> {
        Err(SessionError::unavailable("unused"))
    }
    fn launch(&self, _: &str, _: Value, _: Input, _: &AtomicBool) -> Result<crate::RemoteHandle> {
        Err(SessionError::unavailable("unused"))
    }
    fn observe(&self, _: &crate::RemoteHandle, _: &AtomicBool) -> Result<Value> {
        Err(SessionError::unavailable("unused"))
    }
    fn decide(&self, _: &crate::RemoteHandle, _: Decision, _: &AtomicBool) -> Result<()> {
        Err(SessionError::unavailable("unused"))
    }
    fn stop(&self, _: &crate::RemoteHandle, _: &AtomicBool) -> Result<()> {
        Err(SessionError::unavailable("unused"))
    }
    fn machines(&self, _: &AtomicBool) -> Result<Value> {
        Ok(json!([]))
    }
    fn peer_list(
        &self,
        machine: &str,
        after: u64,
        limit: usize,
        _: &AtomicBool,
    ) -> Result<PeerList> {
        self.manager(machine)?.peer_list(after, limit)
    }
    fn peer_page(
        &self,
        machine: &str,
        session: &str,
        after: u64,
        limit: usize,
        _: &AtomicBool,
    ) -> Result<PeerPage> {
        self.manager(machine)?.peer_page(session, after, limit)
    }
    fn send_mail(&self, machine: &str, mail: &Mail, _: &AtomicBool) -> Result<MailReceipt> {
        self.manager(machine)?.receive_mail(mail)
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "two servers, a parent, and both children are assembled in one scenario"
)]
fn remote_child_verifies_its_parent_and_mails_a_sibling_across_machines() {
    let root = std::env::temp_dir().join(format!("ev-peers-remote-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let router = Arc::new(Router::default());
    let machines = Arc::new(Machines::default());
    let open = |name: &'static str| {
        let directory = root.join(name);
        fs::create_dir(&directory).unwrap();
        let mut config = config(&directory, router.clone());
        config.machine = Some(Arc::new(move || name.to_owned()));
        config.remote_children = Some(machines.clone());
        let manager = Manager::open(config).unwrap();
        lock(&machines.0).insert(name.into(), manager.clone());
        manager
    };
    let near = open("near");
    let far = open("far");
    let settings = |model: &str| Settings {
        provider: "test".into(),
        model: model.into(),
        permissions: "full-access".into(),
        ..Settings::default()
    };
    let cwd = root.to_str().unwrap();
    let parent = near
        .create(&new_id(), cwd, vec![], settings("p"), None)
        .unwrap();
    let parent_id = id_of(&parent);
    let edge = |call: &str, machine: &str| {
        let child = ev_protocol::child_id(&parent_id, call);
        let mut owner = lock(&parent.inner);
        parent
            .append(
                &mut owner,
                "delegation",
                "delegation",
                json!({"action":"start","child":child,"call":call,"machine":machine,"task":"t","permissions":"full-access","status":"starting"}),
                AppendClass::Normal,
            )
            .unwrap();
        child
    };
    let sibling_id = edge("local", "");
    let child_id = edge("remote", "far");
    let sibling = near
        .create(
            &sibling_id,
            cwd,
            vec![],
            settings("s"),
            Some(Parent {
                session: parent_id.clone(),
                call: "local".into(),
                machine: String::new(),
            }),
        )
        .unwrap();
    let child = far
        .create(
            &child_id,
            cwd,
            vec![],
            settings("c"),
            Some(Parent {
                session: parent_id.clone(),
                call: "remote".into(),
                machine: "near".into(),
            }),
        )
        .unwrap();
    // restrictive outside policy must not block verification or in-tree routes.
    fs::create_dir_all(root.join("far/home")).unwrap();
    fs::write(
        root.join("far/home/settings.json"),
        json!({"approvals":{"sessions":{"list_machine":"deny","read_outside_tree":"deny","send_outside_tree":"deny"}}}).to_string(),
    )
    .unwrap();
    let unrelated = near
        .create(&new_id(), cwd, vec![], settings("unrelated"), None)
        .unwrap();
    let script = lock(&router.0).entry("c".into()).or_default().clone();
    script.reply(call("tree", "session_list", json!({})));
    script.reply(call(
        "mail",
        "session_send",
        json!({"recipients":[{"session":sibling_id,"machine":"near"}],"key":"k","text":"sibling update"}),
    ));
    script.reply(call(
        "outside-list",
        "session_list",
        json!({"scope":"machine","machine":"near"}),
    ));
    script.reply(call(
        "outside-read",
        "session_read",
        json!({"session":id_of(&unrelated),"machine":"near"}),
    ));
    script.reply(call(
        "outside-send",
        "session_send",
        json!({"recipients":[{"session":id_of(&unrelated),"machine":"near"}],"key":"outside","text":"blocked"}),
    ));
    child.submit("parent", input("coordinate")).unwrap();
    idle_after_turns(&child, 1);
    // no approval was needed for the verified tree.
    assert_eq!(kinds(&child, "approval").len(), 0);
    let listed: Value = serde_json::from_str(text(&result_of(&child, "tree"), "text")).unwrap();
    assert_eq!(listed["verified"], true, "{listed}");
    let members: Vec<(String, String)> = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (text(s, "machine").to_owned(), text(s, "session").to_owned()))
        .collect();
    assert_eq!(
        members,
        vec![
            ("near".to_owned(), parent_id.clone()),
            ("near".to_owned(), sibling_id.clone()),
            (String::new(), child_id.clone()),
        ]
    );
    let sent: Value = serde_json::from_str(text(&result_of(&child, "mail"), "text")).unwrap();
    assert_eq!(sent["receipts"][0]["status"], "accepted", "{sent}");
    let received = kinds(&sibling, "mail");
    assert_eq!(received.len(), 1);
    assert_eq!(received[0]["mail"]["from"]["machine"], "far");
    for (call, field) in [
        ("outside-list", "list_machine"),
        ("outside-read", "read_outside_tree"),
        ("outside-send", "send_outside_tree"),
    ] {
        let result = result_of(&child, call);
        assert_eq!(result["failed"], true, "{result}");
        assert!(text(&result, "text").contains(field), "{result}");
    }
    assert_eq!(kinds(&unrelated, "mail").len(), 0);
    assert_eq!(kinds(&child, "mail.sent").len(), 1);
    // the same session ID through another route is not the tree member.
    let tree = child.tree(&AtomicBool::new(false));
    assert!(!tree.contains(&ev_protocol::peer::PeerAddress {
        machine: "elsewhere".into(),
        session: sibling_id,
    }));
    lock(&machines.0).clear();
    far.shutdown().unwrap();
    near.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn waiting_on_a_child_yields_when_mail_arrives() {
    let fixture = Fixture::new();
    let parent = fixture.session("waiter", &new_id(), None);
    let child = fixture.child(&parent, "slow", "spawn");
    fixture
        .script("waiter")
        .reply(call("wait", "subagent", json!({"session":id_of(&child)})));
    parent.submit("client", input("wait for it")).unwrap();
    wait(|| {
        parent
            .events()
            .iter()
            .any(|e| e["message"]["tool_calls"][0]["id"] == "wait")
    });
    thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    fixture
        .manager
        .receive_mail(&mail(&new_id(), "k", &id_of(&parent), "news"))
        .unwrap();
    wait(|| {
        parent
            .events()
            .iter()
            .any(|e| text(&e["message"], "tool_call_id") == "wait")
    });
    // the wait would otherwise last up to a minute.
    assert!(started.elapsed() < Duration::from_secs(5));
    idle_after_turns(&parent, 1);
    assert_eq!(lock(&parent.inner).state.pending_mail().count(), 0);
}

#[test]
fn default_machine_listing_needs_no_approval() {
    let fixture = Fixture::new();
    let session = fixture.session("default", &new_id(), None);
    let result = session.session_tool(
        &ToolCall {
            id: "list".into(),
            name: "session_list".into(),
            arguments: json!({"scope":"machine","limit":1}),
        },
        &[],
        &AtomicBool::new(true),
    );
    assert!(!result.failed, "{}", result.text);
    assert_eq!(kinds(&session, "approval").len(), 0);
}

fn native(session: &Arc<Session>, name: &str, arguments: Value) -> ev_tools::ToolResult {
    session.session_tool(
        &ToolCall {
            id: "direct".into(),
            name: name.into(),
            arguments,
        },
        &[],
        &AtomicBool::new(false),
    )
}

fn send_in_turn(
    fixture: &Fixture,
    sender: &Arc<Session>,
    arguments: Value,
) -> ev_tools::ToolResult {
    let id = new_id();
    let turns = kinds(sender, "turn.end").len() + 1;
    fixture
        .script("sender")
        .reply(call(&id, "session_send", arguments));
    sender.submit("client", input("send")).unwrap();
    idle_after_turns(sender, turns);
    let result = result_of(sender, &id);
    ev_tools::ToolResult {
        text: text(&result, "text").into(),
        failed: result["failed"].as_bool().unwrap(),
        ..ev_tools::ToolResult::default()
    }
}

#[test]
fn default_outside_reads_sends_and_machine_pagination_are_passive() {
    let fixture = Fixture::new();
    let sender = fixture.session("sender", &new_id(), None);
    let other = fixture.session("other", &new_id(), None);
    other.submit("client", input("public result")).unwrap();
    idle_after_turns(&other, 1);
    let before = other.events();
    let first = native(
        &sender,
        "session_list",
        json!({"scope":"machine","limit":1}),
    );
    assert!(!first.failed, "{}", first.text);
    let page: Value = serde_json::from_str(&first.text).unwrap();
    assert_eq!(page["has_more"], true);
    let second = native(
        &sender,
        "session_list",
        json!({"scope":"machine","limit":1,"after":page["next_after"]}),
    );
    let next: Value = serde_json::from_str(&second.text).unwrap();
    assert_eq!(next["has_more"], false);
    assert_ne!(
        page["sessions"][0]["session"],
        next["sessions"][0]["session"]
    );
    let read = native(
        &sender,
        "session_read",
        json!({"session":id_of(&other),"limit":1}),
    );
    assert!(!read.failed, "{}", read.text);
    let page: PeerPage = serde_json::from_str(&read.text).unwrap();
    assert!(page.has_more);
    let record = &page.records[0];
    let send = send_in_turn(
        &fixture,
        &sender,
        json!({"recipients":[{"session":id_of(&other)}],"key":"default","text":"result","evidence":[{"session":id_of(&other),"seq":record.seq,"digest":record.digest}]}),
    );
    assert!(!send.failed, "{}", send.text);
    assert_eq!(kinds(&sender, "approval").len(), 0);
    assert_eq!(other.events().len(), before.len() + 1);
    assert_eq!(kinds(&other, "turn.start").len(), 1);
}

#[test]
fn send_and_evidence_modes_are_independent_and_denials_precede_effects() {
    for send_mode in ["allow", "ask", "deny"] {
        for read_mode in ["allow", "ask", "deny"] {
            for outside_recipient in [false, true] {
                let fixture = Fixture::new();
                fixture
                    .policy(&json!({"send_outside_tree":send_mode,"read_outside_tree":read_mode}));
                let sender = fixture.session("sender", &new_id(), None);
                let child = fixture.child(&sender, "child", "spawn");
                let source = fixture.session("source", &new_id(), None);
                source.submit("client", input("evidence")).unwrap();
                idle_after_turns(&source, 1);
                let record = fixture
                    .manager
                    .peer_page(&id_of(&source), 0, 1)
                    .unwrap()
                    .records
                    .remove(0);
                let recipient = if outside_recipient { &source } else { &child };
                fixture.script("sender").reply(call("send", "session_send", json!({
                    "recipients":[{"session":id_of(recipient)}],"key":"matrix","text":"report",
                    "evidence":[{"session":id_of(&source),"seq":record.seq,"digest":record.digest}]
                })));
                sender.submit("client", input("send")).unwrap();
                let denied = read_mode == "deny" || (outside_recipient && send_mode == "deny");
                let ask =
                    !denied && (read_mode == "ask" || (outside_recipient && send_mode == "ask"));
                if ask {
                    let approval = decide(&sender, true);
                    assert_eq!(approval["required"], true);
                    assert!(text(&approval, "effect").contains(&id_of(&source)));
                }
                idle_after_turns(&sender, 1);
                let result = result_of(&sender, "send");
                assert_eq!(
                    result["failed"], denied,
                    "{send_mode}/{read_mode}/{outside_recipient}: {result}"
                );
                assert_eq!(kinds(&sender, "approval").len(), usize::from(ask));
                assert_eq!(kinds(&sender, "mail.sent").len(), usize::from(!denied));
                assert_eq!(kinds(recipient, "mail").len(), usize::from(!denied));
            }
        }
    }
}

#[test]
fn in_tree_calls_ignore_broken_settings_and_outside_calls_fail_closed() {
    let fixture = Fixture::new();
    let sender = fixture.session("sender", &new_id(), None);
    let child = fixture.child(&sender, "child", "spawn");
    fixture.policy(
        &json!({"list_machine":"deny","read_outside_tree":"deny","send_outside_tree":"deny"}),
    );
    fs::write(fixture.root.join("home/settings.json"), "{broken").unwrap();
    for (name, arguments) in [
        ("session_list", json!({})),
        ("session_read", json!({"session":id_of(&child)})),
        (
            "session_send",
            json!({"recipients":[{"session":id_of(&child)}],"key":"tree","text":"hello"}),
        ),
    ] {
        let result = if name == "session_send" {
            send_in_turn(&fixture, &sender, arguments)
        } else {
            native(&sender, name, arguments)
        };
        assert!(!result.failed, "{}", result.text);
    }
    for (name, arguments) in [
        (
            "session_list",
            json!({"scope":"machine","machine":"unreachable"}),
        ),
        (
            "session_read",
            json!({"session":new_id(),"machine":"unreachable"}),
        ),
        (
            "session_send",
            json!({"recipients":[{"session":new_id(),"machine":"unreachable"}],"key":"remote","text":"hello"}),
        ),
    ] {
        let result = native(&sender, name, arguments);
        assert!(
            result.failed && result.text.contains("cannot load session approvals"),
            "{}",
            result.text
        );
    }
    assert_eq!(kinds(&sender, "approval").len(), 0);
    assert_eq!(kinds(&sender, "mail.sent").len(), 1);
}

#[test]
fn frozen_retries_recheck_both_policies_without_new_outbox_or_delivery() {
    let fixture = Fixture::new();
    let sender = fixture.session("sender", &new_id(), None);
    let other = fixture.session("other", &new_id(), None);
    other.submit("client", input("evidence")).unwrap();
    idle_after_turns(&other, 1);
    let record = fixture
        .manager
        .peer_page(&id_of(&other), 0, 1)
        .unwrap()
        .records
        .remove(0);
    let arguments = json!({"recipients":[{"session":id_of(&other)}],"key":"retry","text":"report",
        "evidence":[{"session":id_of(&other),"seq":record.seq,"digest":record.digest}]});
    let result = send_in_turn(&fixture, &sender, arguments.clone());
    assert!(!result.failed, "{}", result.text);
    for field in ["send_outside_tree", "read_outside_tree"] {
        fixture.policy(&json!({field:"deny"}));
        let result = native(&sender, "session_send", arguments.clone());
        assert!(
            result.failed && result.text.contains(field),
            "{}",
            result.text
        );
    }
    fixture.ask_policy();
    fixture
        .script("sender")
        .reply(call("retry", "session_send", arguments));
    sender.submit("client", input("retry")).unwrap();
    let approval = decide(&sender, true);
    assert_eq!(approval["required"], true);
    assert!(text(&approval, "effect").contains(&record.text));
    idle_after_turns(&sender, 2);
    let retry: Value = serde_json::from_str(text(&result_of(&sender, "retry"), "text")).unwrap();
    assert_eq!(retry["receipts"][0]["duplicate"], true);
    assert_eq!(kinds(&sender, "mail.sent").len(), 2);
    assert_eq!(kinds(&other, "mail").len(), 1);
}

#[test]
fn explicit_modes_are_independent_of_session_permissions() {
    for permissions in ["ask", "full-access"] {
        for mode in ["allow", "ask", "deny"] {
            let fixture = Fixture::new();
            fixture.policy(&json!({"list_machine":mode,"read_outside_tree":mode}));
            let session = fixture
                .manager
                .create(
                    &new_id(),
                    fixture.root.to_str().unwrap(),
                    vec![],
                    Settings {
                        provider: "test".into(),
                        model: "caller".into(),
                        permissions: permissions.into(),
                        ..Settings::default()
                    },
                    None,
                )
                .unwrap();
            let other = fixture.session("other", &new_id(), None);
            fixture.script("caller").reply(call(
                "list",
                "session_list",
                json!({"scope":"machine"}),
            ));
            fixture.script("caller").reply(call(
                "read",
                "session_read",
                json!({"session":id_of(&other)}),
            ));
            session.submit("client", input("inspect")).unwrap();
            if mode == "ask" {
                assert_eq!(decide(&session, true)["required"], true);
                assert_eq!(decide(&session, true)["required"], true);
            }
            idle_after_turns(&session, 1);
            for name in ["list", "read"] {
                assert_eq!(result_of(&session, name)["failed"], mode == "deny");
            }
            assert_eq!(
                kinds(&session, "approval").len(),
                if mode == "ask" { 2 } else { 0 }
            );
        }
    }
}

#[test]
fn remote_denials_precede_routing_and_evidence_reads_even_when_other_policy_asks() {
    let fixture = Fixture::new();
    let session = fixture.session("caller", &new_id(), None);
    fixture.policy(
        &json!({"list_machine":"deny","read_outside_tree":"deny","send_outside_tree":"deny"}),
    );
    for (name, arguments, field) in [
        (
            "session_list",
            json!({"scope":"machine","machine":"missing"}),
            "list_machine",
        ),
        (
            "session_read",
            json!({"machine":"missing","session":new_id()}),
            "read_outside_tree",
        ),
        (
            "session_send",
            json!({"recipients":[{"machine":"missing","session":new_id()}],"key":"remote","text":"hello"}),
            "send_outside_tree",
        ),
    ] {
        let result = native(&session, name, arguments);
        assert!(
            result.failed && result.text.contains(field),
            "{}",
            result.text
        );
    }
    for (send_mode, read_mode, field) in [
        ("ask", "deny", "read_outside_tree"),
        ("deny", "ask", "send_outside_tree"),
    ] {
        fixture.policy(&json!({"send_outside_tree":send_mode,"read_outside_tree":read_mode}));
        let result = native(
            &session,
            "session_send",
            json!({
                "recipients":[{"machine":"missing","session":new_id()}],"key":"remote","text":"hello",
                "evidence":[{"machine":"missing","session":new_id(),"seq":1,"digest":"a".repeat(64)}]
            }),
        );
        assert!(
            result.failed && result.text.contains(field),
            "{}",
            result.text
        );
    }
    assert_eq!(kinds(&session, "approval").len(), 0);
    assert_eq!(kinds(&session, "mail.sent").len(), 0);
}

#[test]
fn an_approval_uses_one_snapshot_and_next_call_observes_policy_changes() {
    let fixture = Fixture::new();
    fixture.policy(&json!({"read_outside_tree":"ask"}));
    let session = fixture.session("caller", &new_id(), None);
    let other = fixture.session("other", &new_id(), None);
    for id in ["first", "next"] {
        fixture
            .script("caller")
            .reply(call(id, "session_read", json!({"session":id_of(&other)})));
    }
    session.submit("client", input("inspect")).unwrap();
    wait(|| text(&session.info(), "status") == "approval");
    fixture.policy(&json!({"read_outside_tree":"deny"}));
    decide(&session, true);
    idle_after_turns(&session, 1);
    assert_eq!(result_of(&session, "first")["failed"], false);
    assert_eq!(result_of(&session, "next")["failed"], true);
    assert_eq!(kinds(&session, "approval").len(), 1);
}

#[test]
fn unloaded_pages_fold_the_journal_once_until_it_changes() {
    let fixture = Fixture::new();
    let session = fixture.session("folded", &new_id(), None);
    let id = id_of(&session);
    for turn in 0..3 {
        session
            .submit("client", input(&format!("turn {turn}")))
            .unwrap();
        idle_after_turns(&session, turn + 1);
    }
    let pages = |manager: &Manager| {
        let mut records = Vec::new();
        let mut after = 0;
        loop {
            let page = manager.peer_page(&id, after, 2).unwrap();
            records.extend(page.records);
            after = page.next_after;
            if !page.has_more {
                return (page.session, records);
            }
        }
    };
    let loaded = pages(&fixture.manager);
    drop(session);
    wait(|| fixture.manager.unload_idle(Duration::ZERO).contains(&id));
    let folds = fixture.manager.passive.folds();
    let unloaded = pages(&fixture.manager);
    // the same pages as the loaded session's, from one fold.
    assert_eq!(
        serde_json::to_value(&unloaded).unwrap(),
        serde_json::to_value(&loaded).unwrap()
    );
    assert!(unloaded.1.len() >= 6);
    assert_eq!(fixture.manager.passive.folds(), folds + 1);
    let last = unloaded.0.last_seq;
    fixture
        .manager
        .receive_mail(&mail(&new_id(), "k", &id, "hello"))
        .unwrap();
    let changed = fixture.manager.peer_page(&id, 0, 0).unwrap();
    assert_eq!(changed.session.last_seq, last + 1);
    assert_eq!(fixture.manager.passive.folds(), folds + 2);
}

#[test]
fn passive_folds_keep_a_bounded_number_of_bytes() {
    let passive = Passive::default();
    let folded = |bytes| {
        std::sync::Arc::new(Folded {
            summary: PeerSummary::default(),
            lines: Vec::new(),
            bytes,
        })
    };
    for id in ["a", "b", "c"] {
        passive.insert(id, "1".into(), folded(PASSIVE_BYTES / 3 + 1));
    }
    let (kept, bytes) = passive.kept();
    assert_eq!(kept, 2);
    assert!(bytes <= PASSIVE_BYTES);
    assert!(passive.get("a", "1").is_none());
    assert!(passive.get("c", "1").is_some());
    assert!(passive.get("c", "2").is_none());
    passive.insert("huge", "1".into(), folded(PASSIVE_BYTES + 1));
    assert!(passive.get("huge", "1").is_none());
}

#[test]
fn machine_pages_list_each_session_once_in_id_order() {
    let fixture = Fixture::new();
    let mut ids: Vec<_> = (0..7)
        .map(|_| id_of(&fixture.session("listed", &new_id(), None)))
        .collect();
    ids.sort();
    // a journal another session wrote lists as nothing, here at the end.
    fs::copy(
        fixture
            .root
            .join("sessions")
            .join(format!("{}.jsonl", ids[0])),
        fixture
            .root
            .join("sessions")
            .join(format!("{}.jsonl", "f".repeat(32))),
    )
    .unwrap();
    let mut seen = Vec::new();
    let mut after = 0;
    let mut pages = 0;
    loop {
        let page = fixture.manager.peer_list(after, 3).unwrap();
        pages += 1;
        seen.extend(page.sessions.iter().map(|s| s.session.clone()));
        after = page.next_after;
        if !page.has_more {
            break;
        }
    }
    assert_eq!(seen, ids);
    assert_eq!(pages, 3);
}

#[test]
fn unloaded_mail_shows_in_the_next_listing() {
    let root = std::env::temp_dir().join(format!("ev-peers-listed-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let manager = Manager::open(config(&root, Arc::new(Router::default()))).unwrap();
    let id = new_id();
    drop(
        manager
            .create(
                &id,
                root.to_str().unwrap(),
                vec![],
                Settings {
                    provider: "test".into(),
                    model: "listed".into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap(),
    );
    assert_eq!(
        manager.unload_idle(Duration::ZERO),
        std::slice::from_ref(&id)
    );
    let last_seq = |manager: &Manager| {
        let list = manager.list().unwrap();
        assert_eq!(list.len(), 1);
        list[0]["last_seq"].as_u64().unwrap()
    };
    let before = last_seq(&manager);
    // a second listing within the minute trusts what the first kept.
    assert_eq!(last_seq(&manager), before);
    let generation = manager.listing_generation();
    manager
        .receive_mail(&mail(&new_id(), "k", &id, "listed"))
        .unwrap();
    assert!(manager.listing_generation() > generation);
    assert_eq!(last_seq(&manager), before + 1);
    assert_eq!(lock(&manager.sessions).len(), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unloaded_mail_leaves_loads_of_other_sessions_running() {
    let root = std::env::temp_dir().join(format!("ev-peers-other-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let manager = Manager::open(config(&root, Arc::new(Router::default()))).unwrap();
    let (recipient, other) = (new_id(), new_id());
    for id in [&recipient, &other] {
        drop(
            manager
                .create(
                    id,
                    root.to_str().unwrap(),
                    vec![],
                    Settings {
                        provider: "test".into(),
                        model: "other".into(),
                        permissions: "full-access".into(),
                        ..Settings::default()
                    },
                    None,
                )
                .unwrap(),
        );
    }
    assert_eq!(manager.unload_idle(Duration::ZERO).len(), 2);
    let (folded, held) = (flume::bounded(1), flume::bounded::<()>(0));
    let paused = recipient.clone();
    *lock(&manager.dormancy.hook) = Some(Arc::new(move |id, step| {
        if id == paused && step == "mail folded" {
            folded.0.send(()).unwrap();
            let _ = held.1.recv();
        }
    }));
    thread::scope(|scope| {
        let sender = scope.spawn(|| manager.receive_mail(&mail(&new_id(), "k", &recipient, "x")));
        folded.1.recv().unwrap();
        // the mail holds its recipient's journal; another session loads.
        let (loaded_tx, loaded_rx) = flume::bounded(1);
        let (manager, other) = (&manager, &other);
        scope.spawn(move || loaded_tx.send(manager.get(other).map(drop)).unwrap());
        let loaded = loaded_rx.recv_timeout(Duration::from_secs(5));
        drop(held.0);
        assert!(matches!(loaded, Ok(Ok(()))), "{loaded:?}");
        assert!(!sender.join().unwrap().unwrap().duplicate);
    });
    *lock(&manager.dormancy.hook) = None;
    let session = manager.get(&recipient).unwrap();
    assert_eq!(kinds(&session, "mail").len(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unloaded_mail_whose_journal_a_fence_removed_is_not_found() {
    let root = std::env::temp_dir().join(format!("ev-peers-removed-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let manager = Manager::open(config(&root, Arc::new(Router::default()))).unwrap();
    let id = new_id();
    // an empty journal, which the next load removes.
    fs::write(manager.path(&id), "").unwrap();
    let (reserved, held) = (flume::bounded(1), flume::bounded::<()>(0));
    let paused = id.clone();
    *lock(&manager.dormancy.hook) = Some(Arc::new(move |id, step| {
        if id == paused && step == "mail reserved" {
            reserved.0.send(()).unwrap();
            let _ = held.1.recv();
        }
    }));
    thread::scope(|scope| {
        let sender = scope.spawn(|| manager.receive_mail(&mail(&new_id(), "k", &id, "x")));
        reserved.1.recv().unwrap();
        // a fence that loads `id` finds the journal empty and removes it.
        {
            let _operation = manager.operation();
            let loaded = manager.load_locked(&id).map(drop);
            assert_eq!(loaded.unwrap_err().code, ErrorCode::NotFound);
        }
        assert!(!manager.path(&id).exists());
        drop(held.0);
        let error = sender.join().unwrap().unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound, "{error}");
    });
    *lock(&manager.dormancy.hook) = None;
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
