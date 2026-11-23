use super::*;
use crate::json;
use ev_remote::compute::Started;
use ev_tools::worker::Link;
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Pods whose checks take `delay`, or a second on context `hung`, fail
/// on context `unreachable`, and panic on context `panics`; nothing else
/// is used.
#[derive(Default)]
struct Slow {
    delay: Duration,
    running: AtomicUsize,
    most: AtomicUsize,
    checks: AtomicUsize,
}

impl Pods for Slow {
    fn start(
        &self,
        _: &Pod,
        _: &dyn Fn(&str),
        _: &dyn Fn() -> bool,
    ) -> std::result::Result<Started, String> {
        Err("unused".into())
    }
    fn unpack(&self, _: &Pod, _: &mut dyn Read) -> std::result::Result<(), String> {
        Err("unused".into())
    }
    fn connect(&self, _: &Pod) -> io::Result<Link> {
        Err(io::Error::other("unused"))
    }
    fn uid(&self, _: &Pod) -> std::result::Result<Option<String>, String> {
        Err("unused".into())
    }
    fn gone(&self, _: &Pod, _: Duration) -> std::result::Result<bool, String> {
        Err("unused".into())
    }
    fn pack(
        &self,
        _: &Pod,
        _: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        Err("unused".into())
    }
    fn snapshot(
        &self,
        _: &Pod,
        _: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        Err("unused".into())
    }
    fn delete(&self, _: &Pod) -> std::result::Result<(), String> {
        Err("unused".into())
    }
    fn check(&self, pod: &Pod) -> std::result::Result<(), String> {
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        self.checks.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(if pod.context == "hung" {
            Duration::from_secs(1)
        } else {
            self.delay
        });
        self.running.fetch_sub(1, Ordering::SeqCst);
        assert_ne!(pod.context, "panics", "the fake check panics");
        if pod.context == "unreachable" {
            return Err("cannot reach context unreachable".into());
        }
        Ok(())
    }
}

fn slow(delay: Duration) -> (Arc<Slow>, Arc<dyn Pods>) {
    let fake = Arc::new(Slow {
        delay,
        ..Slow::default()
    });
    let pods: Arc<dyn Pods> = fake.clone();
    (fake, pods)
}

/// The pod a pool's check names, as placement would, for listings
/// without a manager.
fn target(pool: &Pool) -> Pod {
    Pod {
        provider: "kubernetes".into(),
        context: pool.context.clone(),
        namespace: "ev".into(),
        name: format!("ev-{CHECK_ID}"),
        image: "rust:1".into(),
        session: CHECK_ID.into(),
        workspace: std::path::PathBuf::new(),
        home: ev_remote::compute::HOME.into(),
        environment: BTreeMap::new(),
        mounts: BTreeMap::new(),
        spec: serde_json::Map::new(),
        limits: ev_remote::compute::Limits::default(),
    }
}

fn list(
    listing: &Listing,
    refresh: bool,
    pods: &Arc<dyn Pods>,
    settings: Value,
    sessions: Vec<Value>,
) -> Vec<ComputePool> {
    listing
        .pools(
            refresh,
            pods,
            || Ok(settings),
            || Ok(sessions),
            |pool: &Pool| Ok(target(pool)),
        )
        .unwrap()
}

fn status<'a>(listed: &'a [ComputePool], name: &str) -> &'a str {
    &listed.iter().find(|pool| pool.name == name).unwrap().status
}

