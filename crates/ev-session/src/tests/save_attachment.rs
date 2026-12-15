use super::*;

pub(super) const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";

pub(super) fn attached_input(session: &Session, bytes: &[u8]) -> (Input, String) {
    let stored = session.put_blob(bytes).unwrap();
    let reference = text(&stored, "ref").to_owned();
    let mut request = input("save this image");
    request.attachments = vec![ev_protocol::Attachment {
        reference: reference.clone(),
        name: "clipboard.png".into(),
        ..Default::default()
    }];
    (request, reference)
}

fn call(reference: &str, path: &str) -> ToolCall {
    ToolCall {
        id: "save-attachment".into(),
        name: "save_attachment".into(),
        arguments: json!({"ref":reference,"path":path}),
    }
}

#[test]
fn save_attachment_uses_retained_human_delivery_and_fork_local_bytes() {
    let (root, manager, session) = fixture(&Script::default());
    let (mut request, reference) = attached_input(&session, GIF);
    let mut other_gif = GIF.to_vec();
    other_gif[16] = 0x80;
    let (other_request, other_reference) = attached_input(&session, &other_gif);
    request.attachments.extend(other_request.attachments);
    let mut undelivered_gif = other_gif.clone();
    undelivered_gif[17] = 0x80;
    let (_, undelivered_reference) = attached_input(&session, &undelivered_gif);
    let tools = session.toolset();
    let cancel = AtomicBool::new(false);
    let target = call(&reference, "docs/images/a.png");
    let saved = root.join("docs/images/a.gif");
    fs::create_dir_all(saved.parent().unwrap()).unwrap();
    assert!(
        tools.execute(&target, &cancel).failed,
        "upload is not delivery"
    );
    session.submit("client", request).unwrap();
    done(&session);
    assert!(!saved.exists(), "submit must not export files");
    {
        let mut owner = lock(&session.inner);
        let start = owner.state.message_records().len();
        session
            .append(
                &mut owner,
                "compact",
                "compact",
                json!({"start":start,"summary":"earlier work"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    let result = tools.execute(&target, &cancel);
    assert!(!result.failed, "{}", result.text);
    let result: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(
        result,
        json!({"path":"docs/images/a.gif","mime":"image/gif","size":GIF.len(),"ref":reference})
    );
    assert_eq!(fs::read(&saved).unwrap(), GIF);
    assert_eq!(session.blob(&reference).unwrap(), GIF);
    let result = tools.execute(&call(&other_reference, "docs/images/b.png"), &cancel);
    assert!(!result.failed, "{}", result.text);
    assert_eq!(fs::read(root.join("docs/images/b.gif")).unwrap(), other_gif);
    assert_eq!(session.blob(&other_reference).unwrap(), other_gif);
    assert!(tools.execute(&target, &cancel).failed, "existing target");
    let undelivered = call(&undelivered_reference, "undelivered");
    let result = tools.execute(&undelivered, &cancel);
    assert!(
        result.failed && result.text.contains("delivered human input"),
        "{}",
        result.text
    );

    let source = text(&session.info(), "id").to_owned();
    let boundary = session
        .events()
        .iter()
        .rfind(|event| event["type"] == "message")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let fork = manager.fork(&source, &new_id(), boundary).unwrap();
    fs::remove_file(session.blob_directory().join(&reference)).unwrap();
    let absent = call(&reference, "absent");
    assert!(tools.execute(&absent, &cancel).failed);
    assert!(!root.join("absent.gif").exists());
    let fork_copy = call(&reference, "from-fork");
    let result = fork.toolset().execute(&fork_copy, &cancel);
    assert!(!result.failed, "{}", result.text);
    assert_eq!(fs::read(root.join("from-fork.gif")).unwrap(), GIF);
    fs::write(fork.blob_directory().join(&reference), b"corrupt").unwrap();
    assert!(fork.toolset().execute(&absent, &cancel).failed);
    assert!(!root.join("absent.gif").exists());
    let mut config = (*manager.config).clone();
    config.bugs = None;
    manager.shutdown().unwrap();
    drop(manager);
    let manager = Manager::open(config).unwrap();
    let replayed = manager.get(&source).unwrap();
    let result = replayed
        .toolset()
        .execute(&call(&other_reference, "after-replay"), &cancel);
    assert!(!result.failed, "{}", result.text);
    assert_eq!(fs::read(root.join("after-replay.gif")).unwrap(), other_gif);
    assert!(replayed.blob(&undelivered_reference).is_ok());
    let result = replayed.toolset().execute(&undelivered, &cancel);
    assert!(
        result.failed && result.text.contains("delivered human input"),
        "{}",
        result.text
    );
    assert!(!root.join("undelivered.gif").exists());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn save_attachment_refuses_discovered_cwd_swap_between_verify_and_pin() {
    check_workspace_swap(false);
}

#[test]
fn save_attachment_refuses_managed_root_swap_between_verify_and_pin() {
    check_workspace_swap(true);
}

fn check_workspace_swap(managed: bool) {
    use ev_store::project::{Definition, recipe_key};
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _, symlink};

    let (scratch, manager, _) = fixture(&Script::default());
    let owner = new_id();
    let intent = manager
        .provisioner()
        .unwrap()
        .intent(
            &owner,
            "sample",
            &Definition {
                repository: "https://github.com/example/sample.git".into(),
                base_branch: "main".into(),
            },
            &"a".repeat(64),
            None,
        )
        .unwrap();
    let root = Path::new(&intent.path);
    let cwd = if managed {
        root.to_path_buf()
    } else {
        root.join("nested")
    };
    let detached = scratch.join("detached");
    let outside = scratch.join("outside");
    let commit = "b".repeat(40);
    let recipe = recipe_key(&intent, &commit);
    for dir in [
        root.join(".git/objects"),
        root.join(".git/refs"),
        cwd.clone(),
        outside.clone(),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    let mut owner_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(root.join(".git/ev-owner.json"))
        .unwrap();
    owner_file
        .set_permissions(fs::Permissions::from_mode(0o600))
        .unwrap();
    owner_file
        .write_all(
            json!({"kind":"workspace","id":owner,"request":intent.request_hash,
                "endpoint":intent.endpoint,"commit":commit,"recipe":recipe})
            .to_string()
            .as_bytes(),
        )
        .unwrap();
    let owning_session = manager
        .write_new(
            &owner,
            json!({"id":owner,"cwd":root,
        "workspace":intent,"settings":settings_for_test()}),
            Vec::new(),
        )
        .unwrap();
    append_event(
        &owning_session,
        "workspace_base",
        "workspace_base",
        json!({"commit":commit,"recipe_key":recipe}),
    );
    append_event(
        &owning_session,
        "workspace_ready",
        "workspace_ready",
        json!({"id":owner,"path":root,"branch":intent.branch,"commit":commit}),
    );
    let discovered = if managed {
        manager.insert_loaded(&owner, &owning_session);
        owning_session
    } else {
        let id = new_id();
        let session = manager
            .write_new(
                &id,
                json!({"id":id,"cwd":cwd,
            "discovery":{"owner":owner,"root":root,"repository":intent.repository},
            "settings":settings_for_test()}),
                Vec::new(),
            )
            .unwrap();
        manager.insert_loaded(&id, &session);
        session
    };
    assert!(discovered.attachment_root.get().is_none());
    discovered.verify_workspace().unwrap();
    let (request, reference) = attached_input(&discovered, GIF);
    discovered.submit("client", request).unwrap();
    done(&discovered);

    let tool = crate::save_attachment::SaveAttachment::new(&discovered);
    let call = call(&reference, "saved.png");
    let cancel = AtomicBool::new(false);
    let mut swapped = false;
    let result = tool.save(&call, &cancel, || {
        fs::rename(&cwd, &detached).unwrap();
        symlink(&outside, &cwd).unwrap();
        swapped = true;
    });
    assert!(
        swapped,
        "save failed before the swap: {:?}",
        result.as_ref().err()
    );
    assert!(
        !outside.join("saved.gif").exists(),
        "saved outside the workspace"
    );
    assert!(result.is_err());
    assert!(!detached.join("saved.gif").exists());
    assert!(discovered.attachment_root.get().is_none());

    fs::remove_file(&cwd).unwrap();
    fs::rename(&detached, &cwd).unwrap();
    let result = tool.save(&call, &cancel, || {
        fs::rename(&cwd, &detached).unwrap();
        fs::create_dir(&cwd).unwrap();
    });
    assert!(
        result.is_err(),
        "a replacement directory must not be pinned"
    );
    assert!(!cwd.join("saved.gif").exists());
    assert!(!detached.join("saved.gif").exists());
    fs::remove_dir(&cwd).unwrap();
    fs::rename(&detached, &cwd).unwrap();
    tool.save(&call, &cancel, || {}).unwrap();
    assert_eq!(fs::read(cwd.join("saved.gif")).unwrap(), GIF);
    manager.shutdown().unwrap();
    fs::remove_dir_all(scratch).unwrap();
}

#[test]
fn save_attachment_rejects_queued_tool_only_and_foreign_refs() {
    let (root, manager, session) = fixture(&Script::default());
    let foreign = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            Vec::new(),
            settings_for_test(),
            None,
        )
        .unwrap();
    let (foreign_input, foreign_ref) = attached_input(&foreign, GIF);
    foreign.submit("client", foreign_input).unwrap();
    done(&foreign);
    let tools = session.toolset();
    let cancel = AtomicBool::new(false);
    let reject = |reference: &str| {
        let result = tools.execute(&call(reference, "rejected"), &cancel);
        assert!(
            result.failed && result.text.contains("delivered human input"),
            "{}",
            result.text
        );
        assert!(!root.join("rejected.gif").exists());
    };
    reject(&foreign_ref);

    let stored = session.put_blob(GIF).unwrap();
    for (kind, field, data) in [
        ("turn.start", "turn_start", json!({"id":"camera-turn"})),
        (
            "message",
            "message",
            json!({"role":"assistant","tool_calls":[{
                "id":"screenshot","name":"camera","arguments":{}
            }]}),
        ),
        (
            "message",
            "message",
            json!({"role":"tool","tool_call_id":"screenshot","attachments":[stored]}),
        ),
        (
            "turn.end",
            "turn_end",
            json!({"id":"camera-turn","status":"done"}),
        ),
    ] {
        append_event(&session, kind, field, data);
    }
    reject(&foreign_ref);

    let mut other_gif = GIF.to_vec();
    other_gif[16] = 0x80;
    let (queued, reference) = attached_input(&session, &other_gif);
    // append the queued input without starting the delivery worker.
    append_event(&session, "input", "input", json!(queued));
    assert_eq!(lock(&session.inner).state.queue()[0].id, queued.id);
    reject(&reference);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn save_attachment_obeys_direct_and_nested_permissions() {
    for (permissions, nested, approved) in [
        ("ask", false, true),
        ("ask", true, false),
        ("read-only", false, false),
        ("read-only", true, false),
        ("full-access", true, true),
    ] {
        let script = Script::default();
        let (root, manager, session) = fixture_as(
            Arc::new(script.clone()),
            Settings {
                permissions: permissions.into(),
                ..settings_for_test()
            },
        );
        let (request, reference) = attached_input(&session, GIF);
        let call = if nested {
            ToolCall {
                id: "save-attachment".into(),
                name: "codemode".into(),
                arguments: json!({"source":format!(r#"(get (call "save_attachment" {{"ref":{reference:?} "path":"saved.png"}}) "data" "path")"#)}),
            }
        } else {
            call(&reference, "saved.png")
        };
        lock(&script.replies).push_back(Message {
            role: "assistant".into(),
            tool_calls: vec![call],
            ..Default::default()
        });
        session.claim("client").unwrap();
        session.submit("client", request).unwrap();
        let saved = root.join("saved.gif");
        if permissions == "ask" {
            wait(|| text(&session.info(), "status") == "approval");
            let approval = session.info()["approval"].clone();
            assert_eq!(approval["tool"], "save_attachment");
            assert!(
                text(&approval, "effect").contains("saved.gif"),
                "{approval}"
            );
            assert!(!saved.exists());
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
        }
        done(&session);
        let events = session.events();
        assert_eq!(
            kinds(&events, "approval"),
            usize::from(permissions == "ask")
        );
        let result = events
            .iter()
            .find(|event| event["message"]["tool_call_id"] == "save-attachment")
            .unwrap();
        assert_eq!(result["message"]["failed"], !approved, "{result}");
        if approved {
            assert_eq!(fs::read(saved).unwrap(), GIF);
        } else {
            assert!(!saved.exists());
        }
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
