use ev_store::{
    Error,
    memory::{self, Draft, Edit, Fact, FactSource, Pool, Store},
};
use std::{collections::BTreeMap, fs::OpenOptions, io::Write};

fn draft(level: &str, text: &str) -> Draft {
    Draft {
        level: level.into(),
        scope: if level == "project" {
            "github.com/cirocosta/ev".into()
        } else {
            String::new()
        },
        text: text.into(),
        ..Draft::default()
    }
}
#[cfg(target_os = "linux")]
#[test]
fn memory_opens_at_the_journal_file_size_limit() {
    use std::os::unix::fs::OpenOptionsExt as _;
    const FIXTURE: &str = "EV_MEMORY_REPLAY_FILE_LIMIT_FIXTURE";
    if let Some(path) = std::env::var_os(FIXTURE) {
        use rustix::process::{Resource, Rlimit, setrlimit};
        let path = std::path::PathBuf::from(path);
        let length = std::fs::metadata(path.join("machine.jsonl")).unwrap().len();
        setrlimit(
            Resource::Fsize,
            Rlimit {
                current: Some(length),
                maximum: Some(length),
            },
        )
        .unwrap();
        let store = Store::open(&path, "test").unwrap();
        let mut watch = store.watch(0).unwrap();
        assert_eq!(watch.next_replay_page().unwrap()[0].seq, 1);
        return;
    }
    let dir = private_temp().unwrap();
    let mut journal = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.path().join("machine.jsonl"))
        .unwrap();
    writeln!(
        journal,
        r#"{{"id":"m0000000001","level":"machine","text":"fixture"}}"#
    )
    .unwrap();
    // piped: under the childs file size limit, libtests own report
    // fails to reach a stdout that is a regular file past that size.
    let output = std::process::Command::new("sh")
        .args(["-c", "trap '' XFSZ; exec \"$@\"", "replay-file-limit"])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "memory_opens_at_the_journal_file_size_limit",
            "--nocapture",
        ])
        .env(FIXTURE, dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn replay_rejects_rewritten_journal_bytes() {
    let dir = private_temp().unwrap();
    let store = Store::open(dir.path(), "test").unwrap();
    let committed = store
        .add(
            draft("machine", "Committed text"),
            FactSource::default(),
            false,
        )
        .unwrap();
    let path = dir.path().join("machine.jsonl");
    let original = std::fs::read_to_string(&path).unwrap();
    let mut watcher = store.watch(0).unwrap();
    let modified = original.replace("Committed text", "Different text");
    assert_ne!(modified, original);
    assert_eq!(modified.len(), original.len());
    std::fs::write(&path, modified).unwrap();
    assert!(
        watcher.next_replay_page().is_err(),
        "replay emitted a rewritten fact"
    );
    std::fs::write(&path, original.strip_suffix('\n').unwrap().to_owned() + " ").unwrap();
    assert!(
        watcher.next_replay_page().is_err(),
        "replay did not verify the terminating newline"
    );
    std::fs::write(&path, original).unwrap();
    assert_eq!(watcher.next_replay_page().unwrap(), [committed]);
}

#[test]
fn append_rejects_a_journal_with_a_truncated_tail() {
    let dir = private_temp().unwrap();
    {
        let store = Store::open(dir.path(), "test").unwrap();
        store
            .add(draft("machine", "First fact"), FactSource::default(), false)
            .unwrap();
    }
    let store = Store::open(dir.path(), "test").unwrap();
    let mut watcher = store.watch(1).unwrap();
    let path = dir.path().join("machine.jsonl");
    let bytes = std::fs::read(&path).unwrap();
    let tail = bytes.strip_suffix(b"\n").unwrap();
    OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(tail.len() as u64)
        .unwrap();
    assert!(
        store
            .add(
                draft("machine", "Another unrelated fact"),
                FactSource::default(),
                true
            )
            .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), tail);
    assert_eq!(store.seq().unwrap(), 1);
    assert_eq!(watcher.next_replay_page().unwrap(), []);
    assert!(watcher.receiver.try_recv().is_err());
}

