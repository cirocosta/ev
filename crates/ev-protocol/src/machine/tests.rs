use super::*;

fn creation() -> Create {
    Create {
        operation: "c".repeat(32),
        id: "a".repeat(32),
        store_id: "b".repeat(32),
        name: "worker-1".into(),
        image: "d".repeat(64),
        root_disk: "/owned/root".into(),
        data_disk: "/owned/data".into(),
        cpus: 2,
        memory_mib: 512,
        build: "test-build".into(),
        api: 1,
    }
}
fn file(inode: u64) -> FileIdentity {
    FileIdentity {
        device: 1,
        inode,
        size: 4096,
    }
}
fn event(s: &State, transition: Transition) -> Event {
    Event {
        seq: s.seq() + 1,
        time_ms: 1,
        transition,
    }
}
fn apply(s: &mut State, t: Transition) {
    *s = s.apply(&event(s, t)).unwrap();
}
fn reject(s: &State, t: Transition) {
    let before = s.clone();
    assert!(s.apply(&event(s, t)).is_err());
    assert_eq!(*s, before);
}
fn prepared() -> State {
    let mut s = State::default();
    let c = creation();
    apply(&mut s, Transition::Create(c.clone()));
    apply(
        &mut s,
        Transition::Storage(Storage {
            machine: c.id,
            operation: c.operation,
            root: file(1),
            data: file(2),
        }),
    );
    s
}
fn start(s: &State) -> Start {
    let generation = s.start().map_or(1, |s| s.run.generation + 1);
    let id = runtime_id(&s.creation().unwrap().id, generation);
    Start {
        run: Run {
            generation,
            id: id.clone(),
        },
        operation: "e".repeat(32),
        directory: format!("/owned/run/{id}"),
        config: "f".repeat(64),
    }
}
fn started(s: &State) -> Started {
    let p = ProcessIdentity {
        pid: 10,
        boot_id: "00000000-0000-0000-0000-000000000001".into(),
        start_ticks: 100,
        executable: file(3),
    };
    Started {
        run: s.start().unwrap().run.clone(),
        operation: s.start().unwrap().operation.clone(),
        vmm: ProcessIdentity {
            pid: 11,
            start_ticks: 200,
            executable: file(4),
            ..p.clone()
        },
        supervisor: p,
    }
}
fn ready(s: &State) -> Ready {
    let c = s.creation().unwrap();
    let start = s.start().unwrap();
    Ready {
        run: start.run.clone(),
        operation: start.operation.clone(),
        machine: c.id.clone(),
        store: c.store_id.clone(),
        build: c.build.clone(),
        api: c.api,
    }
}
fn failure(s: &State) -> Failure {
    Failure {
        run: s.start().map(|s| s.run.clone()),
        operation: s.operation().unwrap().into(),
        message: "inspect the worker".into(),
    }
}

#[test]
fn bootstrap_retains_intent_and_copies_payloads() {
    let mut s = State::default();
    let mut e = event(&s, Transition::Create(creation()));
    s = s.apply(&e).unwrap();
    if let Transition::Create(c) = &mut e.transition {
        c.build = "mutated".into();
    }
    let f = event(&s, Transition::Failure(failure(&s)));
    s = s.apply(&f).unwrap();
    let encoded = serde_json::to_vec(&f).unwrap();
    let decoded: Event = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded, f);
    assert_eq!(s.creation().unwrap().build, "test-build");
    assert_eq!(s.phase(), Some(Phase::Preparing));
    let mut wrong = failure(&s);
    wrong.operation = "9".repeat(32);
    reject(&s, Transition::Failure(wrong));
    apply(
        &mut s,
        Transition::Storage(Storage {
            machine: creation().id,
            operation: creation().operation,
            root: file(1),
            data: file(2),
        }),
    );
    assert_eq!(s.phase(), Some(Phase::Prepared));
    assert!(s.failure().is_none());
}

#[test]
fn stop_fences_late_start_and_all_old_completions() {
    let mut s = prepared();
    let first = start(&s);
    apply(&mut s, Transition::Start(first.clone()));
    let f = failure(&s);
    apply(&mut s, Transition::Failure(f.clone()));
    reject(&s, Transition::Start(start(&s)));
    let stop = Stop {
        run: first.run.clone(),
        operation: "9".repeat(32),
    };
    apply(&mut s, Transition::Stop(stop.clone()));
    let p = started(&s);
    apply(&mut s, Transition::Started(p.clone()));
    assert_eq!(s.phase(), Some(Phase::Stopping));
    assert_eq!(s.started().unwrap(), &p);
    let r = ready(&s);
    reject(&s, Transition::Ready(r.clone()));
    reject(&s, Transition::Failure(f.clone()));
    reject(&s, Transition::Started(p.clone()));
    let stopped = Stopped {
        run: first.run,
        operation: stop.operation,
        clean: false,
    };
    apply(&mut s, Transition::Stopped(stopped.clone()));
    assert_eq!(s.storage().unwrap().data.inode, 2);
    let next = start(&s);
    apply(&mut s, Transition::Start(next));
    for t in [
        Transition::Started(p),
        Transition::Ready(r),
        Transition::Failure(f),
        Transition::Stopped(stopped),
    ] {
        reject(&s, t);
    }
}

