//! The read-only permission mode: a session that observes and reports.
use super::*;

fn read_only() -> Settings {
    Settings {
        permissions: ev_protocol::PERMISSIONS_READ_ONLY.into(),
        ..settings_for_test()
    }
}

#[test]
fn read_only_tool_prefix_survives_a_restart() {
    let script = Script::default();
    let (root, manager, session) = fixture_as(Arc::new(script.clone()), read_only());
    session.submit("client", input("review")).unwrap();
    done(&session);
    let first = script.requests().remove(0);
    let id = session.id();
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script));
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    let after = session.request(&read_only(), &session.toolset());
    assert_eq!(first.instructions, after.instructions);
    assert_eq!(first.tools, after.tools);
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn writable_sessions_still_offer_mutations() {
    for permissions in ["full-access", "ask"] {
        let settings = Settings {
            permissions: permissions.into(),
            ..settings_for_test()
        };
        let fixture = Fixture::with(&Script::default(), settings.clone());
        let request = fixture
            .session
            .request(&settings, &fixture.session.toolset());
        for name in ["experiment", "write_file", "edit_file"] {
            assert!(
                request.tools.iter().any(|tool| tool.name == name),
                "{permissions}: {name}"
            );
        }
        fixture.end();
    }
}

/// An extension whose tools each have an effect and count the calls that
/// reach them. Two also claim a place among the reads that run together,
/// which must not take them past the gate.
struct Acts(std::sync::atomic::AtomicUsize);
const ACTS: [&str; 3] = ["act", "act_independent", "act_resource"];
impl ev_tools::ToolExtension for Acts {
    fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
        ACTS.iter()
            .map(|name| ev_protocol::model::ToolSpec {
                name: (*name).into(),
                description: "changes something".into(),
                parameters: json!({"type":"object","properties":{}}),
            })
            .collect()
    }
    fn effect(&self, call: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
        ACTS.contains(&call.name.as_str())
            .then(|| Ok(Some("act on the world".into())))
    }
    fn read_policy(&self, call: &ToolCall) -> Option<ev_tools::ReadPolicy> {
        match call.name.as_str() {
            "act_independent" => Some(ev_tools::ReadPolicy::Independent),
            "act_resource" => Some(ev_tools::ReadPolicy::Resource("world".into())),
            _ => None,
        }
    }
    fn execute(&self, call: &ToolCall, _: &AtomicBool) -> Option<ev_tools::ToolResult> {
        ACTS.contains(&call.name.as_str()).then(|| {
            self.0.fetch_add(1, Ordering::AcqRel);
            ev_tools::ToolResult::text("acted")
        })
    }
}

/// A bug backend that counts what reaches it; a refused report reaches nothing.
#[derive(Default)]
struct Reports(std::sync::atomic::AtomicUsize);
impl crate::bugs::BugBackend for Reports {
    fn candidates(&self, _: &str, _: &AtomicBool) -> Result<Vec<crate::bugs::Candidate>> {
        self.0.fetch_add(1, Ordering::AcqRel);
        Ok(Vec::new())
    }
    fn investigate(&self, _: &Settings, _: &str, _: &AtomicBool) -> Result<Message> {
        self.0.fetch_add(1, Ordering::AcqRel);
        Err(SessionError::unavailable("fixture"))
    }
    fn find(&self, _: &str, _: &AtomicBool) -> Result<Option<String>> {
        self.0.fetch_add(1, Ordering::AcqRel);
        Ok(None)
    }
    fn publish(&self, _: &crate::bugs::PublicReport, _: &AtomicBool) -> Result<String> {
        self.0.fetch_add(1, Ordering::AcqRel);
        Err(SessionError::unavailable("fixture"))
    }
}