#[test]
fn append_rejects_a_replaced_journal_at_the_same_length() {
    let dir = private_temp().unwrap();
    let store = Store::open(dir.path(), "test").unwrap();
    store
        .add(draft("machine", "First fact"), FactSource::default(), false)
        .unwrap();
    let path = dir.path().join("machine.jsonl");
    let bytes = std::fs::read(&path).unwrap();
    std::fs::rename(&path, dir.path().join("original.jsonl")).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    assert!(
        store
            .add(
                draft("machine", "Another unrelated fact"),
                FactSource::default(),
                true
            )
            .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(store.seq().unwrap(), 1);
}

#[test]
fn fact_length_error_counts_normalized_unicode_characters() {
    assert_eq!(memory::check_text("  a  \n b  ").unwrap(), "a b");
    let error = memory::check_text(&format!("  {} \n", "界".repeat(301))).unwrap_err();
    assert!(error.to_string().contains("got 301"));
    assert!(error.to_string().contains("after whitespace normalization"));
    assert_eq!(
        memory::check_text(&"界".repeat(300))
            .unwrap()
            .chars()
            .count(),
        300
    );
}

#[test]
fn versions_survive_moves_tombstones_and_restart() {
    let directory = private_temp().unwrap();
    let id;
    {
        let store = Store::open(directory.path(), "alpha").unwrap();
        let version = store
            .add(
                draft("machine", "Build artifacts belong in the scratch directory"),
                FactSource::default(),
                false,
            )
            .unwrap();
        id = version.fact.id.clone();
        let moved = store
            .change(
                &id,
                Edit {
                    level: "project".into(),
                    scope: "github.com/cirocosta/ev".into(),
                    ..Edit::default()
                },
                FactSource::default(),
            )
            .unwrap();
        assert_eq!(moved.len(), 2);
        assert!(moved[0].fact.forgotten);
        assert_eq!(
            store.facts("machine", "", true).unwrap(),
            [] as [ev_store::memory::Fact; 0]
        );
        assert_eq!(
            store
                .facts("project", "github.com/cirocosta/ev", false)
                .unwrap()
                .len(),
            1
        );
        store
            .change(
                &id,
                Edit {
                    forgotten: Some(true),
                    ..Edit::default()
                },
                FactSource::default(),
            )
            .unwrap();
        assert_eq!(
            store
                .facts("project", "github.com/cirocosta/ev", false)
                .unwrap(),
            [] as [ev_store::memory::Fact; 0]
        );
    }
    let store = Store::open(directory.path(), "alpha").unwrap();
    assert_eq!(store.history(&id).unwrap().len(), 4);
    assert!(store.get(&id).unwrap().unwrap().forgotten);
    store
        .change(
            &id,
            Edit {
                forgotten: Some(false),
                ..Edit::default()
            },
            FactSource::default(),
        )
        .unwrap();
    assert!(!store.get(&id).unwrap().unwrap().forgotten);
}
#[test]
fn restart_removes_torn_tail_before_next_append() {
    let directory = private_temp().unwrap();
    {
        let store = Store::open(directory.path(), "alpha").unwrap();
        store
            .add(
                draft("machine", "Keep benchmark data on persistent storage"),
                FactSource::default(),
                false,
            )
            .unwrap();
    }
    OpenOptions::new()
        .append(true)
        .open(directory.path().join("machine.jsonl"))
        .unwrap()
        .write_all(b"{\"id\":\"torn")
        .unwrap();
    {
        let store = Store::open(directory.path(), "alpha").unwrap();
        assert_eq!(store.seq().unwrap(), 1);
        store
            .add(
                draft(
                    "machine",
                    "Rust toolchain version is selected by the manifest",
                ),
                FactSource::default(),
                false,
            )
            .unwrap();
    }
    let store = Store::open(directory.path(), "alpha").unwrap();
    assert_eq!(store.seq().unwrap(), 2);
}
#[test]
fn peer_merge_is_idempotent_and_converges_with_ties() {
    let a = private_temp().unwrap();
    let b = private_temp().unwrap();
    let alpha = Store::open(a.path(), "alpha").unwrap();
    let beta = Store::open(b.path(), "beta").unwrap();
    let original = alpha
        .add(
            draft(
                "project",
                "Provider calls must preserve opaque replay items",
            ),
            FactSource::default(),
            false,
        )
        .unwrap();
    let versions = alpha.project_versions("github.com/cirocosta/ev").unwrap();
    assert_eq!(beta.merge(versions.clone()).unwrap(), 1);
    assert_eq!(beta.merge(versions).unwrap(), 0);
    let mut other = original.clone();
    other.by.machine = "zeta".into();
    other.fact.text = "Provider history must preserve message phase and replay".into();
    alpha.merge(vec![other.clone()]).unwrap();
    beta.merge(vec![other]).unwrap();
    assert_eq!(
        alpha.get(&original.fact.id).unwrap(),
        beta.get(&original.fact.id).unwrap()
    );
    assert_eq!(alpha.digests().unwrap(), beta.digests().unwrap());
    assert_eq!(alpha.steward("github.com/cirocosta/ev").unwrap(), "alpha");
}
#[test]
fn project_digests_count_versions_added_after_a_read() {
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "local").unwrap();
    let add = |text: &str| {
        store
            .add(draft("project", text), FactSource::default(), false)
            .unwrap();
    };
    add("Digests follow every project version.");
    let first = store.digests().unwrap();
    assert_eq!(store.digests().unwrap(), first);
    assert_eq!(first["github.com/cirocosta/ev"].count, 1);
    add("A second version moves the digest.");
    let second = store.digests().unwrap();
    assert_eq!(second["github.com/cirocosta/ev"].count, 2);
    assert_ne!(second, first);
    drop(store);
    let reopened = Store::open(directory.path(), "local").unwrap();
    assert_eq!(reopened.digests().unwrap(), second);
}
#[test]
fn a_backdated_merge_moves_a_warm_digest_up_to_a_rejected_record() {
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "local").unwrap();
    let current = store
        .add(
            draft("project", "Digests count backdated peer versions."),
            FactSource::default(),
            false,
        )
        .unwrap();
    let key = "github.com/cirocosta/ev";
    let warm = store.digests().unwrap();
    // older than the latest version, so neither the fact nor the clock moves.
    let mut older = current.clone();
    older.fact.updated = older
        .fact
        .updated
        .map(|time| time - chrono::TimeDelta::days(1));
    older.by.machine = "peer".into();
    let mut oversized = older.clone();
    oversized.by.machine = "other".into();
    oversized.by.session = "s".repeat(64 << 10);
    assert!(store.merge(vec![older.clone(), oversized]).is_err());
    let merged = store.digests().unwrap();
    assert_eq!(merged[key].count, 2);
    assert_ne!(merged[key].sum, warm[key].sum);
    assert_eq!(store.get(&current.fact.id).unwrap(), Some(current.fact));
    assert_eq!(store.merge(vec![older]).unwrap(), 0);
    assert_eq!(store.digests().unwrap(), merged);
    drop(store);
    let reopened = Store::open(directory.path(), "local").unwrap();
    assert_eq!(reopened.digests().unwrap(), merged);
}
#[test]
fn project_digest_has_canonical_history_bytes_and_survives_replay() {
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "local").unwrap();
    assert!(store.digests().unwrap().is_empty());
    store
        .add(
            draft("machine", "Local builds require the fixture server."),
            FactSource::default(),
            false,
        )
        .unwrap();
    assert!(store.digests().unwrap().is_empty());
    let first = "github.com/example/canonical";
    let second = "github.com/\u{e9}/app";
    let revisions = [
        (
            "m0000000001",
            first,
            "2026-01-02T03:04:05Z",
            "air",
            "add",
            false,
        ),
        (
            "m0000000002",
            second,
            "2026-01-02T03:04:05.120000000Z",
            "xps",
            "merge",
            false,
        ),
        (
            "m0000000001",
            first,
            "2026-01-02T03:04:06.0000001Z",
            "xps",
            "edit",
            false,
        ),
        (
            "m0000000002",
            second,
            "2026-01-02T03:04:06-07:00",
            "",
            "edit",
            false,
        ),
        (
            "m0000000001",
            first,
            "2026-01-02T12:04:07+09:00",
            "air",
            "forget",
            true,
        ),
    ]
    .into_iter()
    .map(
        |(id, scope, time, machine, change, forgotten)| memory::Version {
            fact: memory::Fact {
                id: id.into(),
                level: "project".into(),
                scope: scope.into(),
                text: "Preserve canonical memory digest bytes across replay.".into(),
                updated: Some(chrono::DateTime::parse_from_rfc3339(time).unwrap()),
                forgotten,
                ..Default::default()
            },
            by: FactSource {
                machine: machine.into(),
                ..Default::default()
            },
            change: change.into(),
            ..Default::default()
        },
    )
    .collect::<Vec<_>>();
    assert_eq!(store.merge(revisions.clone()).unwrap(), 5);
    assert_eq!(store.merge(revisions).unwrap(), 0);
    // fixed canonical-byte goldens, independent of the digest implementation.
    let expected: BTreeMap<String, memory::Digest> = BTreeMap::from([
        (
            first.into(),
            memory::Digest {
                count: 3,
                sum: "28e4fd2fcc4d3ccacb46b7b2b30e0487".into(),
            },
        ),
        (
            second.into(),
            memory::Digest {
                count: 2,
                sum: "d99b2434dd524d72fe85d18863a80901".into(),
            },
        ),
    ]);
    assert!(store.get("m0000000001").unwrap().unwrap().forgotten);
    assert_eq!(store.digests().unwrap(), expected);
    drop(store);
    let reopened = Store::open(directory.path(), "local").unwrap();
    assert_eq!(reopened.digests().unwrap(), expected);
}

