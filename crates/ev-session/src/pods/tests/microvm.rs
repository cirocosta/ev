use super::*;
use crate::pods::microvm::Microvm;
use std::num::NonZeroUsize;

#[test]
#[ignore = "requires real KVM and EV_MICROVM_WORKER_CONFIG for an offline supervisor image"]
fn microvm_runs_a_synthetic_provider_turn() {
    with_pool(NonZeroUsize::MIN, |backend| journey(&backend));
}

#[test]
#[ignore = "requires real KVM and EV_MICROVM_WORKER_CONFIG for an offline supervisor image"]
fn microvm_isolates_guest_disks_and_host_resources() {
    with_pool(NonZeroUsize::new(2).unwrap(), |backend| {
        use std::os::unix::{fs::FileTypeExt as _, net::UnixListener};

        let mut fixture = Fixture::new();
        let mut config = (*fixture.manager.config).clone();
        config.bugs = None;
        let host_home = config.user_home.clone();
        let auth = host_home.join(".codex/auth.json");
        fs::create_dir_all(auth.parent().unwrap()).unwrap();
        fs::write(&auth, r#"{"OPENAI_API_KEY":"synthetic-host-canary"}"#).unwrap();
        let agent = host_home.join("agent.sock");
        let _listener = UnixListener::bind(&agent).unwrap();
        fixture.manager.shutdown().unwrap();
        config.pods = backend.clone();
        fixture.manager = Manager::open(config).unwrap();
        fixture.settings(&json!({"proof":{"provider":"microvm","explicit":true}}));
        let create =
            || {
                fixture.manager.create_volumes(
                json!({"id":new_id(),"inputs":[{"name":"checkout","directory":fixture.checkout}],
                    "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
                    "pod":{"context":"proof"}}),
                vec!["OPENAI_API_KEY=synthetic-host-canary".into(),
                    format!("SSH_AUTH_SOCK={}", agent.display())],
                true,
                &CancellationToken::new(),
                &|_| {},
            )
            };
        let shell = |session: &Arc<Session>, command: &str| {
            let result = session.toolset().execute(
                &call("shell", json!({"command":command})),
                &AtomicBool::new(false),
            );
            assert!(
                !result.failed && result.text.contains("isolation-ok"),
                "{}",
                result.text
            );
        };
        // This is on the writable guest disk, outside the imported checkout
        // and the workspace that gets checkpointed back to the host.
        let disk_path = "/data/ev-microvm/tools/disk-sentinel";
        let first = create().unwrap();
        let a = new_id();
        shell(
            &first,
            &format!("set -eu; printf %s {a} > {disk_path}; echo isolation-ok"),
        );
        let second = create().unwrap();
        let b = new_id();
        shell(
            &second,
            &format!(
                "set -eu; test ! -e {disk_path}; printf %s {b} > {disk_path}; echo isolation-ok"
            ),
        );

        let owned = backend.pool.generations().unwrap();
        assert_eq!(owned.len(), 2);
        let sockets: Vec<_> = owned.iter().map(|id| backend.pool.vsock_path(id)).collect();
        for path in sockets.iter().chain([&agent]) {
            assert!(
                fs::symlink_metadata(path).unwrap().file_type().is_socket(),
                "{path:?}"
            );
        }
        let capacity = create().err().expect("third session started");
        assert!(capacity.to_string().contains("at capacity"), "{capacity}");
        assert_eq!(backend.pool.generations().unwrap(), owned);
        assert!(owned.iter().all(|id| backend.pool.populated(id).unwrap()));

        assert!(auth.is_file());
        for (session, expected) in [(&first, a), (&second, b)] {
            // Match the offline image's exact mount topology. A type-only
            // denylist would miss a host bind mount of an ordinary filesystem.
            shell(
                session,
                &format!(
                    r#"set -eu
                test "$(cat {disk_path})" = '{expected}'
                test -z "${{OPENAI_API_KEY+x}}"
                test -z "${{SSH_AUTH_SOCK+x}}"
                for path in '{}' '{}' '{}' '{}' '{}'; do
                    test ! -e "$path" && test ! -L "$path" || exit 1
                done
                test ! -e "$HOME/.codex/auth.json"
                awk '
                    $4 == "/" && $5 == "/" && $(NF-2) == "ext4" && ($(NF-1) == "/dev/root" || $(NF-1) == "/dev/vda") {{ root++; next }}
                    $4 == "/" && $5 == "/dev" && $(NF-2) == "devtmpfs" && $(NF-1) == "devtmpfs" {{ dev++; next }}
                    $4 == "/" && $5 == "/proc" && $(NF-2) == "proc" && $(NF-1) == "proc" {{ proc++; next }}
                    $4 == "/" && $5 == "/sys" && $(NF-2) == "sysfs" && $(NF-1) == "sysfs" {{ sys++; next }}
                    $4 == "/" && $5 == "/sys/fs/cgroup" && $(NF-2) == "cgroup2" && $(NF-1) == "none" {{ cg++; next }}
                    {{ print "unexpected mount:", $0; bad = 1 }}
                    END {{ exit (bad || root != 1 || dev != 1 || proc != 1 || sys != 1 || cg != 1) }}
                ' /proc/self/mountinfo
                echo isolation-ok"#,
                    host_home.display(),
                    auth.display(),
                    agent.display(),
                    sockets[0].display(),
                    sockets[1].display()
                ),
            );
        }
    });
}

fn with_pool(capacity: NonZeroUsize, run: impl FnOnce(Arc<Microvm>)) {
    let path = std::env::var_os("EV_MICROVM_WORKER_CONFIG").expect("set EV_MICROVM_WORKER_CONFIG");
    let config = serde_json::from_reader(fs::File::open(path).unwrap()).unwrap();
    let root = std::env::temp_dir().join(format!("ev-pool-{}", new_id()));
    let pool = Arc::new(ev_vm::pool::Pool::open(&root, capacity).unwrap());
    let backend = Arc::new(Microvm::open(pool.clone(), config, 2 << 30, "proof".into()).unwrap());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(backend)));
    for generation in pool.generations().unwrap() {
        pool.reap(&generation).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}

