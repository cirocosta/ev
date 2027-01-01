use super::*;
use crate::tests::{Script, done, input, wait};
use ev_protocol::assistants::{
    AssistantLabels, CreateAssistant, RenameAssistant, SaveAssistantInstructions,
};
use ev_protocol::model::{Message, ToolCall};
use std::slice;
use std::sync::atomic::Ordering;

fn request(name: &str, project: Option<String>) -> CreateAssistant {
    CreateAssistant {
        id: NamedAssistantId::try_from(crate::new_id()).unwrap(),
        name: name.into(),
        project,
        instructions: format!("{name}-instructions"),
        labels: vec![],
    }
}

fn named(manager: &Manager, id: &NamedAssistantId, limit: u64) -> Arc<Session> {
    manager
        .open_assistant_within(SERVER, id, "desk", Vec::new(), settings, limit)
        .unwrap()
}

fn label_edit(revision: String, value: &str) -> AssistantLabels {
    AssistantLabels {
        revision,
        labels: serde_json::from_value(json!([{"key":"project","value":value}])).unwrap(),
    }
}

#[test]
fn ordinary_session_retries_do_not_open_assistant_chapters() {
    let fixture = fixture();
    let manager = &fixture.manager;
    let chapter = get(manager, CHAPTER_BYTES);
    let retry = ev_protocol::CreateSession {
        id: chapter.id().clone(),
        general: true,
        ..Default::default()
    };
    assert!(manager.existing_create(&retry, "").is_err());
    assert!(
        manager
            .create_general(&retry.id, vec![], settings().unwrap(), None)
            .is_err()
    );
    assert_eq!(get(manager, CHAPTER_BYTES).id(), chapter.id());
}

#[test]
fn damaged_primary_labels_do_not_hide_named_assistants() {
    let fixture = fixture();
    let manager = &fixture.manager;
    let profile = manager.create_assistant(&request("A", None)).unwrap();
    let path = fixture.root.join("config/assistants/primary.json");
    fs::write(&path, b"{").unwrap();
    let catalog = manager.assistant_catalog().unwrap();
    assert_eq!(catalog.named[0].config, profile);
    assert_eq!(json!(catalog.primary), Value::Null);
    assert!(
        manager
            .set_primary_assistant_labels(label_edit("old".into(), "x"))
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), b"{");
    fs::remove_file(path).unwrap();
    assert!(!json!(manager.assistant_catalog().unwrap().primary).is_null());
}

#[test]
fn profile_labels_survive_rollover_and_restart_without_changing_workspace_or_control() {
    let fixture = fixture();
    let manager = &fixture.manager;
    let project = fixture.root.join("project");
    fs::create_dir(&project).unwrap();
    let create = request("A", Some(project.to_str().unwrap().into()));
    let named_config = manager.create_assistant(&create).unwrap();
    let first = named(manager, &create.id, CHAPTER_BYTES);
    let primary = get(manager, CHAPTER_BYTES);
    first.claim("other").unwrap();
    primary.claim("other").unwrap();
    let before = (first.events(), primary.events());
    let catalog = manager.assistant_catalog().unwrap();
    let saved = manager
        .set_assistant_labels(&create.id, label_edit(named_config.revision, "backend"))
        .unwrap();
    let primary_saved = manager
        .set_primary_assistant_labels(label_edit(catalog.primary.unwrap().revision, "personal"))
        .unwrap();
    assert_eq!(saved.project, named_config.project);
    assert_eq!(saved.instructions, create.instructions);
    assert_eq!(before, (first.events(), primary.events()));
    assert_eq!(lock(&first.inner).controller, "other");
    assert_eq!(lock(&primary.inner).controller, "other");

    let next = named(manager, &create.id, 1);
    let primary_next = get(manager, 1);
    assert_eq!(next.info()["assistant"]["previous"], first.id());
    assert_eq!(primary_next.info()["assistant"]["previous"], primary.id());
    assert_eq!(next.cwd(), first.cwd());
    manager.shutdown().unwrap();

    let manager = open(&fixture.root);
    let catalog = manager.assistant_catalog().unwrap();
    assert_eq!(catalog.primary, Some(primary_saved));
    assert_eq!(catalog.named[0].config, saved);
    assert_eq!(catalog.named[0].current.as_ref().unwrap()["id"], next.id());
    assert_eq!(manager.loaded_infos(), [] as [Value; 0]);
    assert_eq!(manager.create_assistant(&create).unwrap(), saved);
    let mut changed = create;
    changed.labels = saved.labels;
    assert!(manager.create_assistant(&changed).is_err());
    manager.shutdown().unwrap();
}

