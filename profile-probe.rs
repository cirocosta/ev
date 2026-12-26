
// Scratch-only actual owned-runtime workload. Not part of the change.
#[cfg(feature = "perf")]
#[test]
#[ignore]
fn linked_observation_profile_probe() {
    use std::hint::black_box;
    let provider = crate::tests::Gated::default();
    let fixture = Fixture::with(|config| config.runtime = Some(Arc::new(provider.clone())));
    let _release = ReleaseOnDrop(provider);
    let parent = fixture.session("root", &new_id(), None);
    let scope = Scope::new(&parent);
    let children: Vec<_> = (0..20).map(|n| fixture.child(&parent, "worker", &format!("call-{n}"))).collect();
    let ids: Vec<_> = children.iter().map(|child| child.id()).collect();
    let refs: Vec<_> = ids.iter().map(String::as_str).collect();
    for child in &children {
        child.submit("client", input("work")).unwrap();
    }
    wait(|| {
        let timing = fixture.manager.timing();
        ids.iter().all(|id| timing.sessions.iter().any(|row| &row.id == id && row.turn.model_ns > 0))
    });
    let before: Vec<_> = std::iter::once(&parent).chain(&children).map(|s| s.events()).collect();
    let before_loaded = lock(&fixture.manager.sessions).len();
    let sample = |ids: &[&str], status| {
        let rows = fixture.manager.observe_linked(&scope.parent, &scope.incarnation, &scope.lineage, ids).unwrap();
        assert!(rows.iter().all(|row| row.status == status));
        black_box(rows);
    };
    sample(&refs, ObservedRunning);
    let scenario = std::env::var("LINKED_PROBE").unwrap_or_else(|_| "twenty".into());
    let repetitions: u64 = std::env::var("LINKED_REPS").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000);
    for _ in 0..3 {
        let count_before = crate::perf::alloc::counted();
        let start = Instant::now();
        if scenario == "busy" {
            let held = lock(&parent.inner);
            for _ in 0..repetitions {
                sample(black_box(&refs), Unknown);
            }
            drop(held);
        } else if scenario == "idle" {
            for _ in 0..repetitions { black_box(&refs); }
        } else {
            let records = if scenario == "one" { &refs[..1] } else { &refs[..] };
            for _ in 0..repetitions {
                sample(black_box(records), ObservedRunning);
            }
        }
        let elapsed = start.elapsed();
        let after = crate::perf::alloc::counted();
        eprintln!("linked_probe scenario={scenario} calls={repetitions} total_ns={} ns_per_call={} allocs={} bytes={}", elapsed.as_nanos(), elapsed.as_nanos() / u128::from(repetitions), after.allocs-count_before.allocs, after.bytes-count_before.bytes);
    }
    assert_eq!(before, std::iter::once(&parent).chain(&children).map(|s| s.events()).collect::<Vec<_>>());
    assert_eq!(before_loaded, lock(&fixture.manager.sessions).len());
}