/// Wait until no check holds a slot.
fn settled(listing: &Listing) {
    let until = Instant::now() + Duration::from_secs(10);
    while *lock(&listing.slots.running) > 0 {
        assert!(Instant::now() < until, "a check kept its slot");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn at_most_four_checks_run_at_once() {
    let (fake, pods) = slow(Duration::from_millis(100));
    let pools: serde_json::Map<String, Value> = (0..10)
        .map(|n| (format!("p{n}"), json!({"context": "kind-ev"})))
        .collect();
    let listed = list(
        &Listing::default(),
        false,
        &pods,
        json!({ "compute": pools }),
        Vec::new(),
    );
    assert_eq!(listed.len(), 10);
    assert!(listed.iter().all(|pool| pool.status == "ok"), "{listed:?}");
    assert_eq!(fake.checks.load(Ordering::SeqCst), 10);
    assert!(fake.most.load(Ordering::SeqCst) <= 4);
}

#[test]
fn a_hung_check_keeps_its_slot_and_the_listing_keeps_its_deadline() {
    let (_, pods) = slow(Duration::ZERO);
    // one slot: the first hung check takes it, so the second finds none.
    let listing = Listing::new(1, Duration::from_millis(200));
    let settings = json!({"compute": {"a": {"context": "hung"}, "b": {"context": "hung"}}});
    let started = Instant::now();
    let listed = list(&listing, false, &pods, settings, Vec::new());
    assert!(started.elapsed() < Duration::from_millis(900), "{listed:?}");
    assert_eq!(status(&listed, "a"), "no answer within 0.2s");
    assert_eq!(
        status(&listed, "b"),
        "not checked within 0.2s: earlier checks were still running"
    );
    // once the hung check ends, its slot serves the next listing.
    settled(&listing);
    let listed = list(
        &listing,
        true,
        &pods,
        json!({"compute": {"unreachable": {}}}),
        Vec::new(),
    );
    assert_eq!(
        status(&listed, "unreachable"),
        "cannot reach context unreachable"
    );
}

#[test]
fn many_pools_take_no_longer_than_the_deadline() {
    let (_, pods) = slow(Duration::ZERO);
    let listing = Listing::new(4, Duration::from_millis(300));
    let pools: serde_json::Map<String, Value> = (0..20)
        .map(|n| (format!("p{n:02}"), json!({"context": "hung"})))
        .collect();
    let started = Instant::now();
    let listed = list(
        &listing,
        false,
        &pods,
        json!({ "compute": pools }),
        Vec::new(),
    );
    assert!(started.elapsed() < Duration::from_millis(900));
    let unanswered = listed
        .iter()
        .filter(|pool| pool.status == "no answer within 0.3s")
        .count();
    let unchecked = listed
        .iter()
        .filter(|pool| pool.status.starts_with("not checked within 0.3s"))
        .count();
    assert_eq!((unanswered, unchecked), (4, 16), "{listed:?}");
    settled(&listing);
}

#[test]
fn a_check_that_panics_fails_and_frees_its_slot() {
    let (_, pods) = slow(Duration::ZERO);
    let listing = Listing::new(1, Duration::from_secs(5));
    let settings = json!({"compute": {"a": {"context": "panics"}, "b": {"context": "kind-ev"}}});
    let listed = list(&listing, false, &pods, settings, Vec::new());
    assert_eq!(status(&listed, "a"), "the check failed");
    assert_eq!(status(&listed, "b"), "ok");
    settled(&listing);
}

#[test]
fn one_listing_serves_callers_for_a_few_seconds_unless_refreshed() {
    let (fake, pods) = slow(Duration::from_millis(100));
    let listing = Listing::default();
    let reads = AtomicUsize::new(0);
    let read = || {
        reads.fetch_add(1, Ordering::SeqCst);
        // long enough that every caller asks while the first lists.
        std::thread::sleep(Duration::from_millis(500));
        Ok(json!({"compute": {"kind-ev": {}, "colima": {}}}))
    };
    // callers at the same time share one run of checks, refreshing or not.
    for refresh in [false, true] {
        let before = reads.load(Ordering::SeqCst);
        let gate = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    gate.wait();
                    listing
                        .pools(
                            refresh,
                            &pods,
                            read,
                            || Ok(Vec::new()),
                            |pool| Ok(target(pool)),
                        )
                        .unwrap()
                });
            }
        });
        assert_eq!(
            reads.load(Ordering::SeqCst),
            before + 1,
            "refresh {refresh}"
        );
    }
    assert_eq!(fake.checks.load(Ordering::SeqCst), 4);
    // a fresh listing serves a later caller; a refresh lists again.
    listing
        .pools(
            false,
            &pods,
            read,
            || Ok(Vec::new()),
            |pool| Ok(target(pool)),
        )
        .unwrap();
    assert_eq!(fake.checks.load(Ordering::SeqCst), 4);
    listing
        .pools(
            true,
            &pods,
            read,
            || Ok(Vec::new()),
            |pool| Ok(target(pool)),
        )
        .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 3);
    assert_eq!(fake.checks.load(Ordering::SeqCst), 6);
}

