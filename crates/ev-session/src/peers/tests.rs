mod stops;
mod subagents;

use super::*;
use crate::tests::Script;
use crate::{Config, Decision, Input, Parent, RuntimeFactory, Settings, new_id};
use ev_protocol::model::{Message, ToolCall};
use ev_provider::{Error, Provider};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};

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
        Self::with(|_| {})
    }
    /// A fixture whose config `edit` changed first.
    fn with(edit: impl FnOnce(&mut Config)) -> Self {
        let root = std::env::temp_dir().join(format!("ev-peers-test-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let router = Arc::new(Router::default());
        let mut config = config(&root, router.clone());
        edit(&mut config);
        let manager = Manager::open(config).unwrap();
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
fn session_update_rechecks_both_fields_after_controller_confirmation() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.session("update", &id, None);
    let edit = |title: &str| {
        session
            .set_meta(
                "client",
                ev_protocol::MetaChange {
                    title: Some(title.into()),
                    ..Default::default()
                },
            )
            .unwrap();
    };
    edit("A");
    let script = fixture.script("update");
    script.reply(call(
        "save",
        "session_update",
        json!({"summary":"decision"}),
    ));
    session
        .submit("client", input("save our decision"))
        .unwrap();
    idle_after_turns(&session, 1);
    let saved = result_of(&session, "save");
    assert_eq!(saved["failed"], false, "{saved}");
    assert_eq!(kinds(&session, "approval"), [] as [Value; 0]);
    let changes = kinds(&session, "meta");
    assert_eq!(changes.last().unwrap()["meta"]["description"], "decision");
    assert_eq!(changes.last().unwrap()["meta"]["client"], id);

    script.reply(call(
        "rename",
        "session_update",
        json!({"title":"new","summary":"new text"}),
    ));
    session
        .submit("client", input("rename and revise"))
        .unwrap();
    wait(|| text(&session.info(), "status") == "approval");
    let approval = session.info()["approval"].clone();
    assert_eq!(approval["required"], true);
    assert!(text(&approval, "effect").contains("new text"));
    edit("B");
    edit("A");
    decide(&session, true);
    idle_after_turns(&session, 2);
    let refused = result_of(&session, "rename");
    assert_eq!(refused["failed"], true, "{refused}");
    assert!(text(&refused, "text").contains("changed"), "{refused}");
    assert_eq!(kinds(&session, "meta").len(), changes.len() + 2);

    script.reply(call(
        "approved",
        "session_update",
        json!({"title":"new","summary":"new text"}),
    ));
    session.submit("client", input("try again")).unwrap();
    decide(&session, true);
    idle_after_turns(&session, 3);
    assert_eq!(result_of(&session, "approved")["failed"], false);
    let info = session.info();
    assert_eq!(info["meta"]["title"]["text"], "new");
    assert_eq!(info["meta"]["description"]["text"], "new text");
    assert_eq!(
        info["meta"]["title_revision"],
        info["meta"]["description_revision"]
    );
}

#[test]
fn session_update_ignores_unrelated_edits_and_replays_the_original_write() {
    use std::sync::atomic::Ordering;

    let fixture = Fixture::new();
    let session = fixture.session("update", &new_id(), None);
    let script = fixture.script("update");
    script.reply(call(
        "first",
        "session_update",
        json!({"title":"agent title"}),
    ));
    script.reply(call(
        "next",
        "session_update",
        json!({"title":"next title"}),
    ));
    session
        .submit("client", input("set a title twice"))
        .unwrap();
    idle_after_turns(&session, 1);
    assert_eq!(result_of(&session, "first")["failed"], false);
    assert_eq!(result_of(&session, "next")["failed"], false);
    assert_eq!(kinds(&session, "approval"), [] as [Value; 0]);

    script.release.store(false, Ordering::Release);
    let requests = script.requests().len();
    let save = call("save", "session_update", json!({"summary":"decision"}));
    script.reply(save.clone());
    session.submit("client", input("save the summary")).unwrap();
    wait(|| script.requests().len() > requests);
    session
        .set_meta(
            "client",
            ev_protocol::MetaChange {
                title: Some("human title".into()),
                ..Default::default()
            },
        )
        .unwrap();
    script.release.store(true, Ordering::Release);
    idle_after_turns(&session, 2);
    let original = result_of(&session, "save");
    assert_eq!(original["failed"], false, "{original}");

    session
        .set_meta(
            "client",
            ev_protocol::MetaChange {
                description: Some("newer summary".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let before = kinds(&session, "meta");
    script.reply(save);
    script.reply(call(
        "unchanged",
        "session_update",
        json!({"title":"human title","summary":"newer summary"}),
    ));
    session
        .submit("client", input("replay and check unchanged"))
        .unwrap();
    idle_after_turns(&session, 3);
    let replies: Vec<_> = kinds(&session, "message")
        .into_iter()
        .filter(|e| e["message"]["tool_call_id"] == "save")
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[1]["message"], original);
    assert_eq!(result_of(&session, "unchanged")["failed"], false);
    assert_eq!(kinds(&session, "meta"), before);
    assert_eq!(kinds(&session, "approval"), [] as [Value; 0]);

    let session = reopen_with_large_history(&fixture, session);
    script.reply(call(
        "mixed",
        "session_update",
        json!({"title":"human title","summary":"final summary"}),
    ));
    script.reply(call(
        "unchanged",
        "session_update",
        json!({"title":"human title","summary":"newer summary"}),
    ));
    session
        .submit("client", input("edit the summary, retry the old no-op"))
        .unwrap();
    idle_after_turns(&session, 4);
    let after = kinds(&session, "meta");
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(
        after.last().unwrap()["meta"]["description"],
        "final summary"
    );
    assert!(after.last().unwrap()["meta"].get("title").is_none());
    let results: Vec<_> = kinds(&session, "message")
        .into_iter()
        .filter(|e| e["message"]["tool_call_id"] == "unchanged")
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["message"], results[1]["message"]);
}

fn reopen_with_large_history(fixture: &Fixture, session: Arc<Session>) -> Arc<Session> {
    let filler = json!({"padding":"x".repeat(4096)});
    let batch = (0..256)
        .map(|_| ("test.future", "fixture", filler.clone()))
        .collect();
    session
        .append_group(&mut lock(&session.inner), batch, AppendClass::Normal)
        .unwrap();
    let id = session.id();
    drop(session);
    wait(|| fixture.manager.unload_idle(Duration::ZERO).contains(&id));
    fixture.manager.get(&id).unwrap()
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
    script.release.store(false, Ordering::Release);
    recipient.submit("client", input("work")).unwrap();
    wait(|| !script.requests().is_empty());
    let message = mail(&new_id(), "k", &id_of(&recipient), "status update");
    fixture.manager.receive_mail(&message).unwrap();
    script.release.store(true, Ordering::Release);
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
    script.release.store(false, Ordering::Release);
    recipient.submit("client", input("work")).unwrap();
    wait(|| !script.requests().is_empty());
    let message = mail(&new_id(), "k", &id_of(&recipient), "late update");
    fixture.manager.receive_mail(&message).unwrap();
    script.release.store(true, Ordering::Release);
    idle_after_turns(&recipient, 1);
    assert_eq!(kinds(&recipient, "turn.start").len(), 1);
    assert_eq!(script.requests().len(), 2);
}

#[test]
fn mail_alone_cannot_extend_a_turn_without_bound() {
    let fixture = Fixture::new();
    let recipient = fixture.session("bounded", &new_id(), None);
    let script = fixture.script("bounded");
    script.release.store(false, Ordering::Release);
    recipient.submit("client", input("work")).unwrap();
    wait(|| !script.requests().is_empty());
    for key in 0..25 {
        let message = mail(&new_id(), &format!("k{key}"), &id_of(&recipient), "ping");
        fixture.manager.receive_mail(&message).unwrap();
    }
    script.release.store(true, Ordering::Release);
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
fn an_interrupt_at_a_required_approval_does_not_read_as_a_decline() {
    let fixture = Fixture::new();
    fixture.ask_policy();
    let parent = fixture.session("parent", &new_id(), None);
    let unrelated = fixture.session("unrelated", &new_id(), None);
    unrelated.submit("client", input("private plan")).unwrap();
    idle_after_turns(&unrelated, 1);
    fixture.script("parent").reply(call(
        "outside",
        "session_read",
        json!({"session":id_of(&unrelated)}),
    ));
    parent.submit("client", input("inspect")).unwrap();
    wait(|| text(&parent.info(), "status") == "approval");
    parent.interrupt("client", "").unwrap();
    idle_after_turns(&parent, 1);
    let outside = result_of(&parent, "outside");
    assert_eq!(outside["failed"], true);
    let message = text(&outside, "text");
    assert!(message.contains("before a decision"), "{message}");
    assert!(!message.contains("did not approve"), "{message}");
    assert!(!message.contains("private plan"), "{message}");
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
        json!({"section":"tools","limit":MAX_PAGE}),
    ));
    session.submit("client", input("who am i")).unwrap();
    idle_after_turns(&session, 1);
    let identity: Value = serde_json::from_str(text(&result_of(&session, "self"), "text")).unwrap();
    assert_eq!(identity["session"]["session"], id_of(&session));
    assert!(identity["max_active_children"].is_null());
    assert_eq!(identity["subagent_tree"]["limit"], 50);
    assert_eq!(identity["subagent_tree"]["active_reservations"], 0);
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
    let page = context["tools"].as_array().unwrap();
    let offered = identity["tools"].as_array().unwrap();
    assert_eq!(page.len(), MAX_PAGE.min(offered.len()));
    assert!(page.iter().all(|tool| offered.contains(&tool["name"])));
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
fn identity_names_the_volume_copies_this_session_owns() {
    let fixture = Fixture::new();
    let session = fixture.session("self", &new_id(), None);
    {
        let mut owner = lock(&session.inner);
        owner.state.session["volume"] = json!({"handle":"h","request_hash":"r","inputs":[
            {"name":"ev","repository":"https://github.com/cirocosta/ev",
             "branch":"main","commit":"1c191bf8"},
        ]});
    }
    let result = native(&session, "session_self", json!({}));
    assert!(!result.failed, "{}", result.text);
    let identity: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(identity["volume"]["handle"], "h");
    assert_eq!(identity["volume"]["inputs"][0]["name"], "ev");
    // a session without a volume has nothing to name.
    {
        let mut owner = lock(&session.inner);
        owner
            .state
            .session
            .as_object_mut()
            .unwrap()
            .remove("volume");
    }
    let result = native(&session, "session_self", json!({}));
    let identity: Value = serde_json::from_str(&result.text).unwrap();
    assert!(identity["volume"].is_null());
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
fn an_input_names_who_wrote_it_and_an_unmarked_one_is_a_persons() {
    let input = |from: &str| {
        let mut message = json!({"role":"user","text":"work","input":"i"});
        if !from.is_empty() {
            message["from"] = json!(from);
        }
        message
    };
    // journals older than the field mark nothing.
    assert_eq!(origin(&input("")), "human");
    for (from, expected) in [
        ("parent", "parent"),
        ("plan", "plan"),
        ("voice", "voice"),
        ("notification", "notification"),
        ("goal", "goal"),
        ("later", "generated"),
    ] {
        assert_eq!(origin(&input(from)), expected, "{from}");
    }
}

#[test]
fn a_childs_task_and_the_fact_its_turn_writes_are_not_a_persons() {
    let fixture = Fixture::with(|config| {
        let store = config.directory.with_file_name("memory");
        config.memory = Some(Arc::new(
            ev_store::memory::Store::open(store, "here").unwrap(),
        ));
    });
    let parent = fixture.session("reader", &new_id(), None);
    let child_id = subagents::child_of(&parent, "child");
    fixture.script("child").reply(call(
        "note",
        "memory",
        json!({"action":"add","text":"the bench needs quiet"}),
    ));
    fixture.script("child").reply(Message {
        role: "assistant".into(),
        text: "noted".into(),
        ..Message::default()
    });
    fixture
        .script("reader")
        .reply(subagents::spawn(&fixture.root, &[("child", "")]));
    parent.submit("client", input("delegate")).unwrap();
    wait(|| fixture.manager.get(&child_id).is_ok());
    let child = fixture.manager.get(&child_id).unwrap();
    idle_after_turns(&child, 1);
    let events = child.events();
    let fact = &kinds(&child, "memory")[0]["memory"];
    assert_eq!(text(fact, "text"), "the bench needs quiet");
    // the tool wrote it in the child's turn, for no client.
    assert_eq!(text(&fact["by"], "client"), "");
    assert_eq!(text(&fact["by"], "session"), child_id);
    let turn = text(&fact["by"], "turn");
    let task = events
        .iter()
        .skip_while(|e| text(&e["turn_start"], "id") != turn)
        .find(|e| !text(&e["message"], "input").is_empty())
        .unwrap();
    assert_eq!(text(&task["message"], "text"), "work");
    assert_eq!(origin(&task["message"]), "parent");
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
    let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let stored = session.put_blob(gif).unwrap();
    let mut other_gif = gif.to_vec();
    other_gif[16] = 0x80;
    let other = session.put_blob(&other_gif).unwrap();
    let mut request = input("second request");
    request.attachments = serde_json::from_value(json!([{
        "ref":other["ref"],"name":"second.gif"
    }, {
        "ref":stored["ref"],"name":"clipboard.png","mime":"image/png","size":0
    }]))
    .unwrap();
    session.submit("client", request).unwrap();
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
    assert_eq!(second["attachments"], 2);
    assert_eq!(
        second["attachment_descriptors"],
        json!([{
            "ref":other["ref"],"name":"second.gif","mime":"image/gif","size":other_gif.len()
        }, {
            "ref":stored["ref"],"name":"clipboard.png","mime":"image/gif","size":gif.len()
        }])
    );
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
struct Machines(
    Mutex<HashMap<String, Manager>>,
    AtomicBool,
    Mutex<Vec<String>>,
    /// Set for servers that cannot take a stop request.
    AtomicBool,
    /// Set to cancel the caller's turn while a stop request fails, as a
    /// reply lost to the parent's interrupt does.
    AtomicBool,
    /// How many interrupts were tried.
    std::sync::atomic::AtomicUsize,
    /// A gate between creating a delegated child and submitting its task.
    Mutex<Option<std::sync::mpsc::Receiver<()>>>,
);
impl Machines {
    /// The delegated task of the child `handle` names, folded from its
    /// journal as a parent folds it.
    fn task(&self, handle: &crate::RemoteHandle) -> Result<crate::delegation::task::Task> {
        let events = self.manager(&handle.machine)?.raw_events(&handle.session)?;
        let lines = events
            .iter()
            .map(|event| crate::journal::encode(event).unwrap())
            .collect::<Vec<_>>();
        let mut task = crate::delegation::task::Task::new(crate::delegation::derive(&format!(
            "{}/task",
            handle.session
        )));
        task.observe(&lines);
        Ok(task)
    }
    fn manager(&self, machine: &str) -> Result<Manager> {
        lock(&self.0)
            .get(machine)
            .cloned()
            .ok_or_else(|| SessionError::unavailable(format!("no machine {machine}")))
    }
}
impl crate::RemoteChildren for Machines {
    fn coordinate(
        &self,
        machine: &str,
        session: &str,
        request: &ev_protocol::coordination::CoordinationRequest,
        _: Duration,
        cancel: &AtomicBool,
    ) -> Result<ev_protocol::coordination::CoordinationResponse> {
        self.manager(machine)?
            .coordinate(session, request.clone(), cancel)
    }
    fn models(&self, _: &str, _: &AtomicBool) -> Result<Value> {
        Err(SessionError::unavailable("unused"))
    }
    fn launch(
        &self,
        machine: &str,
        description: Value,
        input: Input,
        cancel: &AtomicBool,
    ) -> Result<crate::RemoteHandle> {
        let parent: Parent = serde_json::from_value(description["parent"].clone()).unwrap();
        // a parent that loads again launches again; as the transport does,
        // the child and the task it accepted are kept.
        if self
            .manager(machine)?
            .path(text(&description, "id"))
            .exists()
        {
            return Ok(crate::RemoteHandle {
                machine: machine.into(),
                session: text(&description, "id").into(),
                client: "parent".into(),
            });
        }
        let parent_session = self.manager(&parent.machine)?.get(&parent.session)?;
        let budget = parent_session.reconciled_subagent_budget(cancel)?;
        assert!(
            budget
                .reservations
                .iter()
                .any(|slot| slot.child.session == text(&description, "id")
                    && matches!(slot.decision.as_str(), "admitted" | "imported")),
            "remote launch preceded reservation"
        );
        lock(&self.2).push(text(&description, "id").into());
        let session = self.manager(machine)?.create(
            text(&description, "id"),
            text(&description, "cwd"),
            vec![],
            Settings {
                provider: text(&description, "provider").into(),
                model: text(&description, "model").into(),
                permissions: text(&description, "permissions").into(),
                ..Default::default()
            },
            Some(parent),
        )?;
        let gate = lock(&self.6).take();
        if let Some(gate) = gate {
            gate.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        let lose_reply = self.1.swap(false, Ordering::AcqRel);
        session.submit("parent", input)?;
        if lose_reply {
            return Err(SessionError::unavailable("lost successful launch response"));
        }
        Ok(crate::RemoteHandle {
            machine: machine.into(),
            session: text(&description, "id").into(),
            client: "parent".into(),
        })
    }
    fn observe(&self, handle: &crate::RemoteHandle, _: &AtomicBool) -> Result<Value> {
        let task = self.task(handle)?;
        Ok(match task.outcome {
            Some(outcome) => json!({"ended":{"status":outcome.status},"text":outcome.text}),
            None => json!({"turn":"pending"}),
        })
    }
    fn observe_stopped(
        &self,
        handle: &crate::RemoteHandle,
        _parent: &Value,
        _input: &Input,
        finish_stop: bool,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let snapshot = self.observe(handle, cancel)?;
        if finish_stop && snapshot["turn"].is_string() {
            self.stop(handle, cancel)?;
        }
        Ok(snapshot)
    }
    fn interrupt_fixture(
        &self,
        handle: &crate::RemoteHandle,
        cancel: &AtomicBool,
        fence: &crate::remote_children::ObservationFence<'_>,
    ) -> Result<bool> {
        if !self.observe(handle, cancel)?["turn"].is_string() {
            return Ok(false);
        }
        let mut claimed = false;
        fence(&mut || claimed = true);
        if claimed {
            self.stop(handle, cancel)?;
        }
        Ok(claimed)
    }
    fn report(&self, handle: &crate::RemoteHandle, _: &AtomicBool) -> Result<Option<String>> {
        self.manager(&handle.machine)?.task_report(&handle.session)
    }
    fn decide(&self, _: &crate::RemoteHandle, _: Decision, _: &AtomicBool) -> Result<()> {
        Err(SessionError::unavailable("unused"))
    }
    fn request_stop(&self, handle: &crate::RemoteHandle, cancel: &AtomicBool) -> Result<bool> {
        if self.3.load(Ordering::Acquire) {
            return Err(SessionError::unavailable(
                "this server takes no stop request",
            ));
        }
        if self.4.load(Ordering::Acquire) {
            cancel.store(true, Ordering::Release);
            return Err(SessionError::unavailable("the reply was lost to a cancel"));
        }
        let session = self.manager(&handle.machine)?.get(&handle.session)?;
        let Some(turn) = lock(&session.inner).state.turn.clone() else {
            return Ok(false);
        };
        session.submit(
            "parent",
            crate::delegation::stop_request(&handle.session, &turn),
        )?;
        Ok(true)
    }
    fn stop(&self, handle: &crate::RemoteHandle, cancel: &AtomicBool) -> Result<()> {
        // as the transport does: nothing is sent under a set flag.
        if cancel.load(Ordering::Acquire) {
            return Err(SessionError::unavailable(
                "remote child operation cancelled",
            ));
        }
        self.5.fetch_add(1, Ordering::AcqRel);
        // as the transport does: only the task's turn, named, so that a turn
        // that ended meanwhile refuses it.
        let task = self.task(handle)?;
        if task.outcome.is_some() {
            return Ok(());
        }
        let Some(turn) = task.turn else {
            return Err(SessionError::unavailable(
                "the remote task has no confirmed turn yet",
            ));
        };
        let session = self.manager(&handle.machine)?.get(&handle.session)?;
        match session.interrupt("parent", &turn) {
            Err(error) if error.code == ErrorCode::Conflict => Ok(()),
            interrupted => interrupted,
        }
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
            identity: coordination_identity(&AuthoritativeState::default()),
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

fn delegate(parent: &Arc<Session>, call: &str, args: Value) -> ev_tools::ToolResult {
    parent.subagent(
        &ToolCall {
            id: call.into(),
            name: "subagent".into(),
            arguments: args,
        },
        &AtomicBool::new(false),
    )
}
fn delegation_terminal(parent: &Session, child: &str) -> bool {
    lock(&parent.inner)
        .state
        .view
        .delegations()
        .iter()
        .any(|d| d.child == child && d.terminal())
}

#[test]
fn native_parent_child_grandchild_ownership_and_child_fork_delegation() {
    let fixture = Fixture::new();
    let root = fixture.session("root", &new_id(), None);
    fixture.script("root").reply(call(
        "child",
        "subagent",
        json!({"task":"child task","provider":"test","model":"child"}),
    ));
    fixture.script("child").reply(call(
        "grand",
        "subagent",
        json!({"task":"grand task","provider":"test","model":"grand"}),
    ));
    root.submit("client", input("delegate nested work"))
        .unwrap();
    let child_id = ev_protocol::child_id(&id_of(&root), "child");
    let grand_id = ev_protocol::child_id(&child_id, "grand");
    wait(|| fixture.manager.path(&grand_id).exists());
    let child = fixture.manager.get(&child_id).unwrap();
    let grand = fixture.manager.get(&grand_id).unwrap();
    wait(|| delegation_terminal(&root, &child_id) && delegation_terminal(&child, &grand_id));
    assert_eq!(grand.info()["parent"]["session"], child_id);
    assert_eq!(child.info()["parent"]["session"], id_of(&root));
    assert!(
        delegate(
            &root,
            "not-owned",
            json!({"session":grand_id,"action":"stop"})
        )
        .failed
    );
    assert!(!delegate(&child, "own-result", json!({"session":grand_id})).failed);
    for model in ["child", "grand"] {
        for request in fixture.script(model).requests() {
            assert!(request.tools.iter().any(|t| t.name == "subagent"));
            assert!(!request.tools.iter().any(|t| t.name == "ask"));
        }
    }
    let boundary = child
        .events()
        .iter()
        .find(|event| text(event, "type") == "message")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let fork = fixture
        .manager
        .fork(&child_id, &new_id(), boundary)
        .unwrap();
    assert!(fork.info()["parent"].is_null());
    let before = fork.subagent_budget_snapshot().unwrap();
    assert_eq!(before.limit, 50);
    assert!(before.reservations.is_empty());
    let launched = delegate(
        &fork,
        "fork-child",
        json!({"task":"independent fork work","provider":"test","model":"grand"}),
    );
    assert!(!launched.failed, "{}", launched.text);
    let fork_child = ev_protocol::child_id(&id_of(&fork), "fork-child");
    wait(|| delegation_terminal(&fork, &fork_child));
    assert!(
        fork.subagent_budget_snapshot()
            .unwrap()
            .reservations
            .contains_key(&fork_child)
    );
    assert!(
        !root
            .subagent_budget_snapshot()
            .unwrap()
            .reservations
            .contains_key(&fork_child)
    );
}

#[test]
fn whitespace_only_subagent_task_is_rejected_before_intent() {
    let fixture = Fixture::new();
    let root = fixture.session("root", &new_id(), None);
    for task in [" ", "\t\r\n", "\u{2003}"] {
        let before = root.events();
        let result = delegate(&root, "blank", json!({"task":task}));
        assert!(result.failed, "{}", result.text);
        assert_eq!(root.events(), before);
        assert!(
            !fixture
                .manager
                .path(&ev_protocol::child_id(&id_of(&root), "blank"))
                .exists()
        );
    }
}

#[test]
fn runtime_shared_budget_validation_lowering_and_above_fifty() {
    let fixture = Fixture::new();
    let root = fixture.session("root", &new_id(), None);
    assert_eq!(root.subagent_budget_snapshot().unwrap().limit, 50);
    for value in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!("51"),
        json!(null),
        json!(true),
        json!(4_294_967_296_u64),
    ] {
        let before = root.events().len();
        assert!(
            delegate(
                &root,
                "invalid",
                json!({"task":"no launch","max_active_subagents":value})
            )
            .failed
        );
        assert_eq!(root.events().len(), before);
    }
    assert!(
        delegate(
            &root,
            "without-task",
            json!({"action":"models","max_active_subagents":90})
        )
        .failed
    );
    fixture
        .script("hold")
        .release
        .store(false, Ordering::Release);
    for call in ["left", "right"] {
        assert!(
            !delegate(
                &root,
                call,
                json!({"task":"held task","provider":"test","model":"hold"})
            )
            .failed
        );
    }
    let left_id = ev_protocol::child_id(&id_of(&root), "left");
    wait(|| {
        fixture.manager.path(&left_id).exists()
            && root.subagent_budget_snapshot().unwrap().active() == 2
    });
    let left = fixture.manager.get(&left_id).unwrap();
    let nested = ev_protocol::child_id(&left_id, "nested");
    assert!(!delegate(&left, "nested", json!({"task":"nested held task","provider":"test","model":"hold","max_active_subagents":90})).failed);
    wait(|| root.subagent_budget_snapshot().unwrap().active() == 3);
    assert_eq!(root.subagent_budget_snapshot().unwrap().limit, 90);
    let refused = ev_protocol::child_id(&left_id, "lower");
    assert!(!delegate(&left, "lower", json!({"task":"must not launch","provider":"test","model":"hold","max_active_subagents":2})).failed);
    wait(|| delegation_terminal(&left, &refused));
    let budget = root.subagent_budget_snapshot().unwrap();
    assert_eq!(budget.limit, 2);
    assert_eq!(budget.active(), 3);
    assert_eq!(budget.reservations[&refused].decision, "refused");
    assert!(!fixture.manager.path(&refused).exists());
    let nested_child = fixture.manager.get(&nested).unwrap();
    assert!(
        !lock(&nested_child.inner)
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Acquire))
    );
    fixture
        .script("hold")
        .release
        .store(true, Ordering::Release);
    wait(|| delegation_terminal(&root, &left_id) && delegation_terminal(&left, &nested));
}

#[test]
fn nested_peer_authorization_is_passive_exact_and_does_not_cache_missing_members() {
    let fixture = Fixture::new();
    fixture.policy(&json!({"read_outside_tree":"deny","send_outside_tree":"deny"}));
    let root = fixture.session("sender", &new_id(), None);
    let child = fixture.child(&root, "child", "child");
    let grand = fixture.child(&child, "grand", "grand");
    // historical fixtures need retained nested membership, as new launches
    // record at the shared root before creating their target.
    let child_slot = root
        .reserve_subagent_intent(
            PeerAddress {
                session: id_of(&child),
                machine: String::new(),
            },
            "child",
            &AtomicBool::new(false),
        )
        .unwrap()
        .unwrap();
    assert!(matches!(
        child_slot.decision.as_str(),
        "admitted" | "imported"
    ));
    child
        .reserve_subagent_intent(
            PeerAddress {
                session: id_of(&grand),
                machine: String::new(),
            },
            "grand",
            &AtomicBool::new(false),
        )
        .unwrap()
        .unwrap();
    let events = grand.events();
    let read = native(
        &grand,
        "session_read",
        json!({"session":id_of(&root),"limit":1}),
    );
    assert!(!read.failed, "{}", read.text);
    let sent = send_in_turn(
        &fixture,
        &root,
        json!({"recipients":[{"session":id_of(&grand)}],"key":"nested","text":"passive mail"}),
    );
    assert!(!sent.failed, "{}", sent.text);
    assert_eq!(grand.events().len(), events.len() + 1);
    assert_eq!(kinds(&grand, "turn.start"), [] as [Value; 0]);
    let other = fixture.session("outside", &new_id(), None);
    assert!(native(&grand, "session_read", json!({"session":id_of(&other)})).failed);
    let missing_id = ev_protocol::child_id(&id_of(&child), "missing");
    let missing_intent = json!({"action":"start","child":missing_id,"call":"missing","task":"task","permissions":"full-access","status":"starting","tree_budget":true});
    {
        let mut owner = lock(&child.inner);
        child
            .append(
                &mut owner,
                "delegation",
                "delegation",
                missing_intent,
                AppendClass::Normal,
            )
            .unwrap();
    }
    child
        .reserve_subagent_intent(
            PeerAddress {
                session: missing_id.clone(),
                machine: String::new(),
            },
            "missing",
            &AtomicBool::new(false),
        )
        .unwrap()
        .unwrap();
    let tree = grand.tree(&AtomicBool::new(false));
    assert!(!tree.verified);
    assert!(tree.note.contains(&missing_id));
    assert!(!tree.contains(&PeerAddress {
        session: missing_id.clone(),
        machine: String::new()
    }));
    let missing = fixture.session(
        "missing",
        &missing_id,
        Some(Parent {
            session: id_of(&child),
            call: "missing".into(),
            machine: String::new(),
        }),
    );
    assert!(grand.tree(&AtomicBool::new(false)).contains(&PeerAddress {
        session: id_of(&missing),
        machine: String::new()
    }));
    assert_eq!(kinds(&missing, "turn.start"), [] as [Value; 0]);
}

#[test]
fn an_unresolved_remote_target_finishes_without_reserving_capacity() {
    let fixture = Fixture::with(|config| {
        config.machine = Some(Arc::new(|| "near".into()));
        config.remote_children = Some(Arc::new(crate::RemotePool::new(
            Arc::new(|name| Err(SessionError::unavailable(format!("no machine {name}")))),
            Arc::new(|_| Ok(json!([]))),
        )));
    });
    let parent = fixture.session("root", &new_id(), None);
    let child = ev_protocol::child_id(&id_of(&parent), "missing");
    let made = delegate(
        &parent,
        "missing",
        json!({"task":"try work","machine":"absent"}),
    );
    assert!(!made.failed, "{}", made.text);
    wait(|| {
        lock(&parent.inner)
            .state
            .view
            .delegations()
            .iter()
            .any(|d| d.child == child && d.status != ev_protocol::DELEGATION_STARTING)
    });
    {
        let owner = lock(&parent.inner);
        let delegation = &owner.state.view.delegations()[0];
        assert_eq!(delegation.status, ev_protocol::TURN_FAILED);
        assert!(delegation.text.contains("no machine absent"));
        assert!(owner.state.view.subagent_budget.reservations.is_empty());
    }
    fixture
        .manager
        .archive(&id_of(&parent), "client", true, false)
        .unwrap();
}

#[test]
fn stopping_while_resolving_prevents_admission_and_survives_restart() {
    for immediate in [false, true] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (enter, entered) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let released = Mutex::new(released);
        let remote = Arc::new(crate::RemotePool::new(
            Arc::new(move |_| {
                enter.send(()).unwrap();
                lock(&released)
                    .recv_timeout(Duration::from_secs(5))
                    .map_err(|error| SessionError::unavailable(error.to_string()))?;
                Ok(ev_client::Client::from_url(&url, "fixture").unwrap())
            }),
            Arc::new(|_| Ok(json!([]))),
        ));
        let attach = |config: &mut Config| {
            config.machine = Some(Arc::new(|| "near".into()));
            config.remote_children = Some(remote.clone());
        };
        let fixture = Fixture::with(attach);
        let id = new_id();
        let parent = fixture.session("root", &id, None);
        let child = ev_protocol::child_id(&id, "pending");
        let launched = delegate(&parent, "pending", json!({"task":"wait","machine":"far"}));
        assert!(!launched.failed, "{}", launched.text);
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        fixture.manager.shutdown().unwrap();
        drop(parent);
        release.send(()).unwrap();
        let reopen = || {
            let mut restarted = config(&fixture.root, fixture.router.clone());
            attach(&mut restarted);
            Manager::open(restarted).unwrap()
        };
        let resumed = reopen();
        let parent = resumed.get(&id).unwrap();
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            lock(&parent.inner).state.view.delegations()[0].remote_launch,
            Some(ev_protocol::RemoteLaunch::Pending)
        );
        let admission = parent.reserve_subagent_intent(
            PeerAddress {
                session: child.clone(),
                machine: "far".into(),
            },
            "pending",
            &AtomicBool::new(false),
        );
        assert_eq!(admission.unwrap_err().code, ErrorCode::Conflict);
        assert!(
            lock(&parent.inner)
                .state
                .view
                .subagent_budget
                .reservations
                .is_empty()
        );
        let result = parent
            .stop_child(&child, immediate, &AtomicBool::new(false), &Instant::now)
            .unwrap();
        assert!(result.text.contains("cancelled before remote admission"));
        assert!(delegation_terminal(&parent, &child));
        release.send(()).unwrap();

        resumed.shutdown().unwrap();
        drop(parent);
        let reopened = reopen();
        let parent = reopened.get(&id).unwrap();
        assert!(delegation_terminal(&parent, &child));
        assert!(
            lock(&parent.inner)
                .state
                .view
                .subagent_budget
                .reservations
                .is_empty()
        );
        reopened.archive(&id, "client", true, false).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert!(
            entered.try_recv().is_err(),
            "the terminal child was resolved again"
        );
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "two servers exercise nested launch, lost reply, and released recovery in one lifecycle"
)]
fn remote_follower_reserves_before_launch_and_lost_reply_retries_released_work_without_launch() {
    let directory = std::env::temp_dir().join(format!("ev-remote-follower-{}", new_id()));
    fs::create_dir(&directory).unwrap();
    let router = Arc::new(Router::default());
    let machines = Arc::new(Machines::default());
    let open = |name: &'static str| {
        let root = directory.join(name);
        fs::create_dir(&root).unwrap();
        let mut config = config(&root, router.clone());
        config.machine = Some(Arc::new(move || name.into()));
        config.remote_children = Some(machines.clone());
        let manager = Manager::open(config).unwrap();
        lock(&machines.0).insert(name.into(), manager.clone());
        manager
    };
    let near = open("near");
    let far = open("far");
    let root = near
        .create(
            &new_id(),
            directory.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "root".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    lock(&router.0).entry("remote".into()).or_default().reply(call("back", "subagent",
        json!({"task":"nested remote task","machine":"near","cwd":directory,"provider":"test","model":"back"})));
    machines.1.store(true, Ordering::Release);
    assert!(!delegate(&root,"remote",json!({"task":"remote task","machine":"far","cwd":directory,"provider":"test","model":"remote","max_active_subagents":70})).failed);
    let child_id = ev_protocol::child_id(&id_of(&root), "remote");
    // the launch's reply was lost, so the follower tries again in two
    // seconds. the retry must find the work released: the child's task
    // ends well before then, and a reconcile after it releases the slot.
    // without this one, whether an earlier reconcile came after the task
    // ended was a matter of timing.
    wait(|| {
        far.get(&child_id)
            .is_ok_and(|child| child.events().iter().any(|e| e["type"] == "turn.end"))
    });
    root.reconciled_subagent_budget(&AtomicBool::new(false))
        .unwrap();
    wait(|| delegation_terminal(&root, &child_id));
    let child = far.get(&child_id).unwrap();
    let grand_id = ev_protocol::child_id(&child_id, "back");
    wait(|| delegation_terminal(&child, &grand_id));
    assert_eq!(*lock(&machines.2), vec![child_id.clone(), grand_id.clone()]);
    let budget = root
        .reconciled_subagent_budget(&AtomicBool::new(false))
        .unwrap();
    assert_eq!(budget.limit, 70);
    assert_eq!(budget.active, 0);
    assert!(
        budget
            .reservations
            .iter()
            .all(|slot| slot.decision == "released")
    );
    assert_eq!(
        child
            .events()
            .iter()
            .filter(|e| e["type"] == "input")
            .count(),
        1
    );
    for exists in [false, true] {
        let call = if exists {
            "released-unaccepted"
        } else {
            "released-missing"
        };
        let id = ev_protocol::child_id(&id_of(&root), call);
        {
            let mut owner = lock(&root.inner);
            root.append(&mut owner,"delegation","delegation",json!({"action":"start","child":id,"call":call,"machine":"far","source_machine":"near","task":"task","permissions":"full-access","status":"starting","tree_budget":true}),AppendClass::Normal).unwrap();
        }
        if exists {
            far.create(
                &id,
                directory.to_str().unwrap(),
                vec![],
                Settings {
                    permissions: "full-access".into(),
                    ..Default::default()
                },
                Some(Parent {
                    session: id_of(&root),
                    machine: "near".into(),
                    call: call.into(),
                }),
            )
            .unwrap();
        }
        let slot = root
            .reserve_subagent_intent(
                PeerAddress {
                    session: id.clone(),
                    machine: "far".into(),
                },
                call,
                &AtomicBool::new(false),
            )
            .unwrap()
            .unwrap();
        root.release_verified_subagent(&slot).unwrap();
        root.resume_delegations();
        wait(|| delegation_terminal(&root, &id));
        if exists {
            assert_eq!(kinds(&far.get(&id).unwrap(), "input"), [] as [Value; 0]);
        } else {
            assert!(!far.path(&id).exists());
        }
        assert_eq!(lock(&machines.2).len(), 2);
    }
    lock(&machines.0).clear();
    near.shutdown().unwrap();
    far.shutdown().unwrap();
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn released_local_recovery_neither_recreates_missing_child_nor_submits_unaccepted_task() {
    let fixture = Fixture::new();
    for exists in [false, true] {
        let root = fixture.session("root", &new_id(), None);
        let call = "released";
        let id = ev_protocol::child_id(&id_of(&root), call);
        if exists {
            fixture.child(&root, "child", call);
        } else {
            let mut owner = lock(&root.inner);
            root.append(&mut owner,"delegation","delegation",json!({"action":"start","child":id,"call":call,"task":"task","permissions":"full-access","status":"starting","tree_budget":true}),AppendClass::Normal).unwrap();
        }
        let slot = root
            .reserve_subagent_intent(
                PeerAddress {
                    session: id.clone(),
                    machine: String::new(),
                },
                call,
                &AtomicBool::new(false),
            )
            .unwrap()
            .unwrap();
        // seed the already-acknowledged release to isolate follower recovery.
        root.release_verified_subagent(&slot).unwrap();
        root.resume_delegations();
        wait(|| delegation_terminal(&root, &id));
        if exists {
            assert_eq!(
                kinds(&fixture.manager.get(&id).unwrap(), "input"),
                [] as [Value; 0]
            );
        } else {
            assert!(!fixture.manager.path(&id).exists());
        }
    }
}

#[test]
fn lifecycle_fences_nested_work_without_setting_closing_and_shutdown_remains_restartable() {
    let fixture = Fixture::new();
    let root = fixture.session("root", &new_id(), None);
    fixture.script("root").reply(call(
        "child",
        "subagent",
        json!({"task":"child task","provider":"test","model":"child"}),
    ));
    fixture.script("child").reply(call(
        "grand",
        "subagent",
        json!({"task":"grand task","provider":"test","model":"hold"}),
    ));
    fixture
        .script("hold")
        .release
        .store(false, Ordering::Release);
    root.submit("client", input("nested lifecycle")).unwrap();
    let child_id = ev_protocol::child_id(&id_of(&root), "child");
    let grand_id = ev_protocol::child_id(&child_id, "grand");
    wait(|| fixture.manager.path(&grand_id).exists() && delegation_terminal(&root, &child_id));
    let child = fixture.manager.get(&child_id).unwrap();
    assert!(root.close("client").is_err());
    assert!(child.close("parent").is_err());
    assert!(
        fixture
            .manager
            .archive(&id_of(&root), "client", true, false)
            .is_err()
    );
    for session in [&root, &child] {
        let owner = lock(&session.inner);
        assert!(!owner.closing && !owner.stopping && !owner.state.closed);
    }
    let mut config = (*fixture.manager.config).clone();
    config.bugs = None;
    fixture.manager.shutdown().unwrap();
    let restarted = Manager::open(config).unwrap();
    let root = restarted.get(&id_of(&root)).unwrap();
    let status = root
        .reconciled_subagent_budget(&AtomicBool::new(false))
        .unwrap();
    // shutdown interrupts work, but does not close a session or discard ledger ownership.
    assert!(!lock(&root.inner).state.closed);
    assert!(
        status
            .reservations
            .iter()
            .any(|slot| slot.child.session == grand_id)
    );
    fixture
        .script("hold")
        .release
        .store(true, Ordering::Release);
    let child = restarted.get(&child_id).unwrap();
    wait(|| delegation_terminal(&child, &grand_id));
    wait(|| {
        root.reconciled_subagent_budget(&AtomicBool::new(false))
            .is_ok_and(|s| s.active == 0)
    });
    child.close("parent").unwrap();
    root.close("client").unwrap();
    let grand = restarted.get(&grand_id).unwrap();
    grand.close("parent").unwrap();
    restarted.delete(&grand_id).unwrap();
    assert!(!restarted.path(&grand_id).exists());
    restarted.shutdown().unwrap();
}

#[test]
fn closed_legacy_parent_recovery_does_not_submit_an_unaccepted_child_task() {
    let fixture = Fixture::new();
    let root = fixture.session("root", &new_id(), None);
    let child = fixture.child(&root, "child", "legacy");
    root.reserve_subagent_intent(
        PeerAddress {
            session: id_of(&child),
            machine: String::new(),
        },
        "legacy",
        &AtomicBool::new(false),
    )
    .unwrap()
    .unwrap();
    {
        let mut owner = lock(&root.inner);
        root.append(
            &mut owner,
            "close",
            "close",
            json!({}),
            AppendClass::Finalization,
        )
        .unwrap();
    }
    root.resume_delegations();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(kinds(&child, "input"), [] as [Value; 0]);
}