#[test]
#[ignore = "requires real KVM and EV_MICROVM_WORKER_CONFIG for an offline supervisor image"]
fn microvm_readiness_does_not_hold_another_guests_slot() {
    with_pool(NonZeroUsize::new(2).unwrap(), |backend| {
        let name = "proof";
        let pool = Pool {
            name: name.into(),
            context: name.into(),
            settings: PodSettings {
                provider: Some("microvm".into()),
                ..PodSettings::default()
            },
            ..Pool::default()
        };
        let spec = backend.microvm_spec(name).unwrap();
        let (_, a) = crate::pods::microvm::placement(&new_id(), "", &pool, &spec).unwrap();
        let (_, b) = crate::pods::microvm::placement(&new_id(), "", &pool, &spec).unwrap();
        backend.start(&b, &|_| {}, &|| false).unwrap();
        let source = std::env::temp_dir().join(format!("ev-input-{}", new_id()));
        fs::create_dir(&source).unwrap();
        let mut bytes = Vec::new();
        let export =
            ev_store::volume::export_dir(&source, &std::collections::BTreeSet::new(), &mut bytes);
        fs::remove_dir(&source).unwrap();
        export.unwrap();
        backend.unpack(&b, &mut bytes.as_slice()).unwrap();
        let backend = &*backend;
        std::thread::scope(|scope| {
            let (entered, ready) = std::sync::mpsc::channel();
            let (resume, proceed) = std::sync::mpsc::channel();
            let start = scope.spawn(|| {
                backend.start(
                    &a,
                    &move |_| {
                        entered.send(()).unwrap();
                        proceed.recv_timeout(Duration::from_secs(10)).unwrap();
                    },
                    &|| false,
                )
            });
            ready.recv_timeout(Duration::from_secs(90)).unwrap();
            let (done, finished) = std::sync::mpsc::channel();
            let b = &b;
            let discard = scope.spawn(move || done.send(backend.delete(b)).unwrap());
            let independent = finished.recv_timeout(Duration::from_secs(5));
            resume.send(()).unwrap();
            independent
                .expect("discard waited for unrelated readiness")
                .unwrap();
            discard.join().unwrap();
            start.join().unwrap().unwrap();
        });
        backend.delete(&a).unwrap();
        assert_eq!(backend.pool.generations().unwrap(), []);
    });
}