fn one_wins<T: Send>(
    first: impl FnOnce() -> Result<T> + Send,
    second: impl FnOnce() -> Result<T>,
) -> T {
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            barrier.wait();
            first()
        });
        barrier.wait();
        let other = second();
        match (worker.join().unwrap(), other) {
            (Ok(saved), Err(stale)) | (Err(stale), Ok(saved)) => {
                assert_eq!(stale.reason, Some("assistant_revision_mismatch"));
                saved
            }
            _ => panic!("exactly one write must win at a shared revision"),
        }
    })
}

#[test]
fn profile_labels_share_revision_checks_with_other_edits() {
    let fixture = fixture();
    let manager = &fixture.manager;
    let profile = manager.create_assistant(&request("A", None)).unwrap();
    let revision = manager
        .assistant_catalog()
        .unwrap()
        .primary
        .unwrap()
        .revision;
    let primary = one_wins(
        || manager.set_primary_assistant_labels(label_edit(revision.clone(), "a")),
        || manager.set_primary_assistant_labels(label_edit(revision.clone(), "b")),
    );
    let named = one_wins(
        || manager.set_assistant_labels(&profile.id, label_edit(profile.revision.clone(), "a")),
        || {
            manager.rename_assistant(
                &profile.id,
                &RenameAssistant {
                    revision: profile.revision.clone(),
                    name: "Renamed".into(),
                },
            )
        },
    );
    let catalog = manager.assistant_catalog().unwrap();
    assert_eq!(catalog.primary, Some(primary));
    assert_eq!(catalog.named[0].config, named);
    assert_eq!(manager.list_shared().unwrap(), [] as [Arc<Value>; 0]);
}

