//! A turn's provider calls reuse the messages its earlier calls decoded;
//! each request still sends the bytes a fresh decode builds.
use super::*;
use std::sync::Weak;

/// Replies in turn, and compares each request's provider body with the
/// body of a request the session builds afresh.
#[derive(Clone)]
struct Comparing {
    replies: Arc<Mutex<VecDeque<Message>>>,
    session: Arc<OnceLock<Weak<Session>>>,
    compared: Arc<Mutex<Vec<(usize, bool)>>>,
}
impl Provider for Comparing {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        request: &Request,
        _cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        let session = self.session.get().and_then(Weak::upgrade).unwrap();
        let settings: Settings =
            serde_json::from_value(lock(&session.inner).state.session["settings"].clone()).unwrap();
        let fresh = session.request(&settings, &session.toolset());
        let codex = ev_provider::codex::Codex::new(ev_provider::codex::Config {
            model: settings.model.clone(),
            effort: String::new(),
            home: PathBuf::from("/nonexistent"),
            codex_home: PathBuf::from("/nonexistent"),
            version: "test".into(),
        })
        .unwrap();
        let body = |request: &Request| serde_json::to_vec(&codex.body(request).unwrap()).unwrap();
        lock(&self.compared).push((request.messages.len(), body(request) == body(&fresh)));
        Ok(Response {
            message: lock(&self.replies).pop_front().unwrap_or_else(|| Message {
                role: "assistant".into(),
                text: "done".into(),
                ..Message::default()
            }),
            ..Response::default()
        })
    }
}
impl RuntimeFactory for Comparing {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}

#[test]
fn a_turns_requests_match_fresh_ones_byte_for_byte() {
    let call = |n: usize| Message {
        role: "assistant".into(),
        text: format!("step {n}"),
        tool_calls: vec![ToolCall {
            id: format!("call-{n}"),
            name: "shell".into(),
            arguments: json!({"action":"run","command":format!("printf 'output {n}'"),"yield_ms":1000}),
        }],
        ..Default::default()
    };
    let comparing = Comparing {
        replies: Arc::new(Mutex::new((0..4).map(call).collect())),
        session: Arc::default(),
        compared: Arc::default(),
    };
    let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(comparing.clone()));
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec!["PATH=/usr/bin:/bin".into()],
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    comparing.session.set(Arc::downgrade(&session)).unwrap();
    session.submit("client", input("run four steps")).unwrap();
    done(&session);
    let compared = lock(&comparing.compared).clone();
    // one call per step and the last; each sends more messages.
    assert_eq!(compared.len(), 5, "{compared:?}");
    assert!(compared.windows(2).all(|pair| pair[0].0 < pair[1].0));
    assert!(compared.iter().all(|(_, same)| *same), "{compared:?}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