#[test]
fn readiness_requires_exact_guest_and_started_operation() {
    let mut s = prepared();
    let st = start(&s);
    apply(&mut s, Transition::Start(st));
    let r = ready(&s);
    reject(&s, Transition::Ready(r.clone()));
    let p = started(&s);
    apply(&mut s, Transition::Started(p.clone()));
    for field in 0..6 {
        let mut wrong = r.clone();
        match field {
            0 => wrong.machine = "8".repeat(32),
            1 => wrong.store = "8".repeat(32),
            2 => wrong.build = "wrong".into(),
            3 => wrong.api += 1,
            4 => wrong.operation = "8".repeat(32),
            _ => wrong.run.generation += 1,
        }
        reject(&s, Transition::Ready(wrong));
    }
    apply(&mut s, Transition::Ready(r));
    assert_eq!(s.phase(), Some(Phase::LocalReady));
    let f = failure(&s);
    apply(&mut s, Transition::Failure(f));
    assert_eq!(s.phase(), Some(Phase::Running));
    assert!(s.ready().is_none());
    assert_eq!(s.started(), Some(&p));
    assert!(s.runtime_unresolved());
}

#[test]
fn clean_stop_requires_intent_and_restart_requires_fresh_identity() {
    let mut s = prepared();
    let st = start(&s);
    apply(&mut s, Transition::Start(st.clone()));
    let mut stopped = Stopped {
        run: st.run.clone(),
        operation: st.operation,
        clean: true,
    };
    reject(&s, Transition::Stopped(stopped.clone()));
    stopped.clean = false;
    apply(&mut s, Transition::Stopped(stopped));
    let mut next = start(&s);
    next.run.id = st.run.id;
    reject(&s, Transition::Start(next));
    let next = start(&s);
    apply(&mut s, Transition::Start(next.clone()));
    let stop = Stop {
        run: next.run.clone(),
        operation: "9".repeat(32),
    };
    apply(&mut s, Transition::Stop(stop.clone()));
    apply(
        &mut s,
        Transition::Stopped(Stopped {
            run: next.run,
            operation: stop.operation,
            clean: true,
        }),
    );
    assert!(s.stopped().unwrap().clean);
    assert!(!s.runtime_unresolved());
}

#[test]
fn rejects_ambiguous_authority_and_immutable_storage() {
    let s = State::default();
    let mut e = event(&s, Transition::Create(creation()));
    e.seq = 2;
    assert!(s.apply(&e).is_err());
    e.seq = 1;
    e.time_ms = 0;
    assert!(s.apply(&e).is_err());
    let mut s = prepared();
    reject(&s, Transition::Create(creation()));
    reject(&s, Transition::Storage(s.storage().unwrap().clone()));
    let mut p = State::default();
    apply(&mut p, Transition::Create(creation()));
    let mut storage = s.storage().unwrap().clone();
    storage.data = storage.root.clone();
    reject(&p, Transition::Storage(storage));
    let st = start(&s);
    apply(&mut s, Transition::Start(st));
    let mut p = started(&s);
    p.vmm.pid = p.supervisor.pid;
    reject(&s, Transition::Started(p));
    let mut p = started(&s);
    p.vmm.boot_id = "00000000-0000-0000-0000-000000000002".into();
    reject(&s, Transition::Started(p));
}

#[test]
fn rejects_noncanonical_paths_and_invalid_configuration() {
    for path in [
        "relative",
        "/owned/../root",
        "/owned/./root",
        "/owned//root",
        "/owned/root/",
        "/owned/\0root",
    ] {
        let mut c = creation();
        c.root_disk = path.into();
        reject(&State::default(), Transition::Create(c));
    }
    for n in 0..12 {
        let mut c = creation();
        match n {
            0 => c.store_id.clone_from(&c.id),
            1 => c.id = "A".repeat(32),
            2 => c.operation.clear(),
            3 => c.image = "d".repeat(63),
            4 => c.name = "-worker".into(),
            5 => c.cpus = 0,
            6 => c.cpus = 33,
            7 => c.memory_mib = 127,
            8 => c.memory_mib = 65537,
            9 => c.build = "bad\ntext".into(),
            10 => c.api = 0,
            _ => c.data_disk.clone_from(&c.root_disk),
        }
        reject(&State::default(), Transition::Create(c));
    }
    // invalid UTF-8 is unrepresentable as a Rust String and rejected by the codec.
    assert!(
        serde_json::from_slice::<Event>(
            b"{\"seq\":1,\"time_ms\":1,\"transition\":{\"create\":\"\xff\"}}"
        )
        .is_err()
    );
}

