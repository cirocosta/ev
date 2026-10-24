use ev_protocol::Settings;
use ev_session::{Config, Manager, Session, new_id};
use ev_store::memory::Store;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Barrier},
    thread,
};

struct Fixture {
    root: PathBuf,
    manager: Manager,
    session: Arc<Session>,
    store: Arc<Store>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ev-memory-parity-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let store = Arc::new(Store::open(root.join("memory"), "fixture-machine").unwrap());
        let mut config = Config::new(root.join("sessions"));
        config.memory = Some(store.clone());
        config.config_directory = root.join("home");
        config.provider = Arc::new(ev_provider::Factory {
            home: config.config_directory.clone(),
            codex_home: root.join("codex"),
            environment: std::collections::BTreeMap::default(),
            version: "test".into(),
        });
        let manager = Manager::open(config).unwrap();
        let session=manager.create_raw(json!({"id":new_id(),"cwd":root,"repository":"github.com/example/project","settings":Settings {permissions:"full-access".into(),..Default::default()}}),vec![]).unwrap();
        Self {
            root,
            manager,
            session,
            store,
        }
    }
    fn add(&self, text: &str) -> Value {
        self.session
            .memory_add("editor", json!({"level":"session","text":text}))
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.manager.shutdown().unwrap();
        fs::remove_dir_all(&self.root).unwrap();
    }
}
#[test]
fn ordinary_repository_move_preserves_identity_and_provenance() {
    let f = Fixture::new();
    let fact = f.add("Integration tests require the fixture server.");
    let id = fact["id"].as_str().unwrap();
    let moved = f
        .session
        .memory_change("editor", id, json!({"edit":{"level":"project"}}))
        .unwrap();
    assert_eq!(moved["scope"], "github.com/example/project");
    assert_eq!(moved["id"], fact["id"]);
    assert_eq!(f.session.memory_facts(false).len(), 0);
    assert!(
        f.session
            .memory_facts(true)
            .iter()
            .any(|fact| fact.id == id && fact.forgotten)
    );
    let history = f.store.history(id).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].by.client, "editor");
    assert_eq!(history[0].by.machine, "fixture-machine");
    assert_eq!(
        f.session
            .memory_change("editor", id, json!({"edit":{"text":"write elsewhere"}}))
            .unwrap_err()
            .code,
        ev_session::ErrorCode::NotFound
    );
}
#[test]
fn concurrent_moves_have_one_source_transition_and_one_destination_version() {
    let f = Fixture::new();
    let fact = f.add("Run the fixture daemon before using integration tests.");
    let id = fact["id"].as_str().unwrap().to_owned();
    let barrier = Arc::new(Barrier::new(8));
    let jobs = (0..8)
        .map(|_| {
            let session = f.session.clone();
            let id = id.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                session.memory_change("editor", &id, json!({"edit":{"level":"machine"}}))
            })
        })
        .collect::<Vec<_>>();
    assert_eq!(
        jobs.into_iter().flat_map(|job| job.join().unwrap()).count(),
        1
    );
    assert_eq!(f.store.history(&id).unwrap().len(), 1);
    assert_eq!(f.session.memory_history(&id).len(), 2);
}
#[test]
fn update_and_restore_refuse_duplicate_active_facts() {
    let f = Fixture::new();
    let first = f.add("Use the fixture daemon to run integration tests.");
    let second = f.add("The dependency cache is local to this machine.");
    let first_id = first["id"].as_str().unwrap();
    let second_id = second["id"].as_str().unwrap();
    assert_eq!(
        f.session
            .memory_change("editor", second_id, json!({"edit":{"text":first["text"]}}))
            .unwrap_err()
            .code,
        ev_session::ErrorCode::Conflict
    );
    f.session
        .memory_change("editor", first_id, json!({"edit":{"forgotten":true}}))
        .unwrap();
    f.session
        .memory_change("editor", second_id, json!({"edit":{"text":first["text"]}}))
        .unwrap();
    assert_eq!(
        f.session
            .memory_change("editor", first_id, json!({"edit":{"forgotten":false}}))
            .unwrap_err()
            .code,
        ev_session::ErrorCode::Conflict
    );
    assert_eq!(f.session.memory_facts(false).len(), 1);
}