#[test]
#[ignore = "requires real KVM and EV_MICROVM_WORKER_CONFIG for an offline supervisor image"]
fn microvm_reopens_an_admitted_guest_and_reaps_it_after_death() {
    with_pool(NonZeroUsize::MIN, |backend| {
        let entry = Pool {
            name: "proof".into(),
            context: "proof".into(),
            settings: PodSettings {
                provider: Some("microvm".into()),
                ..PodSettings::default()
            },
            ..Pool::default()
        };
        let spec = backend.microvm_spec("proof").unwrap();
        let (_, pod) = crate::pods::microvm::placement(&new_id(), "", &entry, &spec).unwrap();
        let started = backend.start(&pod, &|_| {}, &|| false).unwrap();
        let source = std::env::temp_dir().join(format!("ev-recovery-{}", new_id()));
        fs::create_dir(&source).unwrap();
        fs::write(source.join("sentinel"), b"retained-on-reopen").unwrap();
        let mut bytes = Vec::new();
        let export =
            ev_store::volume::export_dir(&source, &std::collections::BTreeSet::new(), &mut bytes);
        fs::remove_dir_all(source).unwrap();
        export.unwrap();
        backend.unpack(&pod, &mut bytes.as_slice()).unwrap();
        let pool = backend.pool.clone();
        let config = backend.config.clone();
        let open = || Microvm::open(pool.clone(), config.clone(), 2 << 30, "proof".into()).unwrap();
        drop(backend);
        let recovered = open();
        assert_eq!(
            recovered.uid(&pod).unwrap().as_deref(),
            Some(started.uid.as_str())
        );
        recovered
            .snapshot(&pod, &mut |reader| {
                let mut archive = Vec::new();
                reader
                    .read_to_end(&mut archive)
                    .map_err(|e| e.to_string())?;
                assert!(
                    archive
                        .windows(b"retained-on-reopen".len())
                        .any(|part| part == b"retained-on-reopen")
                );
                Ok(())
            })
            .unwrap();
        let owned = pool.generations().unwrap();
        assert_eq!(owned.len(), 1);
        pool.mark_final_pending(&owned[0]).unwrap();
        stop_guest(&started.uid);
        assert_eq!(pool.generations().unwrap().len(), 1);
        drop(recovered);
        let after_death = open();
        assert_eq!(after_death.uid(&pod).unwrap(), None);
        assert_eq!(pool.generations().unwrap(), []);
        let loss = after_death
            .finish_microvm(&pod, &started.uid, &mut |_| {
                panic!("lost export cannot publish")
            })
            .unwrap_err();
        assert!(
            loss.to_string()
                .contains("last committed checkpoint is intact"),
            "{loss}"
        );
    });
}