#[test]
fn secrets_and_near_duplicates_are_rejected() {
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "alpha").unwrap();
    assert!(
        store
            .add(
                draft("machine", "password=hunter2"),
                FactSource::default(),
                false
            )
            .is_err()
    );
    let text = "Run journal benchmarks on persistent storage";
    store
        .add(draft("machine", text), FactSource::default(), false)
        .unwrap();
    assert!(matches!(
        store.add(
            draft("machine", "Journal benchmarks run on persistent storage"),
            FactSource::default(),
            false
        ),
        Err(Error::Conflict(_))
    ));
    assert!(memory::secret("api_key=${API_KEY}").is_none());
}
#[test]
fn moved_session_facts_cannot_be_changed_by_broad_store() {
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "alpha").unwrap();
    let fact = store
        .add(
            draft("machine", "The temporary command needs a serial poll"),
            FactSource::default(),
            false,
        )
        .unwrap()
        .fact;
    let moved = store
        .change(
            &fact.id,
            Edit {
                level: "session".into(),
                scope: "a".repeat(32),
                ..Edit::default()
            },
            FactSource::default(),
        )
        .unwrap();
    assert_eq!(moved.len(), 1);
    assert!(moved[0].fact.forgotten);
    assert!(
        store
            .change(&fact.id, Edit::default(), FactSource::default())
            .is_err()
    );
}
#[test]
fn watcher_replay_registration_has_no_gap_and_drops_slow_watchers() {
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "alpha").unwrap();
    let fact = store
        .add(
            draft("machine", "File operations need the session directory"),
            FactSource::default(),
            false,
        )
        .unwrap()
        .fact;
    let mut watcher = store.watch(0).unwrap();
    assert!(watcher.has_replay());
    let mut active = store.watch(1).unwrap();
    for index in 0..257 {
        let seq = index + 2;
        if index == 128 {
            drop(active);
            active = store.watch(seq - 1).unwrap();
            assert!(!active.has_replay());
        }
        store
            .change(
                &fact.id,
                Edit {
                    reason: format!("revision {index}"),
                    ..Edit::default()
                },
                FactSource::default(),
            )
            .unwrap();
        assert_eq!(active.receiver.try_recv().unwrap().seq, seq);
    }
    let page = watcher.next_replay_page().unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].seq, 1);
    assert!(!watcher.has_replay());
    assert!(!active.receiver.is_disconnected());
    assert!(watcher.receiver.is_disconnected());
    assert!(
        watcher
            .receiver
            .iter()
            .map(|version| version.seq)
            .eq(2..=257)
    );
    let page = store.watch(257).unwrap().next_replay_page().unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].seq, 258);
}
#[test]
fn recall_includes_changed_and_forgotten_facts_beyond_budget() {
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "alpha").unwrap();
    let a = store
        .add(
            draft("machine", "Original benchmark directory is temporary"),
            FactSource::default(),
            false,
        )
        .unwrap()
        .fact;
    let b = store
        .add(
            draft("machine", "Provider replay is scoped to model identity"),
            FactSource::default(),
            false,
        )
        .unwrap()
        .fact;
    let seen = BTreeMap::from([(a.id.clone(), a.clone()), (b.id.clone(), b.clone())]);
    store
        .change(
            &a.id,
            Edit {
                text: Some("Benchmark directory must use persistent storage".into()),
                ..Edit::default()
            },
            FactSource::default(),
        )
        .unwrap();
    store
        .change(
            &b.id,
            Edit {
                forgotten: Some(true),
                ..Edit::default()
            },
            FactSource::default(),
        )
        .unwrap();
    let pool = Pool {
        facts: store.facts("machine", "", false).unwrap(),
        ..Pool::default()
    };
    let recalled = memory::recall(&pool, &seen, "unrelated query", 0, false);
    assert_eq!(recalled.facts.len(), 1);
    assert_eq!(recalled.facts[0].id, a.id);
    assert_eq!(recalled.forgotten, vec![b.id]);
}