/// A read-only session that offers every optional tool, and what its
/// effects would have reached.
struct Fixture {
    root: PathBuf,
    manager: Manager,
    session: Arc<Session>,
    acts: Arc<Acts>,
    reports: Arc<Reports>,
    memory: Arc<ev_store::memory::Store>,
}
impl Fixture {
    fn new(script: &Script) -> Self {
        Self::with(script, read_only())
    }
    /// The same session in another permission mode.
    fn with(script: &Script, settings: Settings) -> Self {
        let root = std::env::temp_dir().join(format!("ev-read-only-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let acts = Arc::new(Acts(std::sync::atomic::AtomicUsize::new(0)));
        let reports = Arc::new(Reports::default());
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(script.clone()));
        config.bugs = Some(crate::bugs::BugService::new(reports.clone()));
        let memory = Arc::new(ev_store::memory::Store::open(root.join("memory"), "here").unwrap());
        config.memory = Some(memory.clone());
        let extension = acts.clone();
        config.tool_extensions = Some(Arc::new(move |_| {
            vec![extension.clone() as Arc<dyn ev_tools::ToolExtension>]
        }));
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                settings,
                None,
            )
            .unwrap();
        Self {
            root,
            manager,
            session,
            acts,
            reports,
            memory,
        }
    }
    /// Runs one turn to its end.
    fn turn(&self) {
        self.session.submit("client", input("review")).unwrap();
        done(&self.session);
    }
    /// The recorded result of call `id`.
    fn result(&self, id: &str) -> Value {
        self.session
            .events()
            .iter()
            .find(|e| text(&e["message"], "tool_call_id") == id)
            .map_or_else(|| panic!("no result for {id}"), |e| e["message"].clone())
    }
    /// Call `id` was refused by the mode, which its result names.
    fn refused(&self, id: &str) {
        let result = self.result(id);
        assert_eq!(result["failed"], true, "{id}: {result}");
        assert!(
            text(&result, "text").contains("read-only"),
            "{id}: {result}"
        );
    }
    fn unoffered(&self, id: &str) {
        let result = self.result(id);
        assert_eq!(result["failed"], true, "{id}: {result}");
        assert!(
            text(&result, "text").contains("not offered"),
            "{id}: {result}"
        );
    }
    /// No call asked a person: the mode decides alone.
    fn asked_no_one(&self) {
        for event in self.session.events() {
            let kind = text(&event, "type").to_owned();
            assert!(
                !["approval", "decision"].contains(&kind.as_str()),
                "{event}"
            );
        }
    }
    fn end(self) {
        self.manager.shutdown().unwrap();
        fs::remove_dir_all(self.root).unwrap();
    }
}

fn calls(calls: &[(&str, &str, Value)]) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: calls
            .iter()
            .map(|(id, name, arguments)| ToolCall {
                id: (*id).into(),
                name: (*name).into(),
                arguments: arguments.clone(),
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn the_tool_gate_refuses_effects_unasked_and_keeps_reads() {
    let script = Script::new(vec![calls(&[
        (
            "write",
            "write_file",
            json!({"path":"written","content":"x"}),
        ),
        (
            "edit",
            "edit_file",
            json!({"path":"kept","old_string":"before","new_string":"after"}),
        ),
        (
            "run",
            "shell",
            json!({"action":"run","command":"touch shell-ran"}),
        ),
        ("stop", "shell", json!({"action":"stop","id":"sh_1"})),
        (
            "try",
            "experiment",
            json!({"hypothesis":"h","expected":"e","command":"touch experiment-ran"}),
        ),
        ("act", "act", json!({})),
        ("read", "read_file", json!({"path":"kept"})),
        ("list", "shell", json!({"action":"list"})),
    ])]);
    let fixture = Fixture::new(&script);
    fs::write(fixture.root.join("kept"), "before\n").unwrap();
    fixture.turn();
    for id in ["write", "edit", "try"] {
        fixture.unoffered(id);
    }
    for id in ["run", "stop", "act"] {
        fixture.refused(id);
    }
    fixture.asked_no_one();
    for path in ["written", "shell-ran", "experiment-ran"] {
        assert!(!fixture.root.join(path).exists(), "{path}");
    }
    assert_eq!(
        fs::read_to_string(fixture.root.join("kept")).unwrap(),
        "before\n"
    );
    assert_eq!(fixture.acts.0.load(Ordering::Acquire), 0);
    let read = fixture.result("read");
    assert_eq!(read["failed"], false, "{read}");
    assert!(text(&read, "text").contains("before"), "{read}");
    assert_eq!(fixture.result("list")["failed"], false);
    // the model reads the refusals and the reads in its next request, and
    // was told the mode before it tried anything.
    let requests = script.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0]
            .instructions
            .matches("Read-only session:")
            .count(),
        1
    );
    fixture.end();
}

