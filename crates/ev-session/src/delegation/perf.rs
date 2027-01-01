//! What a parent loaded after a crash reads, under its lock, to follow its
//! children again (`make server-perf`).
use super::*;
use crate::perf::{self, Mix, Timer};
use std::{fs, hint::black_box};

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_delegation_resume() {
    perf::header("the start records of a loaded parent's unfinished children");
    let root = perf::scratch("delegation-resume");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    let id = perf::id(1);
    let mut records = perf::journal(&id, root.to_str().unwrap(), 10_000, Mix::Real);
    let time = records[0]["time"].clone();
    let turn = perf::id(7);
    records.push(json!({"type":"input","input":{"id":perf::id(8),"mode":"queue","text":"go"}}));
    records.push(json!({"type":"turn.start","turn_start":{"id":turn}}));
    records
        .push(json!({"type":"message","message":{"role":"user","input":perf::id(8),"text":"go"}}));
    // finished first, as a parent that delegated for a while holds them.
    let children: Vec<_> = (0..150)
        .map(|n| ev_protocol::child_id(&id, &format!("call-{n}")))
        .collect();
    let report = "crates/ev-session/src/lib.rs:12 checks the cursor\n".repeat(80);
    for (n, child) in children.iter().enumerate() {
        records.extend([
            json!({"type":"delegation","delegation":{"action":"start","child":child,
                "call":format!("call-{n}"),"cwd":"/work","status":"starting",
                "task":"Read the journal code and report.\n".repeat(60)}}),
            json!({"type":"delegation","delegation":{"action":"update","child":child,
                "status":"running"}}),
        ]);
        if n < 100 {
            records.push(json!({"type":"delegation","delegation":{"action":"update",
                "child":child,"status":"done","text":report}}));
        }
    }
    records.push(json!({"type":"turn.end","turn_end":{"id":turn,"status":"done"}}));
    for (seq, record) in records.iter_mut().enumerate() {
        record["seq"] = json!(seq + 1);
        record["time"] = time.clone();
    }
    let bytes = perf::encode(&records);
    perf::write(&directory, &id, &bytes);
    let manager = Manager::open(crate::Config::new(directory)).unwrap();
    let session = manager.get(&id).unwrap();
    let owner = lock(&session.inner);
    for running in [0, 1, 10, 50] {
        let unfinished = &children[children.len() - running..];
        let samples = perf::repeat(2, 20, Duration::from_secs(1), || {
            let wanted = unfinished.iter().map(String::as_str).collect();
            let timer = Timer::start();
            let intents = black_box(start_intents(&owner, wanted));
            let sample = timer.stop();
            assert_eq!(intents.len(), running);
            sample
        });
        perf::report(
            "delegation.resume",
            &format!("{running} of 150 running"),
            records.len() as u64,
            bytes.len() as u64,
            &samples,
        );
    }
    drop(owner);
    drop(session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
