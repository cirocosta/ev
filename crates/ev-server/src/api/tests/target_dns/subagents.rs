use super::*;

struct SubagentModel;

impl ev_session::RuntimeFactory for SubagentModel {
    fn provider(
        &self,
        _: &ev_protocol::Settings,
    ) -> Result<Box<dyn ev_provider::Provider>, ev_provider::Error> {
        Ok(Box::new(Self))
    }
}

impl ev_provider::Provider for SubagentModel {
    fn model(&self) -> &'static str {
        "subagent-fixture"
    }

    fn complete(
        &self,
        request: &ev_provider::Request,
        _: &std::sync::atomic::AtomicBool,
        _: &mut dyn FnMut(ev_provider::Progress),
    ) -> Result<ev_provider::Response, ev_provider::Error> {
        let call = request.messages.iter().rev().find_map(|message| {
            (message.role == "user")
                .then(|| serde_json::from_str::<ev_protocol::model::ToolCall>(&message.text).ok())
                .flatten()
        });
        let tool_calls = call
            .filter(|call| {
                !request
                    .messages
                    .iter()
                    .any(|message| message.tool_call_id == call.id)
            })
            .into_iter()
            .collect();
        Ok(ev_provider::Response {
            message: ev_protocol::model::Message {
                role: "assistant".into(),
                text: "fixture".into(),
                tool_calls,
                ..Default::default()
            },
            usage: ev_protocol::model::Usage::default(),
            stats: ev_provider::Stats::default(),
        })
    }
}

async fn subagent_call(session: &Arc<ev_session::Session>, call: &str, args: Value) -> Value {
    let (mut subscription, call) = (session.subscribe(0).unwrap(), call.to_owned());
    let session = session.clone();
    let input = ev_session::Input {
        id: format!("{call:0>32}"),
        text: json!({"id":call,"name":"subagent","arguments":args}).to_string(),
        mode: "queue".into(),
        ..Default::default()
    };
    tokio::task::spawn_blocking(move || session.submit("fixture", input))
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(WAIT, async {
        // Read live results, not the earlier call's replay.
        subscription.replay.clear();
        loop {
            let event = subscription.receiver.recv_async().await.unwrap().event;
            let message = &event["message"];
            if message["role"] == "tool" && message["tool_call_id"] == call {
                return message.clone();
            }
        }
    })
    .await
    .expect("subagent tool did not return")
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one ordered discovery and replay scenario"
)]
async fn remote_subagent_reports_discovery_busy_after_replay() {
    let (root, mut app) = fixture(true);
    let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = peer.local_addr().unwrap().port();
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let router = Router::new()
        .route(
            "/v1/info",
            get(|| async { Json(json!({"api":ev_protocol::API})) }),
        )
        .fallback(move || async move {
            count.fetch_add(1, Relaxed);
            StatusCode::NOT_FOUND
        });
    tokio::spawn(async move { axum::serve(peer, router).await.unwrap() });
    let node = |dns| json!({"DNSName":dns,"TailscaleIPs":["127.0.0.1"],"OS":"linux","UserID":42,"Online":true});
    let reply = json!({"Self":{"DNSName":"self.fixture","UserID":42},"Peer":{
        "a":node("a.fixture"), "b":node("b.fixture"), "c":node("c.fixture")
    }});
    let entered = Arc::new(Semaphore::new(0));
    let release = Arc::new(Semaphore::new(0));
    let router = Router::new().route(
        "/localapi/v0/status",
        get({
            let entered = entered.clone();
            let release = release.clone();
            move || async move {
                entered.add_permits(1);
                release.acquire().await.unwrap().forget();
                Json(reply)
            }
        }),
    );
    install_tailnet(&root, &mut app, port, router);
    let targets = app.targets.clone();
    let mut config = ev_session::Config::new(root.path().join("parents"));
    config.user_home = root.path().into();
    config.config_directory = root.path().into();
    config.runtime = Some(Arc::new(SubagentModel));
    config.machine = Some(Arc::new(|| "self.fixture".into()));
    config.remote_children = Some(Arc::new(ev_session::RemotePool::new(
        Arc::new(move |machine| targets.subagent_client(machine)),
        Arc::new(|_| unreachable!()),
    )));
    let manager = ev_session::Manager::open(config.clone()).unwrap();
    let id = "d".repeat(32);
    let parent = manager
        .create(
            &id,
            root.path().to_str().unwrap(),
            vec![],
            ev_protocol::Settings {
                provider: "fixture".into(),
                model: "subagent-fixture".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    parent.claim("fixture").unwrap();
    // Use resolver-only leaders: any non-probe peer request is unexpected.
    let resolve = |machine| {
        let targets = app.targets.clone();
        tokio::task::spawn_blocking(move || targets.client(machine, "fixture").map(|_| ()))
    };
    let first = resolve("a.fixture");
    let second = resolve("b.fixture");
    tokio::time::timeout(WAIT, entered.acquire_many(2))
        .await
        .unwrap()
        .unwrap()
        .forget();

    let start = subagent_call(
        &parent,
        "1",
        json!({"task":"fixture", "machine":"c.fixture"}),
    )
    .await;
    let busy = ev_protocol::child_id(&id, "1");
    assert_eq!(start["facts"]["subagent"]["child"], busy);
    assert_eq!(start["facts"]["subagent"]["status"], "starting");
    let waited_busy = subagent_call(&parent, "2", json!({"session":busy})).await;
    release.add_permits(3);
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();

    let absent = ev_protocol::child_id(&id, "3");
    subagent_call(
        &parent,
        "3",
        json!({"task":"fixture", "machine":"absent.fixture"}),
    )
    .await;
    let waited_absent = subagent_call(&parent, "4", json!({"session":absent})).await;
    manager.shutdown().unwrap();
    drop(parent);
    drop(manager);

    let manager = ev_session::Manager::open(config).unwrap();
    let parent = manager.get(&id).unwrap();
    parent.claim("fixture").unwrap();
    let replayed_busy = subagent_call(&parent, "5", json!({"session":busy})).await;
    let replayed_absent = subagent_call(&parent, "6", json!({"session":absent})).await;
    let events = parent.subscribe(0).unwrap().take_replay().unwrap();
    let mut folded = ev_protocol::AuthoritativeState::default();
    for event in &events {
        assert_ne!(event["type"], "delegation.budget");
        let change = &event["delegation"];
        assert_ne!(change["remote_launch"], "admitting");
        assert_ne!(change["remote_reservation_ready"], true);
        folded.apply(event).unwrap();
    }
    assert_eq!(requests.load(Relaxed), 0);
    let messages = folded.conversation("fixture", "subagent-fixture");
    let delivery = |child| {
        messages
            .iter()
            .find(|m| m.text.starts_with(&format!("Subagent {child} on ")))
            .unwrap()
            .text
            .as_str()
    };
    assert!(delivery(&absent).contains("is not reachable"));
    assert!(!delivery(&absent).contains("discovery_busy"));
    for (result, child, reason) in [
        (waited_busy, &busy, json!("discovery_busy")),
        (replayed_busy, &busy, json!("discovery_busy")),
        (waited_absent, &absent, Value::Null),
        (replayed_absent, &absent, Value::Null),
    ] {
        let facts = &result["facts"]["subagent"];
        assert_eq!(facts["child"], child.as_str());
        assert_eq!(facts["status"], ev_protocol::TURN_FAILED);
        assert_eq!(facts["reason"], reason, "{result}");
    }
    assert!(delivery(&busy).contains("discovery_busy"));
    manager.shutdown().unwrap();
    app.sessions.shutdown().unwrap();
}