#[test]
fn indexed_recall_uses_the_first_visible_version_in_id_order() {
    let fact = |id: String, text: &str| Fact {
        id,
        text: text.into(),
        ..Fact::default()
    };
    let seen: BTreeMap<_, _> = (0..64)
        .map(|i| (format!("m{i:02}"), fact(format!("m{i:02}"), "old")))
        .collect();
    let mut pool = Pool::default();
    for id in seen.keys().rev().filter(|id| id.as_str() != "m01") {
        pool.facts.extend([
            Fact {
                forgotten: true,
                ..fact(id.clone(), "forgotten")
            },
            fact(id.clone(), "first"),
            fact(id.clone(), "second"),
        ]);
    }
    let scan = pool.current_facts(0).corrections(&seen);
    let indexed = pool.current_facts(seen.len()).corrections(&seen);
    assert_eq!(scan, indexed);
    assert_eq!(indexed.forgotten, ["m01"]);
    assert_eq!(indexed.facts.len(), 63);
    assert!(indexed.facts.iter().all(|fact| fact.text == "first"));
    assert!(indexed.facts.windows(2).all(|pair| pair[0].id < pair[1].id));
}
#[test]
fn a_query_with_no_searchable_word_is_refused_and_an_empty_one_lists() {
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "alpha").unwrap();
    for text in [
        "CI runs the workspace tests on every push",
        "Provider replay is scoped to model identity",
    ] {
        store
            .add(draft("machine", text), FactSource::default(), false)
            .unwrap();
    }
    // short and common words are not indexed, so these match nothing; an
    // answer of the newest facts would read as matches.
    for query in ["CI", " go ", "the and for", "?!"] {
        let Err(Error::Invalid(message)) = store.search("machine", "", query, 20) else {
            panic!("query {query:?} was not refused");
        };
        assert!(
            message.contains(&format!("{:?}", query.trim())),
            "{message}"
        );
        assert!(message.contains("leave query empty to list"), "{message}");
    }
    for query in ["", "  "] {
        assert_eq!(store.search("machine", "", query, 20).unwrap().len(), 2);
    }
    let found = store.search("machine", "", "CI replay", 20).unwrap();
    assert_eq!(found.len(), 1);
    assert!(found[0].text.starts_with("Provider replay"));
}
#[test]
fn a_proposal_about_an_older_text_is_closed_without_a_decision() {
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "alpha").unwrap();
    let was = "Run journal benchmarks on persistent storage";
    let fact = store
        .add(draft("machine", was), FactSource::default(), false)
        .unwrap()
        .fact;
    let forget = |text: &str| {
        store
            .propose(memory::Proposal {
                kind: "forget".into(),
                fact: fact.id.clone(),
                level: "machine".into(),
                text: text.into(),
                ..memory::Proposal::default()
            })
            .unwrap()
    };
    let open = || {
        let open = store.proposals().unwrap();
        open.into_iter().map(|p| p.id).collect::<Vec<_>>()
    };
    let (first, created) = forget(was);
    assert!(created);
    let (again, created) = forget(was);
    assert_eq!((again.id, created), (first.id.clone(), false));
    assert_eq!(open(), [first.id.as_str()]);
    // a pin leaves the text alone, so the proposal still describes the fact.
    let edit = |edit: Edit| store.change(&fact.id, edit, FactSource::default()).unwrap();
    edit(Edit {
        pinned: Some(true),
        ..Edit::default()
    });
    assert_eq!(open(), [first.id.as_str()]);

    let seen = store.proposals_version().unwrap();
    let now = "Journal benchmarks need a tmpfs since the storage move";
    edit(Edit {
        text: Some(now.into()),
        ..Edit::default()
    });
    assert_eq!(open(), Vec::<String>::new());
    assert!(store.proposals_version().unwrap() > seen);
    // nobody decided on the new text, so it can be proposed.
    let (second, created) = forget(now);
    assert!(created);
    assert_eq!(open(), [second.id.as_str()]);
    // a restart reads the same open list.
    drop(store);
    let store = Store::open(directory.path(), "alpha").unwrap();
    let open = store.proposals().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, second.id);
}
#[test]
fn an_edit_that_quotes_a_text_is_checked_where_the_fact_is_written() {
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "alpha").unwrap();
    let add = |text: &str| {
        let fact = store.add(draft("machine", text), FactSource::default(), true);
        fact.unwrap().fact
    };
    // what accepting a forget proposal about `was` sends.
    let forget = |id: &str, was: &str| {
        let edit: Edit =
            serde_json::from_value(serde_json::json!({"forgotten":true,"quoted":was})).unwrap();
        store.change(id, edit, FactSource::default())
    };
    let edit = |id: &str, edit: Edit| store.change(id, edit, FactSource::default());
    let refusal = |id: &str, was: &str| match forget(id, was) {
        Err(Error::Conflict(message)) => message,
        other => panic!("not refused: {other:?}"),
    };
    let was = "Run journal benchmarks on persistent storage";
    let fact = add(was);

    // the accept saw `was`; a person's edit lands before its change does.
    let now = "Journal benchmarks need a tmpfs since the storage move";
    edit(
        &fact.id,
        Edit {
            text: Some(now.into()),
            ..Edit::default()
        },
    )
    .unwrap();
    let versions = store.history(&fact.id).unwrap().len();
    assert!(refusal(&fact.id, was).starts_with("the fact changed after this was proposed"));
    // and so does a pin.
    edit(
        &fact.id,
        Edit {
            pinned: Some(true),
            ..Edit::default()
        },
    )
    .unwrap();
    assert!(refusal(&fact.id, now).starts_with("the fact is pinned now"));
    assert_eq!(store.history(&fact.id).unwrap().len(), versions + 1);
    assert!(!store.get(&fact.id).unwrap().unwrap().forgotten);

    // raced, a forget only ever removes the text it quotes.
    for round in 0..24 {
        let was = format!("alpha{round} bravo{round} charlie{round} delta{round}");
        let now = format!("echo{round} foxtrot{round} golf{round} hotel{round}");
        let fact = add(&was);
        let start = std::sync::Barrier::new(2);
        let raced = std::thread::scope(|scope| {
            let racer = scope.spawn(|| {
                start.wait();
                forget(&fact.id, &was)
            });
            start.wait();
            let text = Some(now.clone());
            edit(
                &fact.id,
                Edit {
                    text,
                    ..Edit::default()
                },
            )
            .unwrap();
            racer.join().unwrap()
        });
        let current = store.get(&fact.id).unwrap().unwrap();
        match raced {
            Ok(versions) => assert_eq!(versions[0].fact.text, was, "round {round}"),
            Err(Error::Conflict(_)) => assert!(!current.forgotten, "round {round}"),
            Err(error) => panic!("round {round}: {error}"),
        }
    }
}
#[test]
fn writer_lock_and_symlinked_log_are_rejected() {
    use std::os::unix::fs::symlink;
    let directory = private_temp().unwrap();
    let store = Store::open(directory.path(), "alpha").unwrap();
    assert!(Store::open(directory.path(), "beta").is_err());
    drop(store);
    let outside = tempfile::NamedTempFile::new().unwrap();
    symlink(outside.path(), directory.path().join("machine.jsonl")).unwrap();
    assert!(Store::open(directory.path(), "alpha").is_err());
}
fn private_temp() -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}
