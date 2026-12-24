use super::*;
use crate::tests::{Script, done, input, wait};
use ev_protocol::assistants::{CreateAssistant, RenameAssistant, SaveAssistantInstructions};
use ev_protocol::model::{Message, ToolCall};
use std::sync::atomic::Ordering;

fn request(name: &str, project: Option<String>) -> CreateAssistant {
    CreateAssistant {
        id: NamedAssistantId::try_from(crate::new_id()).unwrap(),
        name: name.into(),
        project,
        instructions: format!("{name}-instructions"),
    }
}

fn named(manager: &Manager, id: &NamedAssistantId, limit: u64) -> Arc<Session> {
    manager
        .open_assistant_within(SERVER, id, "desk", Vec::new(), settings, limit)
        .unwrap()
}

#[test]
fn named_assistants_keep_identity_cwd_and_chapter_ownership_over_restart() {
    let fixture = fixture();
    let manager = &fixture.manager;
    let directory = fixture.root.join("project");
    fs::create_dir(&directory).unwrap();
    let first = request("A", Some(directory.to_str().unwrap().into()));
    let second = request("B", None);
    let saved = manager.create_assistant(&first).unwrap();
    manager.create_assistant(&second).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let a = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            barrier.wait();
            named(manager, &first.id, CHAPTER_BYTES)
        });
        barrier.wait();
        let a = named(manager, &first.id, CHAPTER_BYTES);
        assert!(Arc::ptr_eq(&a, &worker.join().unwrap()));
        a
    });
    let b = named(manager, &second.id, CHAPTER_BYTES);
    let default = get(manager, CHAPTER_BYTES);
    assert_ne!(a.id(), b.id());
    assert_ne!(a.cwd(), b.cwd());
    assert_eq!(
        std::path::Path::new(&a.cwd()),
        directory.canonicalize().unwrap()
    );
    assert_ne!(default.cwd(), b.cwd());
    assert!(!manager.shares_schedules(&a.id(), &default.id()));
    assert!(!manager.shares_schedules(&a.id(), &b.id()));
    let stored = manager
        .rename_assistant(
            &first.id,
            &RenameAssistant {
                revision: saved.revision,
                name: "A renamed".into(),
            },
        )
        .unwrap();
    assert_eq!(manager.create_assistant(&first).unwrap(), stored);
    let mut changed = first.clone();
    changed.name = "not a retry".into();
    assert!(manager.create_assistant(&changed).is_err());
    let a2 = named(manager, &first.id, 1);
    assert_eq!(a2.info()["assistant"]["previous"], a.id());
    assert_eq!(a2.info()["title"], "A renamed");
    assert!(a.is_closed());
    assert_eq!(
        manager.delete(&a.id()).unwrap_err().reason,
        Some("assistant")
    );
    assert_eq!(manager.get(&a.id()).unwrap().id(), a.id());
    assert_eq!(named(manager, &second.id, CHAPTER_BYTES).id(), b.id());
    assert!(manager.shares_schedules(&a.id(), &a2.id()));
    manager.shutdown().unwrap();
    let manager = open(&fixture.root);
    assert_eq!(named(&manager, &first.id, CHAPTER_BYTES).id(), a2.id());
    assert_eq!(named(&manager, &second.id, CHAPTER_BYTES).id(), b.id());
    assert_eq!(get(&manager, CHAPTER_BYTES).id(), default.id());
    fs::rename(&directory, fixture.root.join("old-project")).unwrap();
    fs::create_dir(&directory).unwrap();
    assert!(
        manager
            .open_assistant(SERVER, &first.id, "desk", Vec::new(), settings)
            .is_err()
    );
    assert!(manager.get(&a2.id()).unwrap().verify_workspace().is_err());
    manager.shutdown().unwrap();
}

#[test]
#[allow(clippy::too_many_lines)] // one conversation across two turns
fn named_assistants_freeze_prompt_sources_from_execution_until_completion() {
    let root = std::env::temp_dir().join(format!("ev-assistant-runtime-{}", crate::new_id()));
    fs::create_dir(&root).unwrap();
    let script = Script::default();
    let mut config = crate::tests::private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Manager::open(config).unwrap();
    let fixture = Fixture { root, manager };
    let manager = &fixture.manager;
    let project = fixture.root.join("repo");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("AGENTS.md"), "old project instruction").unwrap();
    let create = request("Custom", Some(project.to_str().unwrap().into()));
    let saved = manager.create_assistant(&create).unwrap();
    let chapter = named(manager, &create.id, CHAPTER_BYTES);
    script.reply(Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: "one".into(),
            name: "session_self".into(),
            arguments: json!({}),
        }],
        ..Default::default()
    });
    script.release.store(false, Ordering::Release);
    chapter.submit("desk", input("first")).unwrap();
    wait(|| script.requests().len() == 1);
    manager
        .save_assistant_instructions(
            &create.id,
            &SaveAssistantInstructions {
                revision: saved.revision,
                instructions: "new named instruction".into(),
            },
        )
        .unwrap();
    fs::write(project.join("AGENTS.md"), "new project instruction").unwrap();
    script.release.store(true, Ordering::Release);
    done(&chapter);
    assert_eq!(script.requests().len(), 2);
    for call in script.requests() {
        assert!(
            call.instructions.contains("old project instruction"),
            "{}",
            call.instructions
        );
        assert!(call.instructions.contains("Custom-instructions"));
        assert!(!call.tools.iter().any(|tool| matches!(
            tool.name.as_str(),
            "session_submit"
                | "session_answer"
                | "session_archive_preview"
                | "session_archive_apply"
                | "session_schedule"
        )));
        let update = call
            .tools
            .iter()
            .find(|tool| tool.name == "session_update")
            .unwrap();
        assert!(update.parameters["properties"].get("edits").is_none());
    }
    chapter.submit("desk", input("second")).unwrap();
    done(&chapter);
    let request = script.requests().pop().unwrap();
    assert!(request.instructions.contains("new named instruction"));
    assert!(request.instructions.contains("new project instruction"));
    let owner = lock(&chapter.inner);
    let prompts = owner
        .journal
        .records(0)
        .filter(|e| e["type"] == "prompt")
        .collect::<Vec<_>>();
    assert_eq!(
        prompts.len(),
        2,
        "unchanged sources deduplicate within a turn"
    );
    for (event, content) in prompts
        .iter()
        .zip(["Custom-instructions", "new named instruction"])
    {
        let sources = event["prompt"]["instruction_sources"].as_array().unwrap();
        let source = sources.last().unwrap();
        assert_eq!(source["text"], content);
        assert!(
            source["path"]
                .as_str()
                .unwrap()
                .ends_with(&format!("assistants/{}/AGENTS.md", create.id))
        );
    }
    assert_eq!(
        owner
            .state
            .view
            .prompt
            .as_ref()
            .unwrap()
            .instruction_sources
            .last()
            .unwrap()
            .text,
        "new named instruction"
    );
}
