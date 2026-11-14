use super::super::{AtomicBool, BackgroundConfig, Ordering, Store as Results};
use super::*;
use crate::{Config, Manager, RuntimeFactory, Settings, new_id};
use ev_provider::{Error, Progress, Provider, Request, Response};
use ev_store::memory::{Draft, Edit};
use std::{path::PathBuf, sync::Mutex};

#[derive(Clone, Default)]
struct Model {
    reply: Arc<Mutex<String>>,
    usage: Arc<Mutex<model::Usage>>,
    requests: Arc<Mutex<Vec<Request>>>,
    blocked: Arc<AtomicBool>,
    release: Arc<AtomicBool>,
}
impl Provider for Model {
    fn model(&self) -> &'static str {
        "script"
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        if cancel.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        self.requests.lock().unwrap().push(request.clone());
        while self.blocked.load(Ordering::Acquire) && !self.release.load(Ordering::Acquire) {
            if cancel.load(Ordering::Acquire) {
                return Err(Error::Cancelled);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        Ok(Response {
            message: model::Message {
                role: "assistant".into(),
                text: self.reply.lock().unwrap().clone(),
                ..Default::default()
            },
            usage: *self.usage.lock().unwrap(),
            ..Default::default()
        })
    }
}
impl RuntimeFactory for Model {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}
fn fixture() -> (PathBuf, Arc<Manager>, Arc<Background>, Arc<Store>, Model) {
    let root = std::env::temp_dir().join(format!("ev-consolidate-{}", new_id()));
    std::fs::create_dir(&root).unwrap();
    let memory = Arc::new(Store::open(root.join("memory"), "mac").unwrap());
    let model = Model::default();
    let mut config = Config::new(root.join("sessions"));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    config.memory = Some(memory.clone());
    config.runtime = Some(Arc::new(model.clone()));
    // empty until a test writes a replacement there.
    config.prompt_lab = Some(root.join("lab"));
    let manager = Arc::new(Manager::open(config).unwrap());
    let results = Arc::new(Results::new(root.join("results")));
    let background = Background::with_config(
        manager.clone(),
        results,
        BackgroundConfig {
            policy: Some(Arc::new(|role| Ok((role == "background", 20)))),
            ..BackgroundConfig::default()
        },
    );
    (root, manager, background, memory, model)
}
fn add(memory: &Store, text: &str) -> Fact {
    memory
        .add(
            Draft {
                level: "project".into(),
                scope: "repo".into(),
                text: text.into(),
                ..Draft::default()
            },
            ev_protocol::FactSource::default(),
            true,
        )
        .unwrap()
        .fact
}
fn finish(root: PathBuf, manager: Arc<Manager>, background: Arc<Background>) {
    background.shutdown().unwrap();
    manager.shutdown().unwrap();
    drop(background);
    drop(manager);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn a_prompt_lab_replaces_the_instructions() {
    let (root, manager, background, memory, model) = fixture();
    for text in [
        "Run checks before committing.",
        "the bench needs quiet",
        "Releases were tagged manually.",
        "Journals live under the state directory.",
    ] {
        add(&memory, text);
    }
    std::fs::create_dir(root.join("lab")).unwrap();
    std::fs::write(root.join("lab/consolidate.txt"), "LAB-CONSOLIDATE").unwrap();
    *model.reply.lock().unwrap() = "{}".into();
    background.tick(&AtomicBool::new(false)).unwrap();
    let requests = model.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].instructions, "LAB-CONSOLIDATE");
    finish(root, manager, background);
}
#[test]
fn a_run_records_what_its_model_call_spent() {
    let (root, manager, background, memory, model) = fixture();
    for text in [
        "Run checks before committing.",
        "the bench needs quiet",
        "Releases were tagged manually.",
        "Journals live under the state directory.",
    ] {
        add(&memory, text);
    }
    *model.usage.lock().unwrap() = model::Usage {
        input_tokens: 1200,
        output_tokens: 30,
        ..Default::default()
    };
    // a plan that changes nothing still cost its call.
    *model.reply.lock().unwrap() = "{}".into();
    background.tick(&AtomicBool::new(false)).unwrap();
    let target = format!("project-{:x}", Sha256::digest(b"repo"));
    let result = background
        .results
        .get("consolidate", &target)
        .unwrap()
        .unwrap();
    assert_eq!(result.error, "");
    assert_eq!(result.data["merged"], 0);
    assert_eq!(result.data["usage"]["input_tokens"], 1200);
    assert_eq!(result.data["usage"]["output_tokens"], 30);
    finish(root, manager, background);
}
#[test]
fn scheduled_consolidation_merges_rewrites_and_only_proposes_forgetting() {
    let (root, manager, background, memory, model) = fixture();
    let facts = [
        "Run checks before committing.",
        "Checks must pass for every commit.",
        "the bench needs quiet",
        "Releases were tagged manually.",
    ]
    .map(|text| add(&memory, text));
    *model.reply.lock().unwrap()=json!({"merge":[{"ids":[facts[0].id,facts[1].id],"text":"Run all checks before each commit.","reason":"same rule"}],"rewrite":[{"id":facts[2].id,"text":"Benchmarks need a quiet machine.","reason":"clearer wording"}],"forget":[{"id":facts[3].id,"reason":"obsolete release process"}]}).to_string();
    background.tick(&AtomicBool::new(false)).unwrap();
    assert_eq!(memory.facts("project", "repo", false).unwrap().len(), 3);
    assert!(memory.get(&facts[1].id).unwrap().unwrap().forgotten);
    assert_eq!(
        memory.get(&facts[2].id).unwrap().unwrap().text,
        "Benchmarks need a quiet machine."
    );
    assert!(!memory.get(&facts[3].id).unwrap().unwrap().forgotten);
    assert_eq!(memory.proposals().unwrap().len(), 1);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].tools, [] as [model::ToolSpec; 0]);
    drop(requests);
    background.tick(&AtomicBool::new(false)).unwrap();
    assert_eq!(model.requests.lock().unwrap().len(), 1);
    finish(root, manager, background);
}
#[test]
fn session_facts_are_never_silently_rewritten_and_rejected_promotions_stay_rejected() {
    let (root, manager, background, memory, model) = fixture();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                permissions: "ask".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    session.claim("human").unwrap();
    let fact: Fact = serde_json::from_value(
        session
            .memory_add(
                "human",
                json!({"level":"session","text":"This machine requires the custom compiler path."}),
            )
            .unwrap(),
    )
    .unwrap();
    *model.reply.lock().unwrap()=json!({"rewrite":[{"id":fact.id,"text":"Invented replacement.","reason":"model"}],"promote":[{"id":fact.id,"level":"machine","reason":"holds for this computer"}]}).to_string();
    let before = session.events();
    background.tick(&AtomicBool::new(false)).unwrap();
    assert_eq!(session.events(), before);
    assert_eq!(memory.facts("machine", "", false).unwrap(), [] as [Fact; 0]);
    let proposals = memory.proposals().unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].session, session.info()["id"].as_str().unwrap());
    memory.decide(&proposals[0].id, false, "human").unwrap();
    let scopes = background.consolidation_scopes(&memory).unwrap();
    let plan = parse_plan(&model.reply.lock().unwrap()).unwrap();
    let result = apply_plan(&memory, &scopes[0], plan).unwrap();
    assert_eq!(result.proposed, 0);
    assert_eq!(memory.proposals().unwrap().len(), 0);
    finish(root, manager, background);
}
#[test]
fn stale_snapshot_and_another_machines_stewardship_prevent_model_changes() {
    let (root, manager, background, memory, _model) = fixture();
    let facts = [
        "Alpha uses tabs.",
        "Beta runs every Friday.",
        "Gamma uses the compiler.",
        "Delta lives under docs.",
    ]
    .map(|text| add(&memory, text));
    let scope = background.consolidation_scopes(&memory).unwrap().remove(0);
    memory
        .change(
            &facts[1].id,
            Edit {
                text: Some("Beta runs each Thursday.".into()),
                ..Edit::default()
            },
            ev_protocol::FactSource {
                client: "person".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let result=apply_plan(&memory,&scope,parse_plan(&json!({"rewrite":[{"id":facts[1].id,"text":"Beta runs Mondays.","reason":"stale"}],"merge":[{"ids":[facts[0].id,facts[0].id],"text":"same fact twice","reason":"bad"}]}).to_string()).unwrap()).unwrap();
    assert_eq!(result.rewritten, 0);
    assert_eq!(result.merged, 0);
    assert_eq!(
        memory.get(&facts[1].id).unwrap().unwrap().text,
        "Beta runs each Thursday."
    );
    let mut peer = memory.history(&facts[0].id).unwrap()[0].clone();
    peer.fact.id = "m0123456789".into();
    peer.by.machine = "air".into();
    memory.merge(vec![peer]).unwrap();
    assert_eq!(background.consolidation_scopes(&memory).unwrap().len(), 0);
    finish(root, manager, background);
}

#[test]
fn disabling_background_during_inference_does_not_apply_changes_or_proposals() {
    let (root, manager, original, memory, model) = fixture();
    let facts = [
        "Alpha uses tabs.",
        "Beta runs each Friday.",
        "Gamma uses the compiler.",
        "Delta lives under docs.",
    ]
    .map(|text| add(&memory, text));
    let enabled = Arc::new(AtomicBool::new(true));
    let policy = enabled.clone();
    let background = Background::with_config(
        manager.clone(),
        original.results.clone(),
        BackgroundConfig {
            policy: Some(Arc::new(move |_| Ok((policy.load(Ordering::Acquire), 20)))),
            ..Default::default()
        },
    );
    drop(original);
    *model.reply.lock().unwrap() = json!({"rewrite":[{"id":facts[0].id,"text":"Alpha uses spaces.","reason":"style"}],"forget":[{"id":facts[1].id,"reason":"obsolete"}]}).to_string();
    *model.usage.lock().unwrap() = model::Usage {
        input_tokens: 900,
        output_tokens: 40,
        ..Default::default()
    };
    model.blocked.store(true, Ordering::Release);
    std::thread::scope(|scope| {
        let tick = scope.spawn(|| background.tick(&AtomicBool::new(false)));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while model.requests.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        enabled.store(false, Ordering::Release);
        model.release.store(true, Ordering::Release);
        tick.join().unwrap().unwrap();
    });
    assert_eq!(memory.get(&facts[0].id).unwrap(), Some(facts[0].clone()));
    assert_eq!(memory.proposals().unwrap().len(), 0);
    // the call was made: its cost is kept, under no marker of these facts,
    // so they are examined again.
    let target = format!("project-{:x}", Sha256::digest(b"repo"));
    let result = background.results.get("consolidate", &target).unwrap();
    let result = result.expect("the run that was switched off left no result");
    assert_eq!(result.error, "");
    assert_eq!(result.marker, "");
    assert_eq!(result.data["usage"]["input_tokens"], 900);
    assert_eq!(result.data["usage"]["output_tokens"], 40);
    assert_eq!(result.data["rewritten"], 0);
    finish(root, manager, background);
}