#[test]
fn no_pools_skip_sessions_on_first_list_and_refresh() {
    let (fake, pods) = slow(Duration::ZERO);
    let listing = Listing::default();
    let settings_reads = AtomicUsize::new(0);
    for (refresh, settings, expected_reads) in [
        (false, json!({}), 1),
        (false, json!({"compute": {"configured": {}}}), 1),
        (true, json!({"compute": {}}), 2),
    ] {
        let listed = listing
            .pools(
                refresh,
                &pods,
                || {
                    settings_reads.fetch_add(1, Ordering::SeqCst);
                    Ok(settings)
                },
                || panic!("empty listings must not read the session catalogue"),
                |_| panic!("empty listings have no pods to prepare"),
            )
            .unwrap();
        assert_eq!(listed, [] as [ev_protocol::ComputePool; 0]);
        assert_eq!(settings_reads.load(Ordering::SeqCst), expected_reads);
    }
    assert_eq!(fake.checks.load(Ordering::SeqCst), 0);
}

#[test]
fn malformed_compute_settings_are_not_cached_as_an_empty_listing() {
    let (_, pods) = slow(Duration::ZERO);
    let listing = Listing::default();
    for malformed in [json!(null), json!([]), json!("not a pool map")] {
        let error = listing
            .pools(
                false,
                &pods,
                || Ok(json!({"compute": malformed})),
                || panic!("malformed settings must not read the session catalogue"),
                |_| panic!("malformed settings have no pods to prepare"),
            )
            .unwrap_err();
        assert_eq!(
            error.message,
            "settings compute must be an object of entries by name"
        );
    }
}

#[test]
fn pools_list_their_labels_settings_errors_and_open_sessions() {
    let (fake, pods) = slow(Duration::ZERO);
    let settings = json!({"compute": {
        "gpu": {"context": "kind-ev", "idle": "5m", "explicit": true,
            "labels": {"accelerator": "l4"}},
        "box": {"provider": "ssh"},
        "bad": {"zone": "a"},
        "old": {"provider": "podman"},
        "prod": {"context": "elsewhere"},
        "Upper": {"labels": {"OS": "x"}},
        "kind-ev": {},
    }});
    let pod = |pool: &str, context: &str, status: &str| json!({"status": status, "pod": {"pool": pool, "context": context}});
    let sessions = vec![
        pod("gpu", "kind-ev", "idle"),
        pod("gpu", "kind-ev", "running"),
        pod("gpu", "kind-ev", "closed"),
        // the pool a pod recorded, not its context, counts it.
        pod("kind-ev", "kind-ev", "idle"),
        pod("gone", "elsewhere", "idle"),
        json!({"status": "idle"}),
    ];
    let listed = list(&Listing::default(), false, &pods, settings, sessions);
    let names: Vec<_> = listed.iter().map(|pool| pool.name.as_str()).collect();
    assert_eq!(
        names,
        ["Upper", "bad", "box", "gpu", "kind-ev", "old", "prod"]
    );
    let gpu = listed.iter().find(|pool| pool.name == "gpu").unwrap();
    assert_eq!(
        gpu,
        &ComputePool {
            name: "gpu".into(),
            provider: "kubernetes".into(),
            context: "kind-ev".into(),
            labels: BTreeMap::from([
                ("accelerator".into(), "l4".into()),
                ("os".into(), "linux".into()),
                ("pool".into(), "gpu".into()),
                ("provider".into(), "kubernetes".into()),
            ]),
            explicit: true,
            idle: "5m".into(),
            status: "ok".into(),
            sessions: 2,
        }
    );
    let session_count = |name: &str| {
        listed
            .iter()
            .find(|pool| pool.name == name)
            .unwrap()
            .sessions
    };
    assert_eq!(session_count("kind-ev"), 1);
    assert_eq!(session_count("prod"), 0);
    let found = listed.iter().find(|pool| pool.name == "box").unwrap();
    assert_eq!(
        (found.provider.as_str(), found.labels["provider"].as_str()),
        ("ssh", "ssh")
    );
    assert!(
        status(&listed, "bad").starts_with("settings compute.bad: unknown field `zone`"),
        "{listed:?}"
    );
    assert_eq!(
        status(&listed, "old"),
        "settings compute.old.provider must be kubernetes, docker, or ssh"
    );
    assert!(status(&listed, "Upper").starts_with("settings compute.Upper.labels.OS: "));
    let old = listed.iter().find(|pool| pool.name == "old").unwrap();
    assert_eq!(old.provider, "");
    // only pools with valid settings are checked.
    assert_eq!(fake.checks.load(Ordering::SeqCst), 4);
}