fn stop_guest(uid: &str) {
    let status = std::process::Command::new("/usr/bin/timeout")
        .args([
            "10s",
            "/usr/bin/systemctl",
            "--user",
            "stop",
            &format!("{uid}.service"),
        ])
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
#[ignore = "requires real KVM and EV_MICROVM_WORKER_CONFIG for an offline supervisor image"]
fn microvm_archive_reports_loss_after_durable_close() {
    with_pool(NonZeroUsize::MIN, |backend| {
        let mut fixture = Fixture::new();
        let mut config = (*fixture.manager.config).clone();
        config.bugs = None;
        fixture.manager.shutdown().unwrap();
        config.pods = backend.clone();
        fixture.manager = Manager::open(config.clone()).unwrap();
        fixture.settings(&json!({"proof":{"provider":"microvm","explicit":true}}));
        let id = new_id();
        let session = fixture.create(&id, "proof").unwrap();
        let write = |content| {
            let result = session.toolset().execute(
                &call("write_file", json!({"path":"sentinel","content":content})),
                &AtomicBool::new(false),
            );
            assert!(!result.failed, "{}", result.text);
        };
        write("A");
        fixture.manager.checkpoint_pod(&session).unwrap();
        let sentinel = cwd(&session).join("sentinel");
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "A");
        write("B");
        let uid = backend.uid(&Fixture::pod(&session)).unwrap().unwrap();
        let assert_loss = |result: Result<()>| {
            let error = result.unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("last committed checkpoint is intact"),
                "{error}"
            );
            assert_eq!(fs::read_to_string(&sentinel).unwrap(), "A");
        };
        std::thread::scope(|scope| {
            let barrier = lock(&session.checkpoint);
            let archive = scope.spawn(|| fixture.manager.archive(&id, "client", false, false));
            crate::tests::wait(|| lock(&session.inner).state.closed);
            stop_guest(&uid);
            drop(barrier);
            assert_loss(archive.join().unwrap());
        });
        assert_eq!(backend.pool.generations().unwrap(), []);
        assert!(!lock(&session.inner).state.archive_complete());
        drop(session);

        let pool = backend.pool.clone();
        let vm = backend.config.clone();
        let disk = backend.disk;
        fixture.manager.shutdown().unwrap();
        config.pods = fixture.pods.clone();
        fixture.manager = Manager::open(config.clone()).unwrap();
        drop(backend);
        fixture.manager.shutdown().unwrap();
        config.pods = Arc::new(Microvm::open(pool, vm, disk, "proof".into()).unwrap());
        fixture.manager = Manager::open(config).unwrap();
        assert_loss(fixture.manager.archive(&id, "client", false, false));
        fixture.manager.archive(&id, "client", false, true).unwrap();
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "A");

        fixture.settings(&json!({"proof":{"provider":"microvm","explicit":true,"idle":"1s"}}));
        let idle_id = new_id();
        let idle = fixture.create(&idle_id, "proof").unwrap();
        fixture.manager.hibernate_when_idle(&idle).unwrap();
        assert_eq!(
            fixture
                .manager
                .config
                .pods
                .uid(&Fixture::pod(&idle))
                .unwrap(),
            None
        );
        fixture
            .manager
            .archive(&idle_id, "client", false, false)
            .unwrap();
    });
}

#[test]
fn microvm_proof_leaves_existing_provider_images_alone() {
    let fixture = Fixture::new();
    fixture.settings(&json!({
        "cluster":{"provider":"kubernetes","image":"pool:1"},
        "docker":{"provider":"docker","image":"pool:1"},
        "ssh":{"provider":"ssh","context":"own-dir","image":"pool:1"}
    }));
    for context in ["cluster", "docker", "ssh"] {
        for (image, hint, expected) in [
            ("", "", "pool:1"),
            ("", "checkout:1", "checkout:1"),
            ("explicit:1", "checkout:1", "explicit:1"),
        ] {
            let create = |raw| {
                fixture.manager.create_volumes(
                    raw,
                    Vec::new(),
                    true,
                    &CancellationToken::new(),
                    &|_| {},
                )
            };
            let mut request = json!({"id":new_id(),"inputs":[{"name":"checkout","directory":fixture.checkout}],
                "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
                "pod":{"context":context,"image":image}});
            if image.is_empty() && !hint.is_empty() {
                request["pod"]["image"] = hint.into();
                let legacy = create(request.clone()).unwrap();
                request["pod"]["image"] = "".into();
                request["pod"]["image_hint"] = hint.into();
                let updated = create(request).unwrap();
                assert!(Arc::ptr_eq(&legacy, &updated));
                assert_eq!(Fixture::pod(&updated).image, expected, "{context}");
            } else {
                request["pod"]["image_hint"] = hint.into();
                let session = create(request).unwrap();
                assert_eq!(Fixture::pod(&session).image, expected, "{context}");
            }
        }
    }
}

