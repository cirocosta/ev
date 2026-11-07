use super::*;
use std::sync::Weak;

const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
struct Camera(Weak<Session>);
impl ev_tools::ToolExtension for Camera {
    fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
        vec![ev_protocol::model::ToolSpec {
            name: "snap".into(),
            description: "Owned attachment fixture.".into(),
            parameters: json!({"type":"object","properties":{"name":{"type":"string"}}}),
        }]
    }
    fn effect(&self, call: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
        (call.name == "snap").then_some(Ok(None))
    }
    fn execute(&self, call: &ToolCall, cancel: &AtomicBool) -> Option<ev_tools::ToolResult> {
        if call.name != "snap" {
            return None;
        }
        let session = self.0.upgrade()?;
        assert!(
            session.events().iter().any(
                |e| e["type"] == "codemode.call" && e["codemode_call"]["call"]["id"] == call.id
            )
        );
        let name = call.arguments["name"].as_str().unwrap();
        let mut image = GIF.to_vec();
        image[13] = name.as_bytes()[0];
        let mut attachment: ev_protocol::model::Attachment =
            serde_json::from_value(session.put_blob(&image).unwrap()).unwrap();
        attachment.name = name.into();
        if name == "cancel" {
            cancel.store(true, Ordering::Release);
        }
        Some(ev_tools::ToolResult {
            text: "nested image evidence".into(),
            failed: name == "fail",
            attachments: vec![attachment],
            ..Default::default()
        })
    }
}
fn camera_fixture(script: &Script) -> (PathBuf, Manager, Arc<Session>) {
    let root = std::env::temp_dir().join(format!("ev-attachments-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    config.tool_extensions = Some(Arc::new(|session: &Session| {
        vec![Arc::new(Camera(session.me.clone())) as Arc<dyn ev_tools::ToolExtension>]
    }));
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            Vec::new(),
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    (root, manager, session)
}
fn selected_program(source: &str, policy: Option<&str>) -> Message {
    let mut message = program("outer", source);
    if let Some(policy) = policy {
        message.tool_calls[0].arguments["attachments"] = policy.into();
    }
    message
}
fn names(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect()
}

#[test]
fn attachment_policy_selects_outer_context_without_erasing_nested_blobs() {
    let source = r#"(do (call "snap" {"name":"A"}) (call "snap" {"name":"B"}) (call "snap" {"name":"C"}) 3)"#;
    for (policy, expected) in [
        (None, vec!["A", "B", "C"]),
        (Some("all"), vec!["A", "B", "C"]),
        (Some("last"), vec!["C"]),
        (Some("none"), vec![]),
    ] {
        let script = Script::new(vec![selected_program(source, policy)]);
        let (root, manager, session) = camera_fixture(&script);
        session.submit("client", input("observe images")).unwrap();
        done(&session);
        let result = outer(&session, "outer");
        assert_eq!(result["failed"], false, "{result}");
        assert_eq!(names(&result["attachments"]), expected);
        assert!(!text(&result, "text").contains("omitted"));
        let events = session.events();
        let nested: Vec<_> = events
            .iter()
            .filter(|e| e["type"] == "codemode.result")
            .collect();
        assert_eq!(nested.len(), 3);
        let mut refs = std::collections::HashSet::new();
        for (event, expected_name) in nested.iter().zip(["A", "B", "C"]) {
            let image = &event["codemode_result"]["attachments"][0];
            assert_eq!(image["name"], expected_name);
            assert_eq!(image["width"], 1);
            assert_eq!(image["height"], 1);
            let reference = image["ref"].as_str().unwrap();
            refs.insert(reference);
            let bytes = session.blob(reference).unwrap();
            assert_eq!(bytes[13], expected_name.as_bytes()[0]);
        }
        assert_eq!(refs.len(), 3);
        let requests = lock(&script.requests);
        let followup = &requests[1];
        let outer_message = followup
            .messages
            .iter()
            .find(|m| m.tool_call_id == "outer")
            .unwrap();
        assert_eq!(
            serde_json::to_value(&outer_message.attachments).unwrap(),
            result["attachments"]
        );
        assert!(
            !serde_json::to_string(
                &followup
                    .messages
                    .iter()
                    .map(|message| &**message)
                    .collect::<Vec<_>>()
            )
            .unwrap()
            .contains("nested image evidence")
        );
        drop(requests);
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn attachment_selection_on_failure_keeps_only_successful_nested_evidence() {
    for policy in ["all", "last", "none"] {
        for stop in ["tool", "evaluator", "cancel"] {
            let source = match stop {
                "tool" => {
                    r#"(do (call "snap" {"name":"A"}) (call "snap" {"name":"fail"}) (call "snap" {"name":"C"}))"#
                }
                "cancel" => {
                    r#"(do (call "snap" {"name":"A"}) (call "snap" {"name":"cancel"}) (call "snap" {"name":"C"}))"#
                }
                _ => {
                    r#"(do (call "snap" {"name":"A"}) (get {} "missing") (call "snap" {"name":"C"}))"#
                }
            };
            let script = Script::new(vec![selected_program(source, Some(policy))]);
            let (root, manager, session) = camera_fixture(&script);
            session.submit("client", input("stop after image")).unwrap();
            done(&session);
            let result = outer(&session, "outer");
            assert_eq!(result["failed"], true, "{policy}/{stop}: {result}");
            assert!(text(&result, "text").contains("no started call could have had an effect"));
            let expected = match (policy, stop) {
                ("none", _) => vec![],
                ("all", "cancel") => vec!["A", "cancel"],
                ("last", "cancel") => vec!["cancel"],
                _ => vec!["A"],
            };
            assert_eq!(names(&result["attachments"]), expected, "{policy}/{stop}");
            let nested: Vec<_> = session
                .events()
                .into_iter()
                .filter(|e| e["type"] == "codemode.result")
                .collect();
            let started = if stop == "evaluator" { 1 } else { 2 };
            let completed = if stop == "cancel" { 2 } else { 1 };
            assert!(
                text(&result, "text").contains(&format!("started={started} completed={completed}")),
                "{policy}/{stop}: {result}"
            );
            assert_eq!(nested.len(), started);
            for event in nested {
                let attachment = &event["codemode_result"]["attachments"][0];
                assert_eq!(
                    event["codemode_result"]["failed"],
                    attachment["name"] == "fail"
                );
                assert_ne!(attachment["name"], "C");
                assert!(session.blob(attachment["ref"].as_str().unwrap()).is_ok());
            }
            manager.shutdown().unwrap();
            fs::remove_dir_all(root).unwrap();
        }
    }
}

#[test]
fn invalid_attachment_policy_starts_no_nested_effect() {
    let message = selected_program(
        r#"(call "write_file" {"path":"must-not-exist","content":"effect"})"#,
        Some("invalid"),
    );
    let script = Script::new(vec![message]);
    let (root, manager, session) = camera_fixture(&script);
    session.submit("client", input("invalid policy")).unwrap();
    done(&session);
    let result = outer(&session, "outer");
    assert_eq!(result["failed"], true);
    assert!(text(&result, "text").contains("no nested tools were started"));
    assert!(
        !session
            .events()
            .iter()
            .any(|e| e["type"] == "codemode.call" || e["type"] == "approval")
    );
    assert!(!root.join("must-not-exist").exists());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
