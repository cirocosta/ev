use super::*;
use crate::pods::microvm::Microvm;
use std::num::NonZeroUsize;

#[test]
#[ignore = "requires real KVM and EV_MICROVM_WORKER_CONFIG for an offline supervisor image"]
fn microvm_runs_a_synthetic_provider_turn() {
    let path = std::env::var_os("EV_MICROVM_WORKER_CONFIG").expect("set EV_MICROVM_WORKER_CONFIG");
    let config = serde_json::from_reader(fs::File::open(path).unwrap()).unwrap();
    let root = std::env::temp_dir().join(format!("ev-pool-{}", new_id()));
    let pool = Arc::new(ev_vm::pool::Pool::open(&root, NonZeroUsize::MIN).unwrap());
    let backend = Arc::new(Microvm {
        pool: pool.clone(),
        config,
        disk: 2 << 30,
        name: "proof".into(),
        runtime: tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap(),
        instances: Mutex::default(),
    });
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| journey(&backend)));
    for generation in pool.generations().unwrap() {
        pool.reap(&generation).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}

fn journey(backend: &Arc<Microvm>) {
    let (mut fixture, script) = Fixture::scripted(ev_protocol::model::ToolCall {
        id: "guest-proof".into(),
        name: "shell".into(),
        arguments: json!({"command":"set -e; test \"$(id -u)\" = 1000; test \"$PWD\" = /data/ev-microvm/workspace; cat checkout/input; printf guest-only > sentinel; cat sentinel"}),
    });
    fs::write(fixture.checkout.join("input"), "input-only-in-guest\n").unwrap();
    let mut config = (*fixture.manager.config).clone();
    fixture.manager.shutdown().unwrap();
    config.pods = backend.clone();
    fixture.manager = Manager::open(config).unwrap();
    fixture.settings(&json!({"proof":{"provider":"microvm","explicit":true}}));

    let create = |id: &str, image: &str| {
        fixture.manager.create_volumes(
            json!({"id":id,"inputs":[{"name":"checkout","directory":fixture.checkout}],
            "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
            "pod":{"context":"proof","image":image}}),
            Vec::new(),
            true,
            &CancellationToken::new(),
            &|_| {},
        )
    };
    let rejected = create(&new_id(), "override")
        .err()
        .expect("image override was accepted");
    assert!(
        rejected.to_string().contains("image overrides"),
        "{rejected}"
    );
    assert_eq!(backend.pool.generations().unwrap(), []);

    let id = new_id();
    let session = create(&id, "").unwrap();
    let pod = Fixture::pod(&session);
    let header = lock(&session.inner).state.session["pod"].clone();
    assert_eq!(header["workspace"], ev_protocol::MICROVM_WORKSPACE);
    assert_eq!(
        header["image"],
        format!("sha256:{}", backend.config.rootfs.sha256)
    );
    assert_eq!(header["spec"]["worker_version"], ev_vm::pool::wire::VERSION);
    assert_eq!(header["spec"]["cpus"], backend.config.cpus);
    assert_eq!(header["spec"]["memory_mib"], backend.config.memory_mib);
    assert_eq!(header["spec"]["disk_bytes"], backend.disk);
    let owned = backend.pool.generations().unwrap();
    let capacity = create(&new_id(), "").err().expect("capacity was exceeded");
    assert!(capacity.to_string().contains("at capacity"), "{capacity}");
    assert_eq!(backend.pool.generations().unwrap(), owned);

    session.claim("client").unwrap();
    session
        .submit("client", crate::tests::input("prove the guest"))
        .unwrap();
    crate::tests::wait(|| text(&session.info(), "status") == "approval");
    let approval = session.info()["approval"].clone();
    let first = std::time::Instant::now();
    session
        .decide(
            "client",
            ev_protocol::Decision {
                approval: text(&approval, "id").into(),
                approved: true,
                reason: String::new(),
            },
        )
        .unwrap();
    crate::tests::done(&session);
    let events = session.events();
    let result = events
        .iter()
        .find(|event| text(&event["message"], "tool_call_id") == "guest-proof")
        .unwrap();
    let result_text = result.to_string();
    assert!(
        result_text.contains("input-only-in-guest") && result_text.contains("guest-only"),
        "{result}"
    );
    eprintln!("approved guest tool result in {:?}", first.elapsed());
    assert!(
        script.requests()[0]
            .instructions
            .contains(ev_protocol::MICROVM_WORKSPACE)
    );
    assert!(
        !cwd(&session).join("sentinel").exists(),
        "tool wrote on the host"
    );
    fixture.manager.archive(&id, "client", false, true).unwrap();
    assert_eq!(backend.uid(&pod).unwrap(), None);
    assert_eq!(backend.pool.generations().unwrap(), []);
}