#[test]
#[ignore = "requires bubblewrap, systemd, and EV_MICROVM_WORKER_CONFIG"]
fn microvm_missing_kvm_reports_how_to_get_access() {
    const CHILD: &str = "EV_MICROVM_NO_KVM_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // Hide only the child's device node, never change the host's access.
        let status = std::process::Command::new("/usr/bin/bwrap")
            .args([
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--bind",
                "/tmp",
                "/tmp",
            ])
            .args(["--setenv", CHILD, "1", "--"])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "--nocapture",
                "pods::tests::microvm::microvm_missing_kvm_reports_how_to_get_access",
            ])
            .status()
            .unwrap();
        assert!(status.success(), "missing-KVM child failed: {status}");
        return;
    }
    assert!(!Path::new("/dev/kvm").exists());
    with_pool(NonZeroUsize::MIN, |backend| {
        let mut fixture = Fixture::new();
        let mut config = (*fixture.manager.config).clone();
        config.bugs = None;
        fixture.manager.shutdown().unwrap();
        config.pods = backend.clone();
        fixture.manager = Manager::open(config).unwrap();
        fixture.settings(&json!({"proof":{"provider":"microvm","explicit":true}}));
        let error = fixture
            .create(&new_id(), "proof")
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("cannot open /dev/kvm")
                && error.contains("kvm group")
                && error.contains("restart the ev server"),
            "{error}"
        );
        assert_eq!(backend.pool.generations().unwrap(), []);
    });
}