#[test]
fn only_the_same_named_assistant_can_reach_earlier_shells() {
    let fixture = fixture();
    let manager = &fixture.manager;
    let a = manager.create_assistant(&request("A", None)).unwrap().id;
    let b = manager.create_assistant(&request("B", None)).unwrap().id;
    let first = named(manager, &a, CHAPTER_BYTES);
    let shell = |session: &Arc<Session>, arguments| {
        session.toolset().execute(
            &ToolCall {
                id: "test".into(),
                name: "shell".into(),
                arguments,
            },
            &false.into(),
        )
    };
    assert!(!shell(&first, json!({"command":"exec sleep 60","yield_ms":0})).failed);
    let next = named(manager, &a, 1);
    let _ = named(manager, &b, CHAPTER_BYTES);
    let other = named(manager, &b, 1);
    let stop = json!({"action":"stop","id":"1:sh1"});
    assert!(shell(&other, stop.clone()).failed);
    assert_eq!(shell(&other, json!({"action":"list"})).text, "[]");
    assert_eq!(first.running_shells(), 1);
    assert!(
        shell(&next, json!({"action":"list"}))
            .text
            .contains("1:sh1")
    );
    let first_id = first.id();
    drop(first);
    assert!(
        !manager
            .unload_idle(std::time::Duration::ZERO)
            .contains(&first_id)
    );
    manager.shutdown().unwrap();
    let events = crate::Journal::snapshot(&manager.path(&first_id)).unwrap();
    assert_eq!(events.last().unwrap()["shell_lifecycle"]["phase"], "exited");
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

/// A provider without its own compaction gets a summary request, whose
/// prompt a named assistant records like any other it sends.
#[test]
fn a_named_assistant_compacts_with_a_summary_and_goes_on() {
    let root = std::env::temp_dir().join(format!("ev-assistant-compact-{}", crate::new_id()));
    fs::create_dir(&root).unwrap();
    let script = Script::default();
    let mut config = crate::tests::private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Manager::open(config.clone()).unwrap();
    let mut fixture = Fixture { root, manager };
    let create = request("Custom", None);
    fixture.manager.create_assistant(&create).unwrap();
    let chapter = named(&fixture.manager, &create.id, CHAPTER_BYTES);
    let say = |text: &str| {
        script.reply(Message {
            role: "assistant".into(),
            text: text.into(),
            ..Default::default()
        });
    };
    for turn in ["one", "two", "three"] {
        say(turn);
        chapter.submit("desk", input(turn)).unwrap();
        done(&chapter);
    }
    *lock(&script.failure) = Some(ev_provider::Error::ContextLimit("full".into()));
    say("the summary");
    say("the answer");
    chapter.submit("desk", input("four")).unwrap();
    done(&chapter);

    let events = chapter.events();
    let end = events.iter().rfind(|e| e["type"] == "turn.end").unwrap();
    assert_eq!(end["turn_end"]["status"], "done", "{end}");
    let last = events.iter().rfind(|e| e["type"] == "message").unwrap();
    assert_eq!(last["message"]["text"], "the answer");
    let checkpoint = events.iter().find(|e| e["type"] == "compact").unwrap();
    assert_eq!(checkpoint["compact"]["summary"], "the summary");
    let requests = script.requests();
    let [summary, answer] = &requests[requests.len() - 2..] else {
        panic!("{} requests", requests.len());
    };
    assert!(answer.instructions.contains("Custom-instructions"));
    // what each request sent is what the journal says it sent.
    let prompts: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "prompt")
        .map(|e| (&e["prompt"]["scope"], &e["prompt"]["instructions"]))
        .collect();
    assert_eq!(
        prompts,
        [
            (&json!("system"), &json!(answer.instructions)),
            (&json!("compaction-summary"), &json!(summary.instructions)),
            (&json!("system"), &json!(answer.instructions)),
        ]
    );

    // the summary's record is its fixed text: neither the conversation
    // nor the assistant's own instructions go into it.
    let recorded = events
        .iter()
        .map(|e| &e["prompt"])
        .find(|prompt| prompt["scope"] == "compaction-summary")
        .unwrap();
    assert_eq!(
        *recorded,
        json!({
            "turn":end["turn_end"]["id"],"scope":"compaction-summary",
            "instructions":summary.instructions,"tools":[],
        })
    );
    assert!(!summary.instructions.contains("Custom-instructions"));

    // the journal opens again.
    let id = chapter.id();
    drop(chapter);
    fixture.manager.shutdown().unwrap();
    fixture.manager = Manager::open(config.clone()).unwrap();
    assert_eq!(
        fixture.manager.get(&id).unwrap().events()[..events.len()],
        events
    );

    // an ev that doesn't know a scope refuses the journal and leaves it.
    fixture.manager.shutdown().unwrap();
    let path = fixture.manager.path(&id);
    let later = fs::read_to_string(&path)
        .unwrap()
        .replace("compaction-summary", "a-later-scope");
    fs::write(&path, &later).unwrap();
    fixture.manager = Manager::open(config).unwrap();
    let refused = fixture.manager.get(&id).err().unwrap();
    assert!(
        refused.message.contains("invalid prompt scope"),
        "{refused}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), later);
}

/// Claude refuses the third turn and summarizes the earlier conversation.
fn claude_summary(replace_project: bool) -> (Fixture, Vec<Value>) {
    use std::os::unix::fs::PermissionsExt as _;
    let root = std::env::temp_dir().join(format!("ev-assistant-claude-{}", crate::new_id()));
    fs::create_dir(&root).unwrap();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let executable = root.join("claude");
    fs::write(&executable, r#"#!/bin/sh
set -eu
IFS= read -r initialize
printf '%s\n' '{"type":"control_response","response":{"request_id":"ev-initialize","subtype":"success"}}'
IFS= read -r request
if test -n "${CLAUDE_CODE_MAX_OUTPUT_TOKENS:-}"; then
  rm "$ROOT/full"
  if test -f "$ROOT/replace"; then
    mv "$ROOT/project" "$ROOT/old"
    mkdir "$ROOT/project"
  fi
  printf '%s\n' '{"type":"system","subtype":"api_retry","attempt":1,"max_retries":10,"retry_delay_ms":100,"error_status":429}'
  printf '%s\n' '{"type":"system","subtype":"api_retry","attempt":2,"max_retries":10,"retry_delay_ms":200,"error_status":429}'
elif test -f "$ROOT/full"; then
  printf '%s\n' '{"type":"result","subtype":"success","is_error":true,"terminal_reason":"prompt_too_long","usage":{"input_tokens":7}}'
  exit
else
  : > ran
fi
printf '%s\n' '{"type":"assistant","message":{"id":"m","role":"assistant","content":[{"type":"text","text":"answer"}]}}'
printf '%s\n' '{"type":"result","subtype":"success","usage":{"input_tokens":3}}'
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = crate::tests::private_config(root.join("sessions"));
    config.claude_executable = Some(executable);
    let manager = Manager::open(config).unwrap();
    let fixture = Fixture { root, manager };
    let create = request("Custom", Some(project.to_str().unwrap().into()));
    let manager = &fixture.manager;
    manager.create_assistant(&create).unwrap();
    let settings = manager
        .config
        .provider
        .store()
        .session_settings("claude", "claude-sonnet-5-5", "medium")
        .unwrap();
    let environment = vec![
        "PATH=/usr/bin:/bin".into(),
        format!("ROOT={}", fixture.root.display()),
    ];
    let chapter = manager
        .open_assistant(SERVER, &create.id, "desk", environment, || Ok(settings))
        .unwrap();
    for turn in ["one", "two"] {
        chapter.submit("desk", input(turn)).unwrap();
        done(&chapter);
    }
    if replace_project {
        fs::write(fixture.root.join("replace"), "").unwrap();
    }
    fs::write(fixture.root.join("full"), "").unwrap();
    chapter.submit("desk", input("three")).unwrap();
    done(&chapter);
    (fixture, chapter.events())
}

#[test]
fn claude_summary_rechecks_the_named_project_before_resuming() {
    let (fixture, events) = claude_summary(true);
    assert!(fixture.root.join("old/ran").exists());
    assert!(!fixture.root.join("project/ran").exists());
    let end = events.iter().rfind(|e| e["type"] == "turn.end").unwrap();
    assert_eq!(end["turn_end"]["status"], "error", "{end}");
    assert!(
        text(&end["turn_end"], "error").contains("assistant project directory"),
        "{end}"
    );
    assert_eq!(end["turn_end"]["usage"]["input_tokens"], 7 + 3);
}

#[test]
fn claude_summary_records_only_the_prompts_sent() {
    let (_fixture, events) = claude_summary(false);
    let end = events.iter().rfind(|e| e["type"] == "turn.end").unwrap();
    assert_eq!(end["turn_end"]["status"], "done", "{end}");
    assert_eq!(end["turn_end"]["usage"]["input_tokens"], 7 + 3 + 3);
    let scopes: Vec<_> = events
        .iter()
        .filter_map(|e| e.get("prompt"))
        .map(|p| text(p, "scope"))
        .collect();
    assert_eq!(
        scopes,
        ["claude-system", "compaction-summary", "claude-system"]
    );
}

#[test]
fn claude_summary_records_retries_and_wait_time() {
    let (_fixture, events) = claude_summary(false);
    let attempt = events
        .iter()
        .find(|e| e["compact_attempt"]["phase"] == "finished")
        .unwrap();
    let call = &attempt["compact_attempt"]["call"];
    assert_eq!(call["usage"]["input_tokens"], 3, "{call}");
    assert_eq!(call["retries"], 2, "{call}");
    assert_eq!(call["retry_wait_ms"], 300, "{call}");
}

#[test]
fn an_unreadable_assistant_does_not_hide_the_others() {
    use std::os::unix::fs::PermissionsExt as _;
    let fixture = fixture();
    let manager = &fixture.manager;
    let broken = CreateAssistant {
        id: NamedAssistantId::try_from("b".repeat(32)).unwrap(),
        ..request("Broken", None)
    };
    let healthy = CreateAssistant {
        id: NamedAssistantId::try_from("a".repeat(32)).unwrap(),
        ..request("Healthy", None)
    };
    manager.create_assistant(&broken).unwrap();
    manager.create_assistant(&healthy).unwrap();
    let listed = || {
        manager
            .assistant_catalog()
            .unwrap()
            .named
            .into_iter()
            .map(|entry| entry.config.id)
            .collect::<Vec<_>>()
    };
    let both = [healthy.id.clone(), broken.id.clone()];
    assert_eq!(listed(), both);

    // what an editor, a sync tool or a stray chmod leaves behind.
    let directory = fixture
        .root
        .join("config/assistants")
        .join(broken.id.as_str());
    let (instructions, manifest) = (
        directory.join("AGENTS.md"),
        directory.join("assistant.json"),
    );
    let kept = (
        fs::read(&instructions).unwrap(),
        fs::read(&manifest).unwrap(),
    );
    let mode = |mode| fs::set_permissions(&directory, fs::Permissions::from_mode(mode)).unwrap();
    let damages: [(&str, &dyn Fn()); 4] = [
        ("open directory", &|| mode(0o755)),
        ("oversized instructions", &|| {
            fs::write(&instructions, vec![b'x'; (64 << 10) + 1]).unwrap();
        }),
        ("missing instructions", &|| {
            fs::remove_file(&instructions).unwrap();
        }),
        ("torn manifest", &|| fs::write(&manifest, b"{").unwrap()),
    ];
    for (case, damage) in damages {
        damage();
        assert_eq!(listed(), slice::from_ref(&healthy.id), "{case}");
        // skipping it in the list does not make it usable.
        assert!(
            manager
                .open_assistant(SERVER, &broken.id, "desk", Vec::new(), settings)
                .is_err(),
            "{case}"
        );
        mode(0o700);
        fs::write(&instructions, &kept.0).unwrap();
        fs::write(&manifest, &kept.1).unwrap();
        assert_eq!(listed(), both, "{case} repaired");
    }
}

/// The reasons already logged are those of the assistants that still fail.
#[test]
fn a_deleted_or_repaired_assistant_leaves_no_logged_reason() {
    use std::collections::HashSet;
    use std::os::unix::fs::PermissionsExt as _;
    let fixture = fixture();
    let manager = &fixture.manager;
    let requests = ["Deleted", "Repaired", "Still broken"].map(|name| request(name, None));
    let root = fixture.root.join("config/assistants");
    let directory = |at: usize| root.join(requests[at].id.as_str());
    let mode = |at, mode| {
        fs::set_permissions(directory(at), fs::Permissions::from_mode(mode)).unwrap();
    };
    for (at, request) in requests.iter().enumerate() {
        manager.create_assistant(request).unwrap();
        mode(at, 0o755);
    }
    let logged = || {
        let listed = manager.assistant_catalog().unwrap().named.len();
        let reasons = lock(&manager.assistant_catalog);
        let ids: HashSet<_> = reasons.keys().cloned().collect();
        (listed, ids)
    };
    let all = HashSet::from(
        requests
            .clone()
            .map(|request| AssistantId::Named(request.id)),
    );
    assert_eq!(logged(), (0, all.clone()));
    assert_eq!(logged(), (0, all), "a poll keeps them, to log each once");

    fs::remove_dir_all(directory(0)).unwrap();
    mode(1, 0o700);
    assert_eq!(
        logged(),
        (
            1,
            HashSet::from([AssistantId::Named(requests[2].id.clone())])
        )
    );

    // with no assistants at all, none fails.
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(logged(), (0, HashSet::new()));
}
