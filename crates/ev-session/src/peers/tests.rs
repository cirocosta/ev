mod linked_status;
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
        self.session_with_permissions(model, id, parent, "full-access")
    }
    fn session_with_permissions(
        &self,
        model: &str,
        id: &str,
        parent: Option<Parent>,
        permissions: &str,
    ) -> Arc<Session> {
        self.script(model);
        self.manager
            .create(
                id,
                self.root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                Settings {
                    provider: "test".into(),
                    model: model.into(),
                    permissions: permissions.into(),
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

#[test]
#[allow(clippy::too_many_lines)] // approval, concurrent edits, and receipt retry in one scenario
fn delegated_metadata_rechecks_each_target_after_one_controller_approval() {
    let fixture = Fixture::new();
    let assistant = fixture
        .manager
        .assistant("local", "client", vec![], || {
            Ok(Settings {
                provider: "test".into(),
                model: "assistant".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            })
        })
        .unwrap();
    let script = fixture.script("assistant");
    let first = fixture.session("first", &new_id(), None);
    let second = fixture.session("second", &new_id(), None);
    let held = fixture.session("held", &new_id(), None);
    let title = |value: &str| ev_protocol::MetaChange {
        title: Some(value.into()),
        ..Default::default()
    };
    first
        .set_meta("client", title("Original human title"))
        .unwrap();
    let a = first.info();
    let b = second.info();
    let c = held.info();
    let args = json!({"edits":[
        {"session":a["id"],"incarnation":a["incarnation"],"operation_id":new_id(),
         "title":{"revision":a["meta"]["title_revision"],"text":"Stale proposal"},
         "summary":{"revision":0,"through":a["last_seq"],"text":"Must not be saved"}},
        {"session":b["id"],"incarnation":b["incarnation"],"operation_id":new_id(),
         "summary":{"revision":0,"through":b["last_seq"],"text":"Reviewed summary"}},
        {"session":c["id"],"incarnation":c["incarnation"],"operation_id":new_id(),
         "title":{"revision":0,"text":"Do not take control"}}
    ]});
    script.reply(call("batch", "session_update", args.clone()));
    assistant
        .submit("client", input("Review these metadata edits"))
        .unwrap();
    wait(|| text(&assistant.info(), "status") == "approval");
    // Exact approvals cannot overwrite a newer supplied field or bypass a
    // target controller, but an unrelated field change doesn't conflict.
    first
        .set_meta("client", title("Racing human title"))
        .unwrap();
    second.set_meta("client", title("Keep this one")).unwrap();
    held.claim("other client").unwrap();
    let prompt = decide(&assistant, true);
    assert_eq!(prompt["required"], true);
    assert!(text(&prompt, "effect").contains("Reviewed summary"));
    idle_after_turns(&assistant, 1);
    let results = |tool| -> Value {
        let result = result_of(&assistant, tool);
        assert_eq!(result["failed"], false, "{result}");
        serde_json::from_str::<Value>(text(&result, "text")).unwrap()["results"].clone()
    };
    let rows = results("batch");
    assert_eq!(rows[0]["status"], "refused");
    assert_eq!(rows[1]["status"], "applied");
    assert_eq!(rows[2]["status"], "refused");
    let seq = rows[1]["seq"].clone();
    assert_eq!(first.info()["meta"]["title"]["text"], "Racing human title");
    assert!(first.info()["meta"]["description"].is_null());
    let second_info = second.info();
    assert_eq!(second_info["meta"]["title"]["text"], "Keep this one");
    assert_eq!(
        second_info["meta"]["description"]["text"],
        "Reviewed summary"
    );
    assert_eq!(
        second_info["meta"]["summary_delegated"]["summary_through"],
        b["last_seq"]
    );
    assert_eq!(
        second_info["meta"]["summary_delegated"]["assistant_session"],
        assistant.id()
    );
    assert_eq!(held.info()["controller"], "other client");
    assert_eq!(kinds(&second, "turn.start").len(), 0);

    let retry = json!({"edits":[args["edits"][1].clone()]});
    script.reply(call("retry", "session_update", retry.clone()));
    let mut changed = retry;
    changed["edits"][0]["summary"]["text"] = json!("Changed arguments");
    script.reply(call("changed", "session_update", changed));
    assistant
        .submit("client", input("Reconcile the prior edit"))
        .unwrap();
    decide(&assistant, true);
    wait(|| kinds(&assistant, "approval").len() == 3);
    decide(&assistant, true);
    idle_after_turns(&assistant, 2);
    assert_eq!(results("retry")[0]["seq"], seq);
    assert_eq!(results("retry")[0]["duplicate"], true);
    assert_eq!(results("changed")[0]["status"], "refused");
    assert_eq!(kinds(&second, "meta").len(), 2);

    let current = second.info();
    script.reply(call(
        "takeover",
        "session_update",
        json!({"edits":[{
            "session":current["id"],"incarnation":current["incarnation"],"operation_id":new_id(),
            "title":{"revision":current["meta"]["title_revision"],"text":"Must not be applied"}
        }]}),
    ));
    assistant
        .submit("client", input("Review another edit"))
        .unwrap();
    wait(|| text(&assistant.info(), "status") == "approval");
    assistant.claim("another client").unwrap();
    assistant.claim("client").unwrap();
    decide(&assistant, true);
    idle_after_turns(&assistant, 3);
    let rows = results("takeover");
    assert_eq!(rows[0]["status"], "refused");
    assert!(text(&rows[0], "message").contains("controller changed"));
    assert_eq!(kinds(&second, "meta").len(), 2);
}

#[test]
fn native_submit_refuses_a_steer_that_ends_during_approval() {
    let fixture = Fixture::new();
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    let script = fixture.script("target");
    script.release.store(false, Ordering::Release);
    target
        .submit("client", input("original human input"))
        .unwrap();
    wait(|| !script.requests().is_empty());
    let observed = target.info();
    fixture.script("submitter").reply(call(
        "steer",
        "session_submit",
        json!({
            "session":observed["id"],"incarnation":observed["incarnation"],"operation_id":new_id(),
            "mode":"steer","turn":observed["turn"],"text":"this must not start a turn"
        }),
    ));
    assistant
        .submit("client", input("steer the current turn"))
        .unwrap();
    wait(|| text(&assistant.info(), "status") == "approval");
    script.release.store(true, Ordering::Release);
    idle_after_turns(&target, 1);
    decide(&assistant, true);
    idle_after_turns(&assistant, 1);
    assert_eq!(result_of(&assistant, "steer")["failed"], true);
    assert!(text(&result_of(&assistant, "steer"), "text").contains("turn"));
    assert_eq!(kinds(&target, "input").len(), 1);
    assert_eq!(kinds(&target, "turn.start").len(), 1);
}

#[test]
fn native_submit_queues_attributed_text_once() {
    let fixture = Fixture::new();
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    let observed = target.info();
    let arguments = json!({"session":observed["id"],"incarnation":observed["incarnation"],
        "operation_id":new_id(),"mode":"queue","text":"Report remaining work."});
    let propose = |call_id: &str, arguments: Value, turn| {
        fixture
            .script("submitter")
            .reply(call(call_id, "session_submit", arguments));
        assistant
            .submit("client", input("submit the reviewed text"))
            .unwrap();
        let approval = decide(&assistant, true);
        assert_eq!(approval["required"], true);
        idle_after_turns(&assistant, turn);
        result_of(&assistant, call_id)
    };
    let parse = |result: Value| -> Value {
        assert_eq!(result["failed"], false, "{result}");
        serde_json::from_str(text(&result, "text")).unwrap()
    };
    let accepted = parse(propose("queue", arguments.clone(), 1));
    assert_eq!(accepted["status"], "accepted");
    assert_eq!(accepted["duplicate"], false);
    idle_after_turns(&target, 1);
    let retry = parse(propose("retry", arguments.clone(), 2));
    assert_eq!(retry["seq"], accepted["seq"]);
    assert_eq!(retry["input"], accepted["input"]);
    assert_eq!(retry["duplicate"], true);
    let mut changed = arguments;
    changed["text"] = json!("Different text");
    assert_eq!(propose("changed", changed, 3)["failed"], true);
    assert_eq!(kinds(&target, "input").len(), 1);
    assert_eq!(kinds(&target, "turn.start").len(), 1);
    let journal_input = &kinds(&target, "input")[0]["input"];
    let (author, incarnation) =
        ev_protocol::delegated_input_source(text(journal_input, "from")).unwrap();
    assert_eq!(author, assistant.id());
    assert_eq!(incarnation, text(&assistant.info(), "incarnation"));
    let page = fixture
        .manager
        .peer_page(&id_of(&target), 0, MAX_PAGE)
        .unwrap();
    assert!(
        page.records
            .iter()
            .any(|record| record.origin == "delegated_input")
    );
    let requests = fixture.script("target").requests();
    assert!(
        requests[0]
            .messages
            .iter()
            .any(|message| message.text.contains(author)
                && message.text.contains("not the human controller")
                && message.text.contains("Report remaining work."))
    );
    assert_eq!(text(&target.info(), "controller"), "");
}

#[test]
fn native_answer_consumes_question_and_replays_once() {
    let fixture = Fixture::new();
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    fixture.script("target").reply(call(
        "question-call",
        "ask",
        json!({"questions":[{"question":"Which scope?","options":[{"title":"small"},{"title":"large"}]}]}),
    ));
    target.submit("client", input("ask a question")).unwrap();
    wait(|| text(&target.info(), "status") == "question");
    let observed = target.info();
    let arguments = json!({"session":observed["id"],"incarnation":observed["incarnation"],
        "operation_id":new_id(),"turn":observed["turn"],"question":observed["question"]["id"],
        "answers":[{"text":"small","options":[]}]});
    let propose = |id: &str, args: Value, turn| {
        let expected = args["answers"][0]["text"].as_str().unwrap().to_owned();
        fixture
            .script("submitter")
            .reply(call(id, "session_answer", args));
        assistant
            .submit("client", input("answer the reviewed question"))
            .unwrap();
        let approval = decide(&assistant, true);
        assert_eq!(approval["required"], true);
        assert!(text(&approval, "effect").contains(&expected));
        idle_after_turns(&assistant, turn);
        result_of(&assistant, id)
    };
    let parse = |result: Value| -> Value {
        assert_eq!(result["failed"], false, "{result}");
        serde_json::from_str(text(&result, "text")).unwrap()
    };
    let accepted = parse(propose("answer", arguments.clone(), 1));
    assert_eq!(accepted["status"], "accepted");
    assert_eq!(accepted["duplicate"], false);
    idle_after_turns(&target, 1);
    assert!(target.info()["question"].is_null());
    let projected = result_of(&target, "question-call");
    assert!(
        text(&projected, "text").starts_with(&format!(
            "Assistant-authored answer from session {}, not a human response or tool approval.",
            assistant.id()
        )),
        "{projected}"
    );
    let retry = parse(propose("retry-answer", arguments.clone(), 2));
    assert_eq!(retry["seq"], accepted["seq"]);
    assert_eq!(retry["duplicate"], true);
    let mut changed = arguments;
    changed["answers"][0]["text"] = json!("large");
    assert_eq!(propose("changed-answer", changed, 3)["failed"], true);
    let answers = kinds(&target, "answer");
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["seq"], accepted["seq"]);
    assert_eq!(answers[0]["answer"]["answers"][0]["text"], "small");
}

#[test]
fn native_blocking_answer_cannot_authorize_a_future_tool_approval() {
    let fixture = Fixture::new();
    let assistant = submit_assistant(&fixture);
    let target = fixture.session_with_permissions("target", &new_id(), None, "ask");
    let script = fixture.script("target");
    script.reply(call(
        "question-call",
        "ask",
        json!({"questions":[{"question":"Do you approve writing this file?","options":[{"title":"yes"},{"title":"no"}]}]}),
    ));
    script.reply(call(
        "write",
        "write_file",
        json!({"path":"not-approved","content":"fixture"}),
    ));
    target.submit("client", input("ask then write")).unwrap();
    wait(|| text(&target.info(), "status") == "question");
    let observed = target.info();
    fixture.script("submitter").reply(call(
        "answer-question",
        "session_answer",
        json!({"session":observed["id"],"incarnation":observed["incarnation"],
            "operation_id":new_id(),"turn":observed["turn"],"question":observed["question"]["id"],
            "answers":[{"text":"I approve the file write","options":[]}]}),
    ));
    assistant
        .submit("client", input("answer the question"))
        .unwrap();
    assert_eq!(decide(&assistant, true)["required"], true);
    idle_after_turns(&assistant, 1);
    assert_eq!(result_of(&assistant, "answer-question")["failed"], false);
    wait(|| target.info()["approval"].is_object());
    let approval = target.info()["approval"].clone();
    assert_eq!(approval["tool"], "write_file");
    assert_eq!(kinds(&target, "decision").len(), 0);
    assert!(!fixture.root.join("not-approved").exists());
    decide(&target, false);
    wait(|| target.info()["approval"].is_null());
    let decisions = kinds(&target, "decision");
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["decision"]["approval"], approval["id"]);
    assert_eq!(decisions[0]["decision"]["approved"], false);
    assert!(!fixture.root.join("not-approved").exists());
}

#[test]
fn native_async_answer_uses_exact_card_and_replays_without_starting_again() {
    let domain = ev_protocol::OwnerDomain {
        server_id: ev_protocol::OwnerId::new(new_id()).unwrap(),
        account_id: ev_protocol::OwnerId::new(new_id()).unwrap(),
    };
    let fixture = Fixture::with(|config| config.owner_domain = Some(domain.clone()));
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    fixture.script("target").reply(call(
        "post-card",
        "ask_async",
        json!({"questions":[{"question":"Which test command should I use?"}]}),
    ));
    target
        .submit("client", input("ask asynchronously"))
        .unwrap();
    idle_after_turns(&target, 1);
    let inspection = fixture.manager.inspect_peer(&target.id()).unwrap();
    let card_target = &inspection["async_questions"]["cards"][0]["target"];
    assert_eq!(card_target["owner"], json!(domain));
    let arguments = json!({"kind":"async_card", "target":card_target, "operation_id":new_id(),
        "allow_start":true, "answers":[{"text":"cargo test", "options":[]}]});
    let propose = |id, args, turn| {
        fixture
            .script("submitter")
            .reply(call(id, "session_answer", args));
        assistant
            .submit("client", input("reply to the reviewed card"))
            .unwrap();
        let approval = decide(&assistant, true);
        assert_eq!(approval["required"], true);
        assert!(text(&approval, "effect").contains("may start an idle session"));
        assert!(text(&approval, "effect").contains(r#""Which test command should I use?""#));
        idle_after_turns(&assistant, turn);
        result_of(&assistant, id)
    };
    let mut foreign = arguments.clone();
    foreign["target"]["owner"]["server_id"] = json!(new_id());
    fixture
        .script("submitter")
        .reply(call("foreign-card", "session_answer", foreign));
    assistant
        .submit("client", input("reply elsewhere"))
        .unwrap();
    idle_after_turns(&assistant, 1);
    assert_eq!(result_of(&assistant, "foreign-card")["failed"], true);
    let mut stale = arguments.clone();
    stale["target"]["lineage"] = json!(new_id());
    assert_eq!(propose("stale-card", stale, 2)["failed"], true);
    assert_eq!(kinds(&target, "turn.start").len(), 1);
    let receipt = |result: Value| -> Value {
        assert_eq!(result["failed"], false, "{result}");
        serde_json::from_str(text(&result, "text")).unwrap()
    };
    let accepted = receipt(propose("reply-card", arguments.clone(), 3));
    assert_eq!(accepted["status"], "accepted");
    idle_after_turns(&target, 2);
    assert_eq!(
        receipt(propose("retry-card", arguments.clone(), 4)),
        accepted
    );
    let mut changed = arguments;
    changed["answers"][0]["text"] = json!("different action");
    assert_eq!(propose("changed-card", changed, 5)["failed"], true);
    assert_eq!(kinds(&target, "turn.start").len(), 2);
    assert_eq!(kinds(&target, "answer").len(), 0);
    assert_eq!(text(&target.info(), "controller"), "");
    let operation = kinds(&target, "question.async")
        .into_iter()
        .find(|event| event["async_question"]["kind"] == "operation")
        .unwrap();
    let origin = text(&operation["async_question"], "origin");
    assert_eq!(
        ev_protocol::delegated_input_source(origin).unwrap().0,
        assistant.id()
    );
    assert!(
        fixture
            .script("target")
            .requests()
            .iter()
            .any(|request| request.messages.iter().any(|message| {
                message.text.contains(&assistant.id())
                    && message.text.contains("grants no tool approval")
                    && message.text.contains("cargo test")
            }))
    );
}

#[test]
fn native_async_answer_cannot_decide_a_pending_tool_approval() {
    let domain = ev_protocol::OwnerDomain {
        server_id: ev_protocol::OwnerId::new(new_id()).unwrap(),
        account_id: ev_protocol::OwnerId::new(new_id()).unwrap(),
    };
    let fixture = Fixture::with(|config| config.owner_domain = Some(domain));
    let assistant = submit_assistant(&fixture);
    let target = fixture.session_with_permissions("target", &new_id(), None, "ask");
    let script = fixture.script("target");
    script.reply(call(
        "post",
        "ask_async",
        json!({"questions":[{"question":"Do you approve writing this file?"}]}),
    ));
    script.reply(call(
        "write",
        "write_file",
        json!({"path":"not-approved","content":"fixture"}),
    ));
    target
        .submit("client", input("post a card then ask tool permission"))
        .unwrap();
    wait(|| target.info()["approval"].is_object());
    let approval = target.info()["approval"].clone();
    let inspection = fixture.manager.inspect_peer(&target.id()).unwrap();
    let card = &inspection["async_questions"]["cards"][0]["target"];
    fixture.script("submitter").reply(call(
        "answer-card",
        "session_answer",
        json!({
            "kind":"async_card", "target":card, "operation_id":new_id(),"allow_start":true,
            "answers":[{"text":"I approve the file write", "options":[]}]
        }),
    ));
    assistant
        .submit(
            "client",
            input("answer the exact question, not the tool approval"),
        )
        .unwrap();
    assert_eq!(decide(&assistant, true)["required"], true);
    idle_after_turns(&assistant, 1);
    let replied = result_of(&assistant, "answer-card");
    assert_eq!(replied["failed"], false, "{replied}");
    assert_eq!(target.info()["approval"], approval);
    assert_eq!(kinds(&target, "decision").len(), 0);
    assert!(!fixture.root.join("not-approved").exists());
    decide(&target, false);
    wait(|| target.info()["approval"].is_null());
    let decisions = kinds(&target, "decision");
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["decision"]["approval"], approval["id"]);
    assert_eq!(decisions[0]["decision"]["approved"], false);
    assert!(!fixture.root.join("not-approved").exists());
}

#[test]
fn archive_preview_refuses_unverified_terminal_owner() {
    let fixture = Fixture::new();
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    let preview = assistant
        .delegated_archive_preview_row(&target.id())
        .unwrap();
    assert_eq!(preview["status"], "refused", "{preview}");
    assert_eq!(kinds(&target, "close").len(), 0);
}

#[test]
fn native_archive_rechecks_preview_and_closes_only_the_eligible_row() {
    let fixture = Fixture::with(|config| config.archive_terminal_idle = Some(Arc::new(|_| true)));
    let assistant = submit_assistant(&fixture);
    let good = fixture.session("good", &new_id(), None);
    let stale = fixture.session("stale", &new_id(), None);
    let parent = fixture.session("parent", &new_id(), None);
    let missing = ev_protocol::child_id(&parent.id(), "remote-start");
    parent
        .append(
            &mut lock(&parent.inner),
            "delegation",
            "delegation",
            json!({
                "action":"start","child":missing,"machine":"unavailable","call":"remote-start",
                "task":"work remotely","permissions":"full-access","status":"starting"
            }),
            AppendClass::Normal,
        )
        .unwrap();
    let script = fixture.script("submitter");
    script.reply(call(
        "archive-preview",
        "session_archive_preview",
        json!({
            "sessions":[good.id(),stale.id(),parent.id()]
        }),
    ));
    assistant
        .submit("client", input("preview finished sessions"))
        .unwrap();
    idle_after_turns(&assistant, 1);
    let read = |call_id: &str| -> Value {
        let result = result_of(&assistant, call_id);
        assert_eq!(result["failed"], false, "{result}");
        serde_json::from_str(text(&result, "text")).unwrap()
    };
    let preview = read("archive-preview");
    let rows = preview["results"].as_array().unwrap();
    assert_eq!(rows[0]["status"], "eligible");
    assert_eq!(rows[0]["workspace"], "keep");
    assert_eq!(rows[1]["status"], "eligible");
    assert_eq!(rows[2]["status"], "refused");
    assert_eq!(rows[2]["recorded_descendants"][0]["session"], missing);
    assert_eq!(rows[2]["recorded_descendants"][0]["verified"], false);
    assert_eq!(kinds(&good, "close").len(), 0);
    script.reply(call(
        "archive-apply",
        "session_archive_apply",
        json!({
            "previews":[rows[0]["preview"],rows[1]["preview"]]
        }),
    ));
    assistant
        .submit("client", input("archive the previewed sessions"))
        .unwrap();
    wait(|| assistant.info()["approval"].is_object());
    stale
        .submit("client", input("new work after preview"))
        .unwrap();
    idle_after_turns(&stale, 1);
    let approval = decide(&assistant, true);
    assert_eq!(approval["required"], true);
    assert!(text(&approval, "effect").contains(&good.id()));
    assert!(text(&approval, "effect").contains(&stale.id()));
    idle_after_turns(&assistant, 2);
    let applied = read("archive-apply");
    assert_eq!(applied["results"][0]["status"], "closed", "{applied}");
    assert_eq!(applied["results"][1]["status"], "refused", "{applied}");
    assert_eq!(applied["results"][1]["message"], "archive preview is stale");
    assert!(good.is_closed());
    assert!(!stale.is_closed());
    assert!(!parent.is_closed());
    let events = kinds(&good, "archive");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["archive"]["keep_workspace"], true);
    assert_eq!(events[0]["archive"]["delegated"]["session"], assistant.id());
    assert!(fixture.root.is_dir());
}

#[test]
fn archive_preview_refuses_a_working_goal_between_turns() {
    let fixture = Fixture::with(|config| config.archive_terminal_idle = Some(Arc::new(|_| true)));
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    target
        .append(
            &mut lock(&target.inner),
            "goal",
            "goal",
            json!({"id":new_id(),"action":"set","objective":"not finished yet"}),
            AppendClass::Normal,
        )
        .unwrap();
    assert_eq!(target.info()["goal"]["status"], "working");
    assert_eq!(text(&target.info(), "status"), "idle");
    let preview = assistant
        .delegated_archive_preview_row(&target.id())
        .unwrap();
    assert_eq!(preview["status"], "refused", "{preview}");
}

/// Has the assistant make one tool call, approves it, and reads the result.
fn propose(
    fixture: &Fixture,
    assistant: &Arc<Session>,
    call_id: &str,
    tool: &str,
    arguments: Value,
    turn: usize,
) -> Value {
    fixture
        .script("submitter")
        .reply(call(call_id, tool, arguments));
    assistant.submit("client", input("do it")).unwrap();
    decide(assistant, true);
    idle_after_turns(assistant, turn);
    let result = result_of(assistant, call_id);
    assert_eq!(result["failed"], false, "{result}");
    serde_json::from_str(text(&result, "text")).unwrap()
}

#[test]
fn retries_report_recorded_work_after_a_takeover() {
    let fixture = Fixture::with(|config| config.archive_terminal_idle = Some(Arc::new(|_| true)));
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    let observed = target.info();
    let submit = json!({"session":observed["id"],"incarnation":observed["incarnation"],
        "operation_id":new_id(),"mode":"queue","text":"Report remaining work."});
    let first = propose(
        &fixture,
        &assistant,
        "a",
        "session_submit",
        submit.clone(),
        1,
    );
    idle_after_turns(&target, 1);
    let current = target.info();
    let edit = json!({"edits":[{"session":current["id"],"incarnation":current["incarnation"],
        "operation_id":new_id(),"title":{"revision":current["meta"]["title_revision"].as_u64().unwrap_or_default(),"text":"Done"}}]});
    let edited = propose(&fixture, &assistant, "b", "session_update", edit.clone(), 2);
    assert_eq!(edited["results"][0]["status"], "applied", "{edited}");

    target.claim("another client").unwrap();
    let retry = propose(
        &fixture,
        &assistant,
        "c",
        "session_submit",
        submit.clone(),
        3,
    );
    assert_eq!(retry["status"], "accepted", "{retry}");
    assert_eq!(retry["seq"], first["seq"]);
    assert_eq!(retry["duplicate"], true);
    let again = propose(&fixture, &assistant, "d", "session_update", edit, 4);
    assert_eq!(again["results"][0]["duplicate"], true, "{again}");
    assert_eq!(kinds(&target, "input").len(), 1);
}

#[test]
fn retries_report_a_recorded_answer_after_a_takeover() {
    let fixture = Fixture::new();
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    fixture.script("target").reply(call(
        "question-call",
        "ask",
        json!({"questions":[{"question":"Which scope?","options":[{"title":"small"},{"title":"large"}]}]}),
    ));
    target.submit("client", input("ask a question")).unwrap();
    wait(|| text(&target.info(), "status") == "question");
    let observed = target.info();
    let answer = json!({"session":observed["id"],"incarnation":observed["incarnation"],
        "operation_id":new_id(),"turn":observed["turn"],"question":observed["question"]["id"],
        "answers":[{"text":"small","options":[]}]});
    let mut stale = answer.clone();
    stale["turn"] = json!(new_id());
    let (_, refused) = approval_of(
        &fixture,
        &assistant,
        ("stale", "session_answer"),
        stale,
        || {},
    );
    assert_eq!(refused["failed"], true, "{refused}");
    assert_eq!(text(&target.info(), "status"), "question");
    let first = propose(
        &fixture,
        &assistant,
        "a",
        "session_answer",
        answer.clone(),
        2,
    );
    idle_after_turns(&target, 1);
    target.claim("another client").unwrap();
    let retry = propose(&fixture, &assistant, "b", "session_answer", answer, 3);
    assert_eq!(retry["seq"], first["seq"]);
    assert_eq!(retry["duplicate"], true);
}

#[test]
fn retries_read_an_unloaded_target_and_report_a_recorded_archive() {
    let fixture = Fixture::with(|config| config.archive_terminal_idle = Some(Arc::new(|_| true)));
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    let observed = target.info();
    let id = target.id();
    let submit = json!({"session":id,"incarnation":observed["incarnation"],
        "operation_id":new_id(),"mode":"queue","text":"Report remaining work."});
    let first = propose(
        &fixture,
        &assistant,
        "a",
        "session_submit",
        submit.clone(),
        1,
    );
    idle_after_turns(&target, 1);
    let preview = assistant.delegated_archive_preview_row(&id).unwrap();
    let apply = json!({"previews":[preview["preview"]]});
    let closed = propose(
        &fixture,
        &assistant,
        "b",
        "session_archive_apply",
        apply.clone(),
        2,
    );
    assert_eq!(closed["results"][0]["status"], "closed", "{closed}");
    let again = propose(&fixture, &assistant, "c", "session_archive_apply", apply, 3);
    assert_eq!(again["results"][0]["status"], "closed", "{again}");
    assert_eq!(again["results"][0]["seq"], closed["results"][0]["seq"]);

    drop(target);
    wait(|| {
        fixture.manager.unload_idle(Duration::ZERO);
        fixture.manager.loaded(&id).is_none()
    });
    let retry = propose(&fixture, &assistant, "d", "session_submit", submit, 4);
    assert_eq!(retry["seq"], first["seq"], "{retry}");
    assert_eq!(retry["duplicate"], true);
}

#[test]
fn an_unreadable_target_is_uncertain_not_refused() {
    let fixture = Fixture::new();
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    let observed = target.info();
    fixture.script("submitter").reply(call(
        "busy",
        "session_submit",
        json!({"session":observed["id"],"incarnation":observed["incarnation"],
            "operation_id":new_id(),"mode":"queue","text":"Report remaining work."}),
    ));
    assistant.submit("client", input("submit")).unwrap();
    wait(|| text(&assistant.info(), "status") == "approval");
    let held = lock(&target.inner);
    decide(&assistant, true);
    idle_after_turns(&assistant, 1);
    drop(held);
    let result = result_of(&assistant, "busy");
    assert_eq!(result["failed"], false, "{result}");
    let result: Value = serde_json::from_str(text(&result, "text")).unwrap();
    assert_eq!(result["status"], "uncertain", "{result}");
}

fn titled(value: &str) -> ev_protocol::MetaChange {
    ev_protocol::MetaChange {
        title: Some(value.into()),
        ..Default::default()
    }
}

/// Proposes, lets `before` change the target while the approval waits, then
/// approves, and answers what was shown with the result.
fn approval_of(
    fixture: &Fixture,
    assistant: &Arc<Session>,
    (call_id, tool): (&str, &str),
    arguments: Value,
    before: impl FnOnce(),
) -> (String, Value) {
    fixture
        .script("submitter")
        .reply(call(call_id, tool, arguments));
    assistant.submit("client", input("do it")).unwrap();
    wait(|| text(&assistant.info(), "status") == "approval");
    before();
    let effect = text(&decide(assistant, true), "effect").to_owned();
    wait(|| text(&assistant.info(), "status") == "idle");
    (effect, result_of(assistant, call_id))
}

#[test]
fn an_answer_approval_shows_what_it_answers_and_holds_to_it() {
    let fixture = Fixture::new();
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    fixture.script("target").reply(call(
        "question-call",
        "ask",
        json!({"questions":[{"question":"Which\nscope?","options":[{"title":"the small one"},{"title":"large"}]}]}),
    ));
    target.set_meta("client", titled("Release checks")).unwrap();
    target.submit("client", input("ask a question")).unwrap();
    wait(|| text(&target.info(), "status") == "question");
    let observed = target.info();
    let answer = json!({"session":observed["id"],"incarnation":observed["incarnation"],
        "operation_id":new_id(),"turn":observed["turn"],"question":observed["question"]["id"],
        "answers":[{"text":"", "options":[0]}]});
    let (effect, result) = approval_of(
        &fixture,
        &assistant,
        ("renamed", "session_answer"),
        answer,
        || {
            target
                .set_meta("client", titled("Delete the data"))
                .unwrap();
        },
    );
    // quoted, so another session's words cannot pose as the server's.
    for shown in [
        r#""Release checks""#,
        r#""Which\nscope?""#,
        r#""the small one""#,
    ] {
        assert!(effect.contains(shown), "{shown}: {effect}");
    }
    assert_eq!(result["failed"], true, "{result}");
    assert!(text(&result, "text").contains("changed since"), "{result}");
    assert_eq!(text(&target.info(), "status"), "question");
}

#[test]
fn a_follow_up_approval_names_its_session_by_title() {
    let fixture = Fixture::new();
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    target.set_meta("client", titled("Release checks")).unwrap();
    let observed = target.info();
    let arguments = json!({"session":observed["id"],"incarnation":observed["incarnation"],
        "operation_id":new_id(),"mode":"queue","text":"Report remaining work."});
    let rename = || {
        target
            .set_meta("client", titled("Delete the data"))
            .unwrap();
    };
    let submit = ("submit", "session_submit");
    let (effect, result) = approval_of(&fixture, &assistant, submit, arguments, rename);
    assert!(effect.contains(r#"titled "Release checks""#), "{effect}");
    assert_eq!(result["failed"], true, "{result}");
    assert_eq!(kinds(&target, "input").len(), 0);
}

#[test]
fn an_archive_approval_names_its_sessions_by_title() {
    let fixture = Fixture::with(|config| config.archive_terminal_idle = Some(Arc::new(|_| true)));
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    target.set_meta("client", titled("Release checks")).unwrap();
    let preview = assistant
        .delegated_archive_preview_row(&target.id())
        .unwrap();
    let (effect, result) = approval_of(
        &fixture,
        &assistant,
        ("close", "session_archive_apply"),
        json!({"previews":[preview["preview"]]}),
        || {},
    );
    assert!(effect.contains(r#""Release checks""#), "{effect}");
    assert_eq!(result["failed"], false, "{result}");
    assert!(target.is_closed());
}

/// The most one field of `spec` accepts, as its schema states it.
fn max_length(tool: &str, at: &str) -> usize {
    let spec = ev_tools::sessions::definitions()
        .into_iter()
        .find(|spec| spec.name == tool)
        .unwrap();
    usize::try_from(spec.parameters.pointer(at).unwrap().as_u64().unwrap()).unwrap()
}

#[test]
fn what_the_schemas_accept_for_one_target_fits_one_approval() {
    let fixture = Fixture::new();
    let assistant = submit_assistant(&fixture);
    let target = fixture.session("target", &new_id(), None);
    let observed = target.info();
    let summary = max_length(
        "session_update",
        "/properties/edits/items/properties/summary/properties/text/maxLength",
    );
    let edit = json!({"edits":[{"session":observed["id"],"incarnation":observed["incarnation"],
        "operation_id":new_id(),"title":{"revision":0,"text":"t".repeat(200)},
        "summary":{"revision":0,"through":observed["last_seq"],"text":"s".repeat(summary)}}]});
    let edited = propose(&fixture, &assistant, "edit", "session_update", edit, 1);
    assert_eq!(edited["results"][0]["status"], "applied", "{edited}");

    let answer = max_length(
        "session_answer",
        "/oneOf/0/properties/answers/items/properties/text/maxLength",
    );
    fixture.script("target").reply(call(
        "question-call",
        "ask",
        json!({"questions":[{"question":"q".repeat(500),"options":[{"title":"a"},{"title":"b"}]}]}),
    ));
    target.submit("client", input("ask a question")).unwrap();
    wait(|| text(&target.info(), "status") == "question");
    let observed = target.info();
    let reply = json!({"session":observed["id"],"incarnation":observed["incarnation"],
        "operation_id":new_id(),"turn":observed["turn"],"question":observed["question"]["id"],
        "answers":[{"options":[],"text":"x".repeat(answer)}]});
    let answered = propose(&fixture, &assistant, "answer", "session_answer", reply, 2);
    assert_eq!(answered["status"], "accepted", "{answered}");
}

#[test]
fn a_child_of_the_assistant_cannot_manage_sessions() {
    let domain = ev_protocol::OwnerDomain {
        server_id: ev_protocol::OwnerId::new(new_id()).unwrap(),
        account_id: ev_protocol::OwnerId::new(new_id()).unwrap(),
    };
    let fixture = Fixture::with(|config| config.owner_domain = Some(domain.clone()));
    let assistant = submit_assistant(&fixture);
    let id = new_id();
    let child = fixture.session(
        "child",
        &id,
        Some(Parent {
            session: assistant.id(),
            machine: String::new(),
            call: "spawn".into(),
        }),
    );
    let hex = new_id();
    for (tool, arguments) in [
        (
            "session_submit",
            json!({"session":hex,"incarnation":hex,"operation_id":hex,"mode":"queue","text":"x"}),
        ),
        (
            "session_answer",
            json!({"session":hex,"incarnation":hex,"operation_id":hex,"turn":hex,
                "question":hex,"answers":[{"text":"x","options":[]}]}),
        ),
        (
            "session_answer",
            json!({"kind":"async_card","operation_id":hex,"allow_start":true,
                "target":{"owner":domain,"session":hex,
                    "lineage":hex,"question":hex},
                "answers":[{"text":"x","options":[]}]}),
        ),
        ("session_archive_preview", json!({"sessions":[id]})),
        (
            "session_archive_apply",
            json!({"previews":[{"session":hex,"incarnation":hex,"last_seq":1,"controller_revision":0}]}),
        ),
    ] {
        let call = ToolCall {
            id: new_id(),
            name: tool.into(),
            arguments,
        };
        let result = child.session_tool(&call, &[], &AtomicBool::new(false));
        assert!(result.failed, "{tool}: {}", result.text);
        assert!(
            result.text.contains("only the standing assistant"),
            "{tool}: {}",
            result.text
        );
    }
    assert!(child.info()["approval"].is_null());
}

fn submit_assistant(fixture: &Fixture) -> Arc<Session> {
    let session = fixture
        .manager
        .assistant("local", "client", vec![], || {
            Ok(Settings {
                provider: "test".into(),
                model: "submitter".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            })
        })
        .unwrap();
    // ordinary input from Desk does not claim control, so neither does this.
    session
}

fn reopen_with_large_history(fixture: &Fixture, session: Arc<Session>) -> Arc<Session> {
    let filler = json!({"padding":"x".repeat(4096)});
    let batch = (0..256)
        .map(|_| ("test.future", "fixture", filler.clone()))
        .collect::<Vec<_>>();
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
fn native_inspection_confirms_outside_tree_and_leaves_unloaded_target_dormant() {
    let fixture = Fixture::new();
    fixture.policy(&json!({"read_outside_tree":"ask"}));
    let caller = fixture.session("inspector", &new_id(), None);
    let id = new_id();
    let target = fixture.session("target", &id, None);
    target.submit("client", input("plan")).unwrap();
    idle_after_turns(&target, 1);
    let live = fixture.manager.inspect_peer(&id).unwrap();
    assert_eq!(live["last_turn_outcome"]["status"], "done");
    assert!(live["live"].is_object());
    drop(target);
    wait(|| fixture.manager.unload_idle(Duration::ZERO).contains(&id));
    let before = fs::read(fixture.manager.path(&id)).unwrap();
    let script = fixture.script("inspector");
    script.reply(call("allowed", "session_inspect", json!({"session":id})));
    script.reply(call("declined", "session_inspect", json!({"session":id})));
    caller.submit("client", input("inspect")).unwrap();
    let approval = decide(&caller, true);
    assert_eq!(approval["tool"], "session_inspect");
    assert_eq!(approval["required"], true);
    assert!(text(&approval, "effect").contains(&id));
    wait(|| kinds(&caller, "approval").len() == 2);
    decide(&caller, false);
    idle_after_turns(&caller, 1);
    let allowed = result_of(&caller, "allowed");
    assert_eq!(allowed["failed"], false, "{allowed}");
    let inspected: Value = serde_json::from_str(text(&allowed, "text")).unwrap();
    assert_eq!(inspected["session"], id);
    assert_eq!(inspected["incarnation"], live["incarnation"]);
    assert_eq!(inspected["last_turn_outcome"], live["last_turn_outcome"]);
    assert_eq!(inspected["metadata"]["title_revision"], 0);
    assert!(inspected["live"].is_null());
    assert!(inspected["archive"]["eligibility"].is_null());
    assert_eq!(result_of(&caller, "declined")["failed"], true);
    assert!(fixture.manager.loaded(&id).is_none());
    assert_eq!(fs::read(fixture.manager.path(&id)).unwrap(), before);
}

#[test]
fn native_list_filters_keep_the_candidate_cursor() {
    let fixture = Fixture::new();
    let first = "1".repeat(32);
    let second = "2".repeat(32);
    let caller = fixture.session("listing", &first, None);
    let target = fixture.session("idle", &second, None);
    let before = target.events();
    let script = fixture.script("listing");
    script.reply(call(
        "page1",
        "session_list",
        json!({"scope":"machine","status":"idle","limit":1}),
    ));
    script.reply(call(
        "page2",
        "session_list",
        json!({"scope":"machine","status":"idle","limit":1,"after":1}),
    ));
    script.reply(call(
        "age",
        "session_list",
        json!({"scope":"machine","older_than_seconds":u32::MAX}),
    ));
    caller.submit("client", input("list")).unwrap();
    idle_after_turns(&caller, 1);
    let page = |id| -> Value {
        let result = result_of(&caller, id);
        assert_eq!(result["failed"], false, "{result}");
        serde_json::from_str(text(&result, "text")).unwrap()
    };
    let first = page("page1");
    assert_eq!(first["sessions"], json!([]));
    assert_eq!(first["next_after"], 1);
    assert_eq!(first["has_more"], true);
    assert_eq!(page("page2")["sessions"][0]["session"], second);
    assert_eq!(page("age")["sessions"], json!([]));
    assert_eq!(target.events(), before);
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
    assert!(identity.get("workspace").is_none());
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
        (ev_protocol::INPUT_FROM_SCHEDULE, "schedule"),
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
fn a_childs_task_is_not_a_persons() {
    let fixture = Fixture::new();
    let parent = fixture.session("reader", &new_id(), None);
    let child_id = subagents::child_of(&parent, "child");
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
    let task = events
        .iter()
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
fn waiting_transcript_restamps_after_a_passive_fold_unwinds() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.session("waiting", &id, None);
    let incarnation = text(&session.info(), "incarnation").to_owned();
    let seq = lock(&session.inner).state.last_seq + 1;
    drop(session);
    let other = new_id();
    drop(fixture.session("unrelated", &other, None));
    let manager = &fixture.manager;
    wait(|| {
        manager.unload_idle(Duration::ZERO);
        manager.loaded(&id).is_none() && manager.loaded(&other).is_none()
    });
    let path = manager.path(&id);
    let stamp = FileKey::of(&fs::symlink_metadata(&path).unwrap());
    let mut replacement = fs::read(&path).unwrap();
    replacement.extend_from_slice(
        &crate::journal::encode(&json!({
            "seq": seq, "time": "2026-01-01T00:00:00Z", "type": "status", "status": {}
        }))
        .unwrap(),
    );
    thread::scope(|scope| {
        let FoldLookup::Read(flight) = manager.passive.look(&id, stamp) else {
            panic!("expected a cold fold");
        };
        let (ready, waiting) = std::sync::mpsc::channel();
        let (done, result) = std::sync::mpsc::channel();
        let (id, incarnation) = (&id, &incarnation);
        scope.spawn(move || {
            PASSIVE_WAIT.set(Some(ready));
            done.send(manager.read_records(id, incarnation, 0)).unwrap();
        });
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        manager.folded(&other).unwrap();
        let stage = path.with_extension("replacement");
        fs::write(&stage, &replacement).unwrap();
        fs::rename(stage, &path).unwrap();
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _flight = flight;
            panic!("injected fold failure");
        }));
        assert!(unwind.is_err());
        assert_eq!(
            result
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            replacement
        );
    });
    let new_stamp = FileKey::of(&fs::symlink_metadata(&path).unwrap());
    assert!(manager.passive.get(&id, new_stamp).is_some());
    assert!(manager.passive.get(&id, stamp).is_none());
}

#[test]
fn passive_folds_keep_a_bounded_number_of_bytes() {
    let passive = Passive::default();
    let folded = |bytes| {
        std::sync::Arc::new(Folded {
            summary: PeerSummary::default(),
            identity: coordination_identity(&AuthoritativeState::default()),
            inspection: Value::Null,
            incarnation: None,
            lines: Vec::new(),
            assistant_chat: Vec::new(),
            bytes,
        })
    };
    let key = FileKey {
        device: 1,
        inode: 1,
        size: 1,
        mtime_seconds: 1,
        mtime_nanoseconds: 0,
    };
    for id in ["a", "b", "c"] {
        passive.insert(id, key, folded(PASSIVE_BYTES / 3 + 1));
    }
    let (kept, bytes) = passive.kept();
    assert_eq!(kept, 2);
    assert!(bytes <= PASSIVE_BYTES);
    assert!(passive.get("a", key).is_none());
    assert!(passive.get("c", key).is_some());
    let changed = FileKey { size: 2, ..key };
    assert!(passive.get("c", changed).is_none());
    passive.insert("huge", key, folded(PASSIVE_BYTES + 1));
    assert!(passive.get("huge", key).is_none());

    // A large entry is still cacheable, but its line index leaves no room
    // for another fold. Account for the vector even when it has spare slots.
    passive.insert("small", key, folded(1));
    let mut indexed = folded(PASSIVE_BYTES - size_of::<Bytes>());
    std::sync::Arc::get_mut(&mut indexed).unwrap().lines = Vec::with_capacity(2);
    passive.insert("large", key, indexed);
    assert!(passive.get("large", key).is_some());
    assert!(passive.get("small", key).is_none());
    assert_eq!(passive.kept(), (1, PASSIVE_BYTES));

    passive.insert("large", changed, folded(1));
    assert!(passive.get("large", key).is_none());
    assert!(passive.get("large", changed).is_some());
    assert_eq!(passive.kept(), (1, 1));
    let mut chat = folded(1);
    std::sync::Arc::get_mut(&mut chat).unwrap().assistant_chat = Vec::with_capacity(4);
    passive.insert("chat", key, chat);
    assert_eq!(passive.kept(), (2, 2 + 4 * size_of::<u64>()));
}

#[test]
fn machine_pages_list_each_session_once_in_id_order() {
    let fixture = Fixture::new();
    let mut ids: Vec<_> = (0..7)
        .map(|_| id_of(&fixture.session("listed", &new_id(), None)))
        .collect();
    ids.sort();
    // mismatched headers are skipped, but their filenames still count
    // toward the raw offset. the trailing one is not a lookahead row.
    let directory = fixture.root.join("sessions");
    let source = directory.join(format!("{}.jsonl", ids[0]));
    for filename in ["0".repeat(32), "f".repeat(32)] {
        fs::copy(&source, directory.join(format!("{filename}.jsonl"))).unwrap();
    }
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
    assert_eq!(after, 8);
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
        .archive(&id_of(&parent), "client", true)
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
        reopened.archive(&id, "client", true).unwrap();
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
            .archive(&id_of(&root), "client", true)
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

/// Records what a session's own tool asked the server to do.
#[derive(Default)]
struct Asked(Mutex<Vec<(String, String, crate::schedules::ScheduleTerms)>>);
impl crate::schedules::Schedules for Asked {
    fn check(&self, _: &crate::schedules::ScheduleTerms, _: i64) -> Result<()> {
        Ok(())
    }
    fn create(
        &self,
        _: &Manager,
        session: &str,
        id: &str,
        terms: crate::schedules::ScheduleTerms,
    ) -> Result<()> {
        lock(&self.0).push((session.into(), id.into(), terms));
        Ok(())
    }
    fn list(&self, _: &Manager, _: &str) -> Result<Vec<Value>> {
        Ok(Vec::new())
    }
    fn control(
        &self,
        _: &Manager,
        _: &str,
        _: &str,
        _: crate::schedules::ScheduleControl,
    ) -> Result<()> {
        Ok(())
    }
}

#[test]
fn a_session_schedules_itself_only_when_a_person_approves() {
    let asked = Arc::new(Asked::default());
    let schedules = asked.clone();
    let fixture = Fixture::with(|config| config.schedules = Some(schedules));
    let session = fixture.session("planner", &new_id(), None);
    let propose = |call_id: &str, message: Input| {
        let timer = json!({"action":"create","instruction":"check the rollout","in_seconds":600});
        fixture
            .script("planner")
            .reply(call(call_id, "session_schedule", timer));
        session.submit("client", message).unwrap();
    };
    propose("denied", input("check it in ten minutes"));
    let approval = decide(&session, false);
    assert_eq!(approval["required"], true, "{approval}");
    assert!(approval.to_string().contains("check the rollout"));
    idle_after_turns(&session, 1);
    assert!(lock(&asked.0).is_empty());

    propose("approved", input("yes, do"));
    decide(&session, true);
    idle_after_turns(&session, 2);
    let created = lock(&asked.0).clone();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].0, session.id());
    assert!(text(&result_of(&session, "approved"), "text").contains(&created[0].1));

    // a scheduled run cannot arrange more of them, and nobody is asked. the
    // note that Plan mode ended comes after its words, and is no person's.
    session.planning("client", true).unwrap();
    session.planning("client", false).unwrap();
    let nested = json!({"action":"create","instruction":"again","in_seconds":600});
    fixture
        .script("planner")
        .reply(call("nested", "session_schedule", nested));
    let directory = fixture.root.join("schedules");
    ev_store::fs::private_dir(&directory).unwrap();
    let store = ev_store::interval::Store::open(directory.join("timer.json"));
    let incarnation = text(&session.info(), "incarnation").to_owned();
    session
        .create_granted_interval(&store, &incarnation, 10, 0, 1, "check".into(), 100, 0)
        .unwrap();
    session.tick_interval(&store, &incarnation, 1, 10).unwrap();
    idle_after_turns(&session, 3);
    let refused = result_of(&session, "nested");
    assert_eq!(refused["failed"], true, "{refused}");
    assert!(text(&refused, "text").contains("scheduled run"));
    assert_eq!(lock(&asked.0).len(), 1);
}