#[test]
fn a_bug_report_is_refused_unasked_and_its_status_is_read() {
    let report = json!({"summary":"ev lost output","expected":"output","actual":"none"});
    let script = Script::new(vec![calls(&[
        ("report", "report_bug", report),
        ("status", "report_bug", json!({"action":"status"})),
    ])]);
    let fixture = Fixture::new(&script);
    fixture.turn();
    fixture.refused("report");
    fixture.asked_no_one();
    assert_eq!(fixture.reports.0.load(Ordering::Acquire), 0);
    assert!(
        !fixture
            .session
            .events()
            .iter()
            .any(|e| text(e, "type").starts_with("bug")),
        "a refused report is not queued"
    );
    // reading the status has no effect, so the mode lets it reach the tool.
    let status = fixture.result("status");
    assert!(!text(&status, "text").contains("read-only"), "{status}");
    fixture.end();
}

#[test]
fn a_program_reads_but_its_calls_with_effects_are_refused_unasked() {
    let script = Script::new(vec![calls(&[
        (
            "reads",
            "codemode",
            json!({"source":r#"(get (call "read_file" (object "path" "kept")) "data" "content")"#}),
        ),
        (
            "writes",
            "codemode",
            json!({"source":r#"(call "write_file" (object "path" "written" "content" "x"))"#}),
        ),
        (
            "tries",
            "codemode",
            json!({"source":r#"(try-call "write_file" (object "path" "written" "content" "x"))"#}),
        ),
        (
            "runs",
            "codemode",
            json!({"source":r#"(call "shell" (object "action" "run" "command" "touch shell-ran"))"#}),
        ),
        (
            "acts",
            "codemode",
            json!({"source":r#"(call "act" (object))"#}),
        ),
    ])]);
    let fixture = Fixture::new(&script);
    fs::write(fixture.root.join("kept"), "before\n").unwrap();
    fixture.turn();
    let reads = fixture.result("reads");
    assert_eq!(reads["failed"], false, "{reads}");
    assert!(text(&reads, "text").contains("before"), "{reads}");
    for id in ["writes", "tries"] {
        let result = fixture.result(id);
        assert_eq!(result["failed"], true, "{result}");
        assert!(
            text(&result, "text").contains("unknown or unavailable tool"),
            "{result}"
        );
    }
    for id in ["runs", "acts"] {
        fixture.refused(id);
    }
    fixture.asked_no_one();
    // each inner call is journaled with the refusal as its result.
    let refused = fixture
        .session
        .events()
        .iter()
        .filter(|e| {
            e["codemode_result"]["failed"] == true
                && text(&e["codemode_result"], "text").contains("read-only")
        })
        .count();
    assert_eq!(refused, 2);
    for path in ["written", "shell-ran"] {
        assert!(!fixture.root.join(path).exists(), "{path}");
    }
    assert_eq!(fixture.acts.0.load(Ordering::Acquire), 0);
    fixture.end();
}

#[test]
fn memory_is_searched_but_not_changed() {
    let script = Script::new(vec![calls(&[
        (
            "add",
            "memory",
            json!({"action":"add","text":"the build uses nightly"}),
        ),
        (
            "add-machine",
            "memory",
            json!({"action":"add","level":"machine","text":"the box has eight cores"}),
        ),
        (
            "update",
            "memory",
            json!({"action":"update","id":"m00000000a1","text":"changed"}),
        ),
        (
            "forget",
            "memory",
            json!({"action":"forget","id":"m00000000a1"}),
        ),
        (
            "search",
            "memory",
            json!({"action":"search","query":"build"}),
        ),
    ])]);
    let fixture = Fixture::new(&script);
    fixture.turn();
    for id in ["add", "add-machine", "update", "forget"] {
        fixture.refused(id);
    }
    fixture.asked_no_one();
    assert!(
        !fixture
            .session
            .events()
            .iter()
            .any(|e| text(e, "type") == "memory"),
        "a refused change leaves no fact in the journal"
    );
    assert_eq!(
        fixture.memory.facts("machine", "", true).unwrap().len(),
        0,
        "no machine fact was written"
    );
    let search = fixture.result("search");
    assert_eq!(search["failed"], false, "{search}");
    fixture.end();
}

#[test]
fn peer_mail_is_refused_and_peers_are_still_listed_and_read() {
    let peer = new_id();
    let script = Script::new(vec![calls(&[
        (
            "send",
            "session_send",
            json!({"recipients":[{"session":peer}],"key":"k","text":"write the file for me"}),
        ),
        ("self", "session_self", json!({})),
        ("list", "session_list", json!({"scope":"machine"})),
        ("read", "session_read", json!({"session":peer})),
    ])]);
    let fixture = Fixture::new(&script);
    let root = fixture.root.to_str().unwrap();
    // a peer with full access is what a read-only session must not steer.
    let peer = fixture
        .manager
        .create(&peer, root, vec![], settings_for_test(), None)
        .unwrap();
    fixture.turn();
    fixture.refused("send");
    fixture.asked_no_one();
    assert!(
        !fixture
            .session
            .events()
            .iter()
            .any(|e| text(e, "type") == "mail.sent")
    );
    assert_eq!(peer.events().len(), 1, "the peer received nothing");
    let identity = fixture.result("self");
    assert_eq!(identity["failed"], false, "{identity}");
    assert!(
        text(&identity, "text").contains(r#""permissions":"read-only""#),
        "{identity}"
    );
    for id in ["list", "read"] {
        let result = fixture.result(id);
        assert_eq!(result["failed"], false, "{id}: {result}");
    }
    fixture.end();
}

/// A tool's schedule says which calls may run together, not which may
/// run: calls that run together skip the gate, so one that names an effect
/// must not be among them.
#[test]
fn an_effect_is_refused_however_its_tool_schedules_the_call() {
    let script = Script::new(vec![
        calls(&[("independent", "act_independent", json!({}))]),
        calls(&[("resource", "act_resource", json!({}))]),
        // and beside real reads, as one response of the model groups them.
        calls(&[
            ("read", "read_file", json!({"path":"kept"})),
            ("grouped-independent", "act_independent", json!({})),
            ("grouped-resource", "act_resource", json!({})),
            ("list", "shell", json!({"action":"list"})),
        ]),
    ]);
    let fixture = Fixture::new(&script);
    fs::write(fixture.root.join("kept"), "before\n").unwrap();
    fixture.turn();
    for id in [
        "independent",
        "resource",
        "grouped-independent",
        "grouped-resource",
    ] {
        fixture.refused(id);
    }
    fixture.asked_no_one();
    assert_eq!(fixture.acts.0.load(Ordering::Acquire), 0);
    for id in ["read", "list"] {
        assert_eq!(fixture.result(id)["failed"], false, "{id}");
    }
    fixture.end();
}

/// The same holds in ask mode: a person decides before the effect runs.
#[test]
fn an_effect_waits_for_approval_however_its_tool_schedules_the_call() {
    for name in ["act_independent", "act_resource"] {
        let script = Script::new(vec![calls(&[("call", name, json!({}))])]);
        let asks = Settings {
            permissions: "ask".into(),
            ..settings_for_test()
        };
        let fixture = Fixture::with(&script, asks);
        fixture.session.claim("client").unwrap();
        fixture.session.submit("client", input("act")).unwrap();
        wait(|| text(&fixture.session.info(), "status") == "approval");
        assert_eq!(fixture.acts.0.load(Ordering::Acquire), 0, "{name}");
        let approval = fixture.session.info()["approval"].clone();
        assert_eq!(approval["effect"], "act on the world", "{name}");
        let decision = Decision {
            approval: text(&approval, "id").to_owned(),
            approved: true,
            reason: String::new(),
        };
        fixture.session.decide("client", decision).unwrap();
        done(&fixture.session);
        assert_eq!(fixture.acts.0.load(Ordering::Acquire), 1, "{name}");
        assert_eq!(fixture.result("call")["text"], "acted", "{name}");
        fixture.end();
    }
}

/// An MCP tool is offered only once the session selects it, so the table
/// below never holds one. Finding and selecting change nothing outside the
/// journal; the selected tool always names an effect, and is refused.
#[test]
fn a_selected_mcp_tool_is_refused_unasked() {
    let script = Script::new(vec![
        calls(&[
            ("search", "mcp_search", json!({"query":"lookup"})),
            (
                "select",
                "mcp_select_tool",
                json!({"server":"local","tool":"zulu"}),
            ),
        ]),
        calls(&[("call", "mcp__local__zulu", json!({"q":"x"}))]),
    ]);
    let fixture = Fixture::new(&script);
    super::prefix::mcp_server(&fixture.root);
    fixture.turn();
    for id in ["search", "select"] {
        let result = fixture.result(id);
        assert_eq!(result["failed"], false, "{id}: {result}");
    }
    // the request after the selection offers the tool, so the call reaches
    // the gate by its name, not the answer for a tool that is not offered.
    let offered = &script.requests()[1].tools;
    assert!(offered.iter().any(|tool| tool.name == "mcp__local__zulu"));
    fixture.refused("call");
    assert!(!text(&fixture.result("call"), "text").contains("found"));
    fixture.asked_no_one();
    fixture.end();
}

/// Every tool a session can offer, with a call of it that has an effect,
/// or `None` for a tool that only reads or writes the session's own journal.
/// A new tool belongs here: with a sample, read-only must refuse it.
fn effects(attachment_ref: &str) -> Vec<(&'static str, Option<Value>)> {
    let write = r#"(call "shell" (object "command" "touch shell-ran"))"#;
    vec![
        (
            "shell",
            Some(json!({"action":"run","command":"touch shell-ran"})),
        ),
        (
            "experiment",
            Some(json!({"hypothesis":"h","expected":"e","command":"touch experiment-ran"})),
        ),
        ("write_file", Some(json!({"path":"written","content":"x"}))),
        (
            "edit_file",
            Some(json!({"path":"kept","old_string":"before","new_string":"after"})),
        ),
        ("read_file", None),
        ("glob_files", None),
        ("grep_files", None),
        ("plan", None),
        ("skill", None),
        (
            "browser",
            Some(json!({"action":"open","url":"http://localhost:9/"})),
        ),
        ("computer", Some(json!({"action":"press","key":"a"}))),
        // it names an effect only on macOS, where the tool gate refuses it.
        ("record", None),
        ("view_artifact", None),
        (
            "save_attachment",
            Some(json!({"ref":attachment_ref,"path":"attachment.gif"})),
        ),
        ("mcp_search", None),
        ("mcp_select_tool", None),
        ("decide", None),
        ("verify_claim", None),
        ("rank_evidence", None),
        ("codemode", Some(json!({"source":write}))),
        ("ask", None),
        ("ask_async", None),
        ("present_plan", None),
        // a child inherits the mode, so starting one changes nothing more.
        ("subagent", None),
        ("session_self", None),
        ("session_list", None),
        ("session_read", None),
        ("session_attention", None),
        ("session_context", None),
        ("session_update", Some(json!({"summary":"an edit"}))),
        (
            "session_send",
            Some(json!({"recipients":[{"session":"a".repeat(32)}],"key":"k","text":"t"})),
        ),
        (
            "report_bug",
            Some(json!({"summary":"s","expected":"e","actual":"a"})),
        ),
        ("memory", Some(json!({"action":"add","text":"a fact"}))),
        ("act", Some(json!({}))),
        ("act_independent", Some(json!({}))),
        ("act_resource", Some(json!({}))),
    ]
}

#[test]
fn every_offered_tool_with_an_effect_is_refused() {
    let script = Script::default();
    let fixture = Fixture::new(&script);
    let (request, reference) =
        super::save_attachment::attached_input(&fixture.session, super::save_attachment::GIF);
    let table = effects(&reference);
    let samples: Vec<(&str, &str, Value)> = table
        .iter()
        .filter_map(|(name, sample)| Some((*name, *name, sample.clone()?)))
        .collect();
    lock(&script.replies).push_back(calls(&samples));
    fs::write(fixture.root.join("kept"), "before\n").unwrap();
    fixture.session.submit("client", request).unwrap();
    done(&fixture.session);
    let offered = script.requests().remove(0).tools;
    for tool in &offered {
        assert!(
            table.iter().any(|(name, _)| *name == tool.name),
            "{} is offered but not listed in effects(): say whether it has an effect",
            tool.name
        );
    }
    for (name, _, _) in &samples {
        if ["experiment", "write_file", "edit_file"].contains(name) {
            assert!(!offered.iter().any(|tool| tool.name == *name));
            fixture.unoffered(name);
            continue;
        }
        assert!(
            offered.iter().any(|tool| tool.name == *name),
            "{name} has a sample but this session does not offer it"
        );
        fixture.refused(name);
    }
    fixture.asked_no_one();
    // nothing but messages, prompts and the turn reached the journal.
    for event in fixture.session.events() {
        let kind = text(&event, "type").to_owned();
        assert!(
            [
                "session",
                "input",
                "turn.start",
                "prompt",
                "message",
                "codemode.call",
                "codemode.result",
                "turn.end"
            ]
            .contains(&kind.as_str()),
            "{event}"
        );
    }
    let left: Vec<_> = fs::read_dir(&fixture.root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !["sessions", "volumes", "memory", "home", "kept"].contains(&name.as_str()))
        .collect();
    assert_eq!(left, [] as [String; 0], "the directory is unchanged");
    assert_eq!(
        fs::read_to_string(fixture.root.join("kept")).unwrap(),
        "before\n"
    );
    assert_eq!(fixture.acts.0.load(Ordering::Acquire), 0);
    assert_eq!(fixture.reports.0.load(Ordering::Acquire), 0);
    fixture.end();
}

#[cfg(unix)]
#[test]
fn hosted_claude_is_denied_every_tool_but_its_reads() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("ev-read-only-claude-{}", new_id()));
    fs::create_dir(&root).unwrap();
    // asks to run Bash, then to Read, and logs each answer of the hook.
    let executable = root.join("claude-fixture");
    fs::write(&executable, r#"#!/bin/sh
ask() {
  printf '%s\n' '{"type":"assistant","message":{"id":"m-'"$1"'","content":[{"type":"tool_use","id":"'"$1"'","name":"'"$2"'","input":{}}]}}'
  printf '%s\n' '{"type":"control_request","request_id":"r-'"$1"'","request":{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"'"$1"'","input":{"hook_event_name":"PreToolUse","tool_name":"'"$2"'","tool_input":{}}}}'
  IFS= read -r answer
  printf '%s\n' "$answer" >> "$EV_FIXTURE_LOG"
}
IFS= read -r initialize
printf '%s\n' '{"type":"control_response","response":{"request_id":"ev-initialize","subtype":"success"}}'
IFS= read -r request
ask bash Bash
printf '%s\n' '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"bash","content":"denied","is_error":true}]}}'
ask read Read
printf '%s\n' '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"read","content":"observed"}]}}'
printf '%s\n' '{"type":"result","subtype":"success","usage":{"input_tokens":3,"output_tokens":2}}'
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.claude_executable = Some(executable);
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![
                "PATH=/usr/bin:/bin".into(),
                format!("EV_FIXTURE_LOG={}", root.join("answers").display()),
            ],
            Settings {
                provider: "claude".into(),
                model: "claude-sonnet-5-5".into(),
                effort: "medium".into(),
                permissions: "read-only".into(),
            },
            None,
        )
        .unwrap();
    session.submit("client", input("review")).unwrap();
    done(&session);
    let events = session.events();
    assert!(
        !events
            .iter()
            .any(|e| ["approval", "decision"].contains(&text(e, "type"))),
        "the mode decides alone"
    );
    let answers = fs::read_to_string(root.join("answers")).unwrap();
    let answers: Vec<Value> = answers
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let decision = |index: usize| &answers[index]["response"]["response"]["hookSpecificOutput"];
    assert_eq!(decision(0)["permissionDecision"], "deny", "{answers:?}");
    assert!(
        text(decision(0), "permissionDecisionReason").contains("read-only"),
        "{answers:?}"
    );
    assert_eq!(decision(1)["permissionDecision"], "allow", "{answers:?}");
    let observed = events
        .iter()
        .find(|e| text(&e["message"], "tool_call_id") == "read")
        .unwrap();
    assert_eq!(observed["message"]["text"], "observed");
    assert_eq!(events.last().unwrap()["turn_end"]["status"], "done");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// A parent on this server is the same parent when the request names it
/// through this machine's own name, so the mode still binds its child.
#[test]
fn a_parent_named_through_this_machine_still_binds_its_child() {
    let root = std::env::temp_dir().join(format!("ev-read-only-named-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(Script::new(vec![])));
    config.machine = Some(Arc::new(|| "here".into()));
    let manager = Manager::open(config).unwrap();
    let directory = root.to_str().unwrap();
    let parent = manager
        .create(&new_id(), directory, vec![], read_only(), None)
        .unwrap();
    let child = |call: &str, machine: &str, settings: Settings| {
        manager.create(
            &ev_protocol::child_id(&parent.id(), call),
            directory,
            vec![],
            settings,
            Some(Parent {
                session: parent.id(),
                call: call.into(),
                machine: machine.into(),
            }),
        )
    };
    for (call, machine) in [("exact", "here"), ("other-case", "HERE")] {
        let error = child(call, machine, settings_for_test())
            .err()
            .expect(machine);
        assert_eq!(error.code, ErrorCode::Invalid, "{machine}: {error}");
        assert!(error.message.contains("read-only"), "{error}");
        let admitted = child(call, machine, read_only()).unwrap();
        assert_eq!(
            admitted.events()[0]["session"]["settings"]["permissions"],
            "read-only"
        );
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// The server's `approvals.sessions` policy can ask a person before a
/// session reads outside its task tree. A read-only session asks no one,
/// so it is refused those reads rather than left waiting.
#[test]
fn a_read_that_needs_a_persons_approval_is_refused_unasked() {
    let peer = new_id();
    let script = Script::new(vec![calls(&[
        ("machine", "session_list", json!({"scope":"machine"})),
        ("outside", "session_read", json!({"session":peer})),
        ("tree", "session_list", json!({})),
    ])]);
    let fixture = Fixture::new(&script);
    let home = fixture.root.join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join("settings.json"),
        json!({"approvals":{"sessions":{"list_machine":"ask","read_outside_tree":"ask"}}})
            .to_string(),
    )
    .unwrap();
    let root = fixture.root.to_str().unwrap();
    fixture
        .manager
        .create(&peer, root, vec![], settings_for_test(), None)
        .unwrap();
    fixture.turn();
    for id in ["machine", "outside"] {
        fixture.refused(id);
    }
    fixture.asked_no_one();
    // its own tree needs no approval, so it still lists.
    let tree = fixture.result("tree");
    assert_eq!(tree["failed"], false, "{tree}");
    fixture.end();
}

#[test]
fn a_fork_of_a_read_only_session_is_read_only() {
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            text: "reviewed".into(),
            ..Default::default()
        },
        calls(&[(
            "write",
            "write_file",
            json!({"path":"written","content":"x"}),
        )]),
    ]);
    let fixture = Fixture::new(&script);
    fixture.turn();
    let boundary = fixture
        .session
        .events()
        .iter()
        .find(|e| e["message"]["text"] == "reviewed")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let fork = fixture
        .manager
        .fork(&fixture.session.id(), &new_id(), boundary)
        .unwrap();
    assert_eq!(
        fork.events()[0]["session"]["settings"]["permissions"],
        "read-only"
    );
    // and the mode is enforced there, not only recorded.
    fork.submit("client", input("now write")).unwrap();
    done(&fork);
    let refused = fork
        .events()
        .iter()
        .find(|e| text(&e["message"], "tool_call_id") == "write")
        .unwrap()["message"]
        .clone();
    assert_eq!(refused["failed"], true, "{refused}");
    assert!(text(&refused, "text").contains("not offered"), "{refused}");
    assert!(!fixture.root.join("written").exists());
    fixture.end();
}

#[test]
fn a_session_starts_in_each_permission_mode_and_no_other() {
    let (root, manager, _) = fixture(&Script::new(vec![]));
    for (mode, admitted) in [
        ("ask", true),
        ("full-access", true),
        ("read-only", true),
        ("", false),
        ("readonly", false),
    ] {
        let settings = Settings {
            permissions: mode.into(),
            ..settings_for_test()
        };
        let created = manager.create(&new_id(), root.to_str().unwrap(), vec![], settings, None);
        match created {
            Ok(session) => {
                assert!(admitted, "{mode:?}");
                let header = &session.events()[0]["session"];
                assert_eq!(header["settings"]["permissions"], mode);
                // a listing shows the mode without the private settings.
                let id = session.id();
                for row in [session.info(), manager.describe(&id).unwrap()] {
                    assert_eq!(row["permissions"], mode, "{row}");
                    assert!(row.get("settings").is_none(), "{row}");
                }
            }
            Err(error) => {
                assert!(!admitted, "{mode:?}: {error}");
                assert!(error.message.contains("read-only"), "{error}");
            }
        }
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_read_only_session_admits_only_read_only_children() {
    let (root, manager, parent) = fixture_as(Arc::new(Script::new(vec![])), read_only());
    let child = |call: &str, settings: Settings| {
        manager.create(
            &ev_protocol::child_id(&parent.id(), call),
            root.to_str().unwrap(),
            vec![],
            settings,
            Some(Parent {
                session: parent.id(),
                call: call.into(),
                machine: String::new(),
            }),
        )
    };
    for mode in ["ask", "full-access"] {
        let settings = Settings {
            permissions: mode.into(),
            ..settings_for_test()
        };
        let error = child(mode, settings).err().expect(mode);
        assert_eq!(error.code, ErrorCode::Invalid, "{error}");
        assert!(error.message.contains("read-only"), "{error}");
    }
    let admitted = child("inherits", read_only()).unwrap();
    assert_eq!(
        admitted.events()[0]["session"]["settings"]["permissions"],
        "read-only"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
