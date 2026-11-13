//! The read-only permission mode: a session that observes and reports.
use super::*;

fn read_only() -> Settings {
    Settings {
        permissions: ev_protocol::PERMISSIONS_READ_ONLY.into(),
        ..settings_for_test()
    }
}

/// An extension tool with an effect, which counts the calls that reach it.
struct Acts(std::sync::atomic::AtomicUsize);
impl ev_tools::ToolExtension for Acts {
    fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
        vec![ev_protocol::model::ToolSpec {
            name: "act".into(),
            description: "changes something".into(),
            parameters: json!({"type":"object","properties":{}}),
        }]
    }
    fn effect(&self, call: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
        (call.name == "act").then(|| Ok(Some("act on the world".into())))
    }
    fn execute(&self, call: &ToolCall, _: &AtomicBool) -> Option<ev_tools::ToolResult> {
        (call.name == "act").then(|| {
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
}
impl Fixture {
    fn new(script: &Script) -> Self {
        let root = std::env::temp_dir().join(format!("ev-read-only-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let acts = Arc::new(Acts(std::sync::atomic::AtomicUsize::new(0)));
        let reports = Arc::new(Reports::default());
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(script.clone()));
        config.bugs = Some(crate::bugs::BugService::new(reports.clone()));
        config.memory = Some(Arc::new(
            ev_store::memory::Store::open(root.join("memory"), "here").unwrap(),
        ));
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
                read_only(),
                None,
            )
            .unwrap();
        Self {
            root,
            manager,
            session,
            acts,
            reports,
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
    for id in ["write", "edit", "run", "stop", "try", "act"] {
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
    // the model reads the refusals and the reads in its next request.
    assert_eq!(script.requests().len(), 2);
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
    for id in ["writes", "tries", "runs", "acts"] {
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
    assert_eq!(refused, 4);
    for path in ["written", "shell-ran"] {
        assert!(!fixture.root.join(path).exists(), "{path}");
    }
    assert_eq!(fixture.acts.0.load(Ordering::Acquire), 0);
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