#[test]
fn strict_codec_rejects_duplicates_unknown_fields_and_trailing_input() {
    let json =
        serde_json::to_string(&event(&State::default(), Transition::Create(creation()))).unwrap();
    let bad = [
        json.replacen("\"seq\":1", "\"seq\":1,\"seq\":1", 1),
        json.replacen("\"seq\":1", "\"seq\":1,\"SEQ\":1", 1),
        json.replacen("\"cpus\":2", "\"cpus\":2,\"cpus\":2", 1),
        json.replacen("\"cpus\":2", "\"cpus\":2,\"future\":0", 1),
        json.replace("\"create\"", "\"future\""),
        json.replacen("\"transition\":", "\"transition\":{},\"transition\":", 1),
        format!("{json} {{}}"),
        "{\"seq\":1,\"time_ms\":1,\"transition\":{\"stop\":{\"run\":{\"generation\":1,\"generation\":1,\"id\":\"x\"},\"operation\":\"x\"}}}".into(),
    ];
    for value in bad {
        assert!(
            serde_json::from_str::<Event>(&value).is_err(),
            "accepted {value}"
        );
    }
    let payload = serde_json::to_string(&creation()).unwrap();
    for value in [
        format!("{{\"create\":{payload},\"create\":{payload}}}"),
        format!(
            "{{\"create\":{payload},\"failure\":{{\"run\":null,\"operation\":\"c\",\"message\":\"failed\"}}}}"
        ),
    ] {
        assert!(serde_json::from_str::<Transition>(&value).is_err());
    }
}

#[test]
fn strict_codec_requires_named_objects_at_every_depth() {
    use serde_json::json;

    fn rejects<T: serde::de::DeserializeOwned>(value: serde_json::Value) {
        let encoded = value.to_string();
        assert!(
            serde_json::from_value::<T>(value).is_err(),
            "accepted {encoded}"
        );
    }
    let file = json!({"device": 1, "inode": 2, "size": 3});
    let run = json!({"generation": 1, "id": "runtime"});
    let process = json!({"pid": 1, "boot_id": "boot", "start_ticks": 1, "executable": file});
    rejects::<Event>(json!([1, 1, {"create": creation()}]));
    rejects::<Create>(json!([
        "op", "id", "store", "name", "image", "root", "data", 1, 128, "build", 1
    ]));
    rejects::<FileIdentity>(json!([1, 2, 3]));
    rejects::<Storage>(json!(["machine", "op", file, file]));
    rejects::<Run>(json!([1, "runtime"]));
    rejects::<Start>(json!([run, "op", "dir", "config"]));
    rejects::<ProcessIdentity>(json!([1, "boot", 1, file]));
    rejects::<Started>(json!([run, "op", process, process]));
    rejects::<Ready>(json!([run, "op", "machine", "store", "build", 1]));
    rejects::<Stop>(json!([run, "op"]));
    rejects::<Stopped>(json!([run, "op", false]));
    rejects::<Failure>(json!([null, "op", "message"]));
    rejects::<Event>(
        json!({"seq": 1, "time_ms": 1, "transition": {"stop": {"run": [1, "runtime"], "operation": "op"}}}),
    );
}

#[test]
fn stable_runtime_identity_and_overflow_fences() {
    assert_eq!(
        runtime_id(&"a".repeat(32), 1),
        "b6885b80a24adb23a3335f9a23e93da0"
    );
    assert_ne!(
        runtime_id(&"a".repeat(32), 1),
        runtime_id(&"a".repeat(32), 2)
    );
    let s = State {
        seq: u64::MAX,
        ..State::default()
    };
    assert!(
        s.apply(&Event {
            seq: 0,
            time_ms: 1,
            transition: Transition::Create(creation())
        })
        .is_err()
    );
    let mut s = prepared();
    let st = start(&s);
    apply(&mut s, Transition::Start(st.clone()));
    apply(
        &mut s,
        Transition::Stopped(Stopped {
            run: st.run,
            operation: st.operation,
            clean: false,
        }),
    );
    s.start.as_mut().unwrap().run.generation = u64::MAX;
    let mut st = start(&prepared());
    st.run.generation = 0;
    reject(&s, Transition::Start(st));
}
