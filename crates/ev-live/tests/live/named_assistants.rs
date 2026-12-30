use crate::fake_server::{FakeServer, session};
use ev_live::{AssistantReply, ClientConfig, ClientSource, Config, Hub, Wakes};
use ev_protocol::assistants::{
    AssistantId, CreateAssistant, RenameAssistant, SaveAssistantInstructions,
};
use serde_json::json;
use std::{sync::Arc, time::Duration};

fn rig() -> (FakeServer, Hub) {
    let server = FakeServer::start("local");
    let config = ClientConfig::new("assistant-test").socket(server.path());
    let hub = Hub::new(
        Arc::new(ClientSource::new(config)),
        Wakes::new(|| {}),
        Config::default(),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while hub.registered_route("local").is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "fixture did not register"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    (server, hub)
}

fn result<T>(mut reply: AssistantReply<T>) -> Result<T, ev_live::RequestError> {
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match reply.try_recv() {
            Ok(answer) => return answer,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
                if std::time::Instant::now() < end =>
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("reply did not arrive: {error}"),
        }
    }
}

#[test]
fn named_assistants_read_an_empty_catalog_without_opening_a_chapter() {
    let (server, hub) = rig();
    server.set_route(
        "GET",
        "/v1/assistants",
        200,
        json!({"primary":{"revision":"r1","labels":[{"key":"team","value":"Ops"}]},"named":[]}),
    );
    let listed = result(hub.assistant_catalog("local", Wakes::new(|| {}))).unwrap();
    assert!(listed.is_empty());
    assert_eq!(server.seen_where("GET", "/v1/assistants").len(), 1);
    assert!(server.seen_where("PUT", "/v1/assistant").is_empty());
    hub.shutdown();
}

#[test]
fn named_assistants_keep_profile_labels_without_opening_a_chapter() {
    let (server, hub) = rig();
    let id = ev_client::new_assistant_id();
    server.set_route(
        "GET",
        "/v1/assistants",
        200,
        json!({
            "primary": {"revision":"r1","labels":[]},
            "named": [{
                "config": {
                    "id": id, "name":"Ops", "project":null, "instructions":"", "revision":"r2",
                    "labels":[{"key":"team","value":"Core"}]
                },
                "current": null
            }]
        }),
    );
    let listed = result(hub.assistant_catalog("local", Wakes::new(|| {}))).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].current.is_none());
    assert_eq!(listed[0].config.id, id);
    assert_eq!(listed[0].config.labels[0].to_string(), "team=Core");
    assert!(
        server
            .seen_where("PUT", &format!("/v1/assistants/{id}/open"))
            .is_empty()
    );
    hub.shutdown();
}

#[test]
fn named_assistants_send_stable_ids_and_revision_guards() {
    let (server, hub) = rig();
    let id = ev_client::new_assistant_id();
    let wake = Wakes::new(|| {});
    let config = json!({"id":id,"name":"Ops","project":null,"instructions":"first","labels":[],"revision":"r1"});
    server.set_route("POST", "/v1/assistants", 200, config.clone());
    let created = result(hub.create_assistant(
        "local",
        CreateAssistant {
            id: id.clone(),
            name: "Ops".into(),
            project: None,
            instructions: "first".into(),
            labels: Vec::new(),
        },
        wake.clone(),
    ))
    .unwrap();
    assert_eq!(
        server.seen_where("POST", "/v1/assistants")[0].body["id"],
        id.as_str()
    );
    let open = format!("/v1/assistants/{id}/open");
    let mut chapter = session(&"a".repeat(32), "", "idle", "2026-10-18T10:00:00Z");
    chapter["assistant"] = json!({"owner":id,"chapter":2,"previous":"b".repeat(32)});
    chapter["incarnation"] = json!("c".repeat(32));
    server.set_route("PUT", &open, 200, chapter.clone());
    let current = result(hub.open_assistant("local", id.clone(), wake.clone())).unwrap();
    assert_eq!(current.incarnation, Some("c".repeat(32)));
    assert_eq!(
        current.assistant.unwrap().owner,
        AssistantId::Named(id.clone())
    );
    let rename = format!("/v1/assistants/{id}/name");
    let mut renamed = config.clone();
    renamed["name"] = json!("New");
    renamed["revision"] = json!("r2");
    server.set_route("PUT", &rename, 200, renamed.clone());
    let saved = result(hub.rename_assistant(
        "local",
        id.clone(),
        RenameAssistant {
            revision: created.revision,
            name: "New".into(),
        },
        wake.clone(),
    ))
    .unwrap();
    assert_eq!(
        server.seen_where("PUT", &rename)[0].body,
        json!({"revision":"r1","name":"New"})
    );
    let path = format!("/v1/assistants/{id}/instructions");
    renamed["revision"] = json!("r3");
    renamed["instructions"] = json!("second");
    server.set_route("PUT", &path, 200, renamed);
    assert_eq!(
        result(hub.save_assistant_instructions(
            "local",
            id.clone(),
            SaveAssistantInstructions {
                revision: saved.revision,
                instructions: "second".into()
            },
            wake.clone()
        ))
        .unwrap()
        .instructions,
        "second"
    );
    assert_eq!(
        server.seen_where("PUT", &path)[0].body,
        json!({"revision":"r2","instructions":"second"})
    );
    chapter["assistant"]["owner"] = json!(ev_client::new_assistant_id());
    server.set_route("PUT", &open, 200, chapter);
    assert!(result(hub.open_assistant("local", id, wake)).is_err());
    hub.shutdown();
}