fn journey(backend: &Arc<Microvm>) {
    let (mut fixture, script) = Fixture::scripted(ev_protocol::model::ToolCall {
        id: "guest-proof".into(),
        name: "shell".into(),
        arguments: json!({"command":"set -e; test \"$(id -u)\" = 1000; test \"$PWD\" = /data/ev-microvm/workspace; cat checkout/input; printf guest-only > sentinel; cat sentinel"}),
    });
    fs::write(fixture.checkout.join("input"), "input-only-in-guest\n").unwrap();
    let devcontainer = fixture.checkout.join(".devcontainer.json");
    fs::write(
        &devcontainer,
        r#"{"image":"registry.invalid/not-the-pinned-image:1"}"#,
    )
    .unwrap();
    let devcontainer: Value =
        serde_json::from_reader(fs::File::open(devcontainer).unwrap()).unwrap();
    let mut config = (*fixture.manager.config).clone();
    fixture.manager.shutdown().unwrap();
    config.pods = backend.clone();
    fixture.manager = Manager::open(config).unwrap();
    fixture.settings(&json!({"proof":{"provider":"microvm","explicit":true}}));

    let create = |id: &str, image: &str| {
        fixture.manager.create_volumes(
            json!({"id":id,"inputs":[{"name":"checkout","directory":fixture.checkout}],
            "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
            "pod":{"context":"proof","image":image,"image_hint":devcontainer["image"]}}),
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
        rejected.to_string().contains("remove --image"),
        "{rejected}"
    );
    assert_eq!(backend.pool.generations().unwrap(), []);

    let preflight = std::time::Instant::now();
    backend
        .pool
        .check_vm(&backend.config, backend.disk)
        .unwrap();
    eprintln!("microVM prerequisite probe in {:?}", preflight.elapsed());
    let total = std::time::Instant::now();
    let id = new_id();
    let session = create(&id, "").unwrap();
    fixture.settings(&json!({}));
    assert!(Arc::ptr_eq(&session, &create(&id, "").unwrap()));
    let retry = create(&id, "override")
        .err()
        .expect("retry accepted an override");
    assert!(retry.to_string().contains("remove --image"), "{retry}");
    assert!(
        create(&new_id(), "").is_err(),
        "an unlisted pool admitted a new session"
    );
    fixture.settings(&json!({"proof":{"provider":"microvm","explicit":true}}));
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
    verify_first_result(&session, total);
    let capacity = create(&new_id(), "").err().expect("capacity was exceeded");
    assert!(capacity.to_string().contains("at capacity"), "{capacity}");
    assert_eq!(backend.pool.generations().unwrap(), owned);
    assert_full_before_hashing(backend);
    assert!(
        script.requests()[0]
            .instructions
            .contains(ev_protocol::MICROVM_WORKSPACE)
    );
    let woke = verify_wake(backend, &fixture, &session, &owned);
    verify_retry(backend, &fixture, &session, &pod, &id, &woke);
}

fn verify_first_result(session: &Arc<Session>, total: std::time::Instant) {
    session.claim("client").unwrap();
    session
        .submit("client", crate::tests::input("prove the guest"))
        .unwrap();
    crate::tests::wait(|| text(&session.info(), "status") == "approval");
    let approval = session.info()["approval"].clone();
    let events = session.subscribe(0).unwrap();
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
    let deadline = first + Duration::from_secs(15);
    let result = loop {
        let event = events.receiver.recv_deadline(deadline).unwrap();
        if text(&event["message"], "tool_call_id") == "guest-proof" {
            break event;
        }
    };
    let approval_to_result = first.elapsed();
    let create_to_result = total.elapsed();
    let message = &result["message"];
    let result_text = text(message, "text");
    assert_eq!(message["facts"]["shell"]["exit_code"], 0, "{message}");
    assert!(
        result_text.contains("input-only-in-guest") && result_text.contains("guest-only"),
        "{result_text}"
    );
    eprintln!(
        "first successful guest tool result: {create_to_result:?} from create; {approval_to_result:?} from approval"
    );
    crate::tests::done(session);
}

fn verify_wake(
    backend: &Microvm,
    fixture: &Fixture,
    session: &Arc<Session>,
    owned: &[ev_vm::pool::Generation],
) -> Vec<ev_vm::pool::Generation> {
    fixture.settings(&json!({"proof":{"provider":"microvm","explicit":true,"idle":"1s"}}));
    fixture.manager.hibernate_when_idle(session).unwrap();
    assert_eq!(backend.pool.generations().unwrap(), []);
    let read = session.toolset().execute(
        &call("read_file", json!({"path":"sentinel"})),
        &AtomicBool::new(false),
    );
    assert!(
        !read.failed && read.text.contains("guest-only"),
        "{}",
        read.text
    );
    let woke = backend.pool.generations().unwrap();
    assert_eq!(woke.len(), 1);
    assert_ne!(woke, owned);
    woke
}

fn assert_full_before_hashing(backend: &Microvm) {
    let path = std::env::temp_dir().join(format!("ev-wrong-pin-{}", new_id()));
    fs::write(&path, b"not the pinned rootfs").unwrap();
    let mut config = backend.config.clone();
    config.rootfs.path = path.clone();
    backend.pool.check_vm(&config, backend.disk).unwrap();
    let error = backend
        .pool
        .launch_vm(&config, backend.disk, &|| false)
        .unwrap_err();
    fs::remove_file(path).unwrap();
    assert!(error.to_string().contains("at capacity"), "{error}");
}

fn verify_retry(
    backend: &Microvm,
    fixture: &Fixture,
    session: &Arc<Session>,
    pod: &Pod,
    id: &str,
    owned: &[ev_vm::pool::Generation],
) {
    crate::tests::wait(|| cwd(session).join("sentinel").is_file());
    let sentinel = cwd(session).join("sentinel");
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "guest-only");
    let wrote = session.toolset().execute(
        &call("write_file", json!({"path":"sentinel","content":"final"})),
        &AtomicBool::new(false),
    );
    assert!(!wrote.failed, "{}", wrote.text);
    backend.cut_export.store(true, Ordering::Relaxed);
    let error = fixture
        .manager
        .archive(id, "client", false, false)
        .unwrap_err();
    assert!(
        error.to_string().contains("invalid microVM export size"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "guest-only");
    assert_eq!(backend.pool.generations().unwrap(), owned);
    assert!(backend.connect(pod).is_err(), "sealed guest admitted tools");
    fixture.manager.archive(id, "client", false, false).unwrap();
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "final");
    assert_eq!(backend.uid(pod).unwrap(), None);
    assert_eq!(backend.pool.generations().unwrap(), []);
}
