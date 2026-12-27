use std::collections::HashSet;

use super::*;

fn summary(id: &str, parent: Option<&str>, status: SessionStatus, updated_ms: i64) -> Summary {
    Summary {
        incarnation: None,
        key: SessionKey::new("m", id),
        title: id.into(),
        status,
        updated_ms,
        parent: parent.map(|p| SessionKey::new("m", p)),
        depth: 0,
        cwd: "/w".into(),
        activity: "".into(),
        last_turn: None,
        extra: None,
    }
}

#[test]
fn child_name_identity_tracks_bindings_across_skipped_snapshots() {
    let mut directory = Directory::new();
    let empty = directory.snapshot();
    let mut child = summary("child", Some("parent"), Idle, 1);
    let mut update = |row: &Summary| {
        directory.apply(&[SummaryChange::Upsert(row.clone())]);
        directory.snapshot()
    };
    let first = update(&child);
    assert!(!first.same_child_names(&empty));
    child.activity = "busy".into();
    assert!(first.same_child_names(&update(&child)));
    child.title = "new name".into();
    let renamed = update(&child);
    child.activity = "done".into();
    assert!(!first.same_child_names(&update(&child)));
    child.parent = Some(SessionKey::new("m", "other"));
    let moved = update(&child);
    assert!(!renamed.same_child_names(&moved));
    directory.apply(&[SummaryChange::Remove(child.key)]);
    let removed = directory.snapshot();
    assert!(!moved.same_child_names(&removed));
    assert!(!removed.same_child_names(&Directory::new().snapshot()));
}

#[test]
fn unfiltered_visit_matches_the_sidebar_without_replacing_its_filter() {
    let mut directory = Directory::new();
    directory.relist(
        &m(),
        &[
            summary("parent", None, Running, 10),
            summary("child", Some("parent"), Approval, 11),
            summary("visible", None, Idle, 9),
            summary("closed", None, SessionStatus::Closed, 12),
            summary("closed-child", Some("closed"), Approval, 13),
        ],
    );
    directory.set_filter(Filter {
        hide_closed: true,
        ..Filter::default()
    });
    let plain = directory.snapshot();
    let expected: Vec<_> = plain
        .shown
        .iter()
        .map(|row| (row.summary.key.clone(), row.descendants))
        .collect();
    directory.set_filter(Filter {
        query: "visible".into(),
        hide_closed: true,
        ..Filter::default()
    });
    let narrow = directory.snapshot();
    assert_eq!(narrow.shown.len(), 1);
    let mut actual = Vec::new();
    narrow.visit_unfiltered(true, |row| {
        actual.push((row.summary.key.clone(), row.descendants));
    });
    assert_eq!(actual, expected);
    assert_eq!(narrow.shown.len(), 1);
    assert_eq!(narrow.filter.query, "visible");
}

#[test]
fn pending_filter_hiding_matches_published_hiding() {
    let mut directory = Directory::new();
    let mut parent = summary("parent", None, Running, 10);
    parent.extra = Some(Arc::new(Extra {
        organization_labels: Some(Arc::from([ev_protocol::session_labels::Label {
            id: "tag".into(),
            name: "Tag".into(),
        }])),
        ..Extra::default()
    }));
    directory.relist(
        &m(),
        &[
            parent,
            summary("child", Some("parent"), Approval, 11),
            summary("archived", Some("parent"), SessionStatus::Closed, 12),
            summary("other", None, Idle, 13),
        ],
    );
    let old = directory.snapshot();
    for hide_closed in [false, true] {
        for query in ["", "parent", "child", "archived", "missing"] {
            for machine in [None, Some("m".into()), Some("different".into())] {
                for label in [
                    LabelFilter::Any,
                    LabelFilter::Unlabeled,
                    LabelFilter::Id("tag".into()),
                ] {
                    let filter = Filter {
                        query: query.into(),
                        machine: machine.clone(),
                        label,
                        hide_closed,
                    };
                    directory.set_filter(filter.clone());
                    let published = directory.snapshot();
                    for id in ["parent", "child", "archived", "other"] {
                        let key = SessionKey::new("m", id);
                        assert_eq!(
                            old.hiding_for(&key, &filter),
                            published.find(&key).map(|found| found.hiding),
                            "{id}: {filter:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn pending_search_checks_the_right_tree_after_depth_saturates() {
    let mut listing = vec![summary("s0", None, Idle, 0)];
    for n in 1..=256 {
        let parent = format!("s{}", n - 1);
        listing.push(summary(&format!("s{n}"), Some(&parent), Idle, 2));
    }
    listing.push(summary("neighbor", None, Idle, 1));
    let mut directory = Directory::new();
    directory.relist(&m(), &listing);
    let snap = directory.snapshot();
    let key = SessionKey::new("m", "s256");
    // Following 255 parents stops one short of the root, at a child
    // whose timestamp sorts before it.
    assert_eq!(snap.top(snap.session(&key).unwrap()).depth, 1);
    for (query, hidden) in [("s256", false), ("neighbor", true)] {
        let filter = Filter {
            query: query.into(),
            ..Filter::default()
        };
        assert_eq!(snap.hiding_for(&key, &filter).unwrap().query, hidden);
    }
}

#[test]
fn label_choices_follow_unfiltered_sessions() {
    use ev_protocol::session_labels::Label;

    let label = |id: &str, name: &str| Label {
        id: id.into(),
        name: name.into(),
    };
    let mut a = summary("a", None, Idle, 1);
    a.extra = Some(Arc::new(Extra {
        organization_labels: Some(Arc::from([label("b", "Beta"), label("a", "Alpha")])),
        ..Extra::default()
    }));
    let mut b = summary("b", None, SessionStatus::Closed, 2);
    b.extra = Some(Arc::new(Extra {
        organization_labels: Some(Arc::from([label("a", "Alpha")])),
        ..Extra::default()
    }));
    let mut directory = Directory::new();
    directory.relist(&m(), &[a.clone(), b.clone()]);
    let expected = vec![label("a", "Alpha"), label("b", "Beta")];
    assert_eq!(&*directory.snapshot().label_choices, expected);
    directory.set_filter(Filter {
        query: "no match".into(),
        hide_closed: true,
        ..Filter::default()
    });
    let filtered = directory.snapshot();
    assert!(filtered.shown.is_empty());
    assert_eq!(&*filtered.label_choices, expected);
    // a session that only works leaves the list as it is
    let mut working = a.clone();
    working.status = SessionStatus::Running;
    working.updated_ms = 3;
    directory.apply(&[SummaryChange::Upsert(working)]);
    let kept = directory.snapshot();
    assert_eq!(kept.running, 1);
    assert!(Arc::ptr_eq(&kept.label_choices, &filtered.label_choices));
    let mut labelled = b.clone();
    labelled.extra = Some(Arc::new(Extra {
        organization_labels: Some(Arc::from([label("c", "Gamma")])),
        ..Extra::default()
    }));
    directory.apply(&[SummaryChange::Upsert(labelled)]);
    let expected = [label("a", "Alpha"), label("b", "Beta"), label("c", "Gamma")];
    assert_eq!(&*directory.snapshot().label_choices, &expected);
    directory.apply(&[SummaryChange::Remove(SessionKey::new("m", "a"))]);
    assert_eq!(&*directory.snapshot().label_choices, &[label("c", "Gamma")]);
}

#[test]
fn a_label_choice_takes_a_name_over_a_project_id() {
    use ev_protocol::session_labels::Label;

    let project = "0".repeat(32);
    let listed = |id: &str, name: &str| {
        let mut session = summary(id, None, Idle, 1);
        session.extra = Some(Arc::new(Extra {
            organization_labels: Some(Arc::from([Label {
                id: format!("project:{project}"),
                name: name.into(),
            }])),
            ..Extra::default()
        }));
        session
    };
    let mut directory = Directory::new();
    directory.relist(&m(), &[listed("a", &project), listed("b", "Research")]);
    let named = directory.snapshot();
    assert_eq!(&*named.label_choices[0].name, "Research");
    // A name that sorts before the project ID also wins.
    directory.relist(&m(), &[listed("a", &project), listed("b", "0")]);
    assert_eq!(&*directory.snapshot().label_choices[0].name, "0");
    directory.apply(&[SummaryChange::Remove(SessionKey::new("m", "b"))]);
    assert_eq!(&*directory.snapshot().label_choices[0].name, &project);
    directory.relist(
        &m(),
        &[
            listed("a", &project),
            listed("c", "Zebra"),
            listed("d", "Alpha"),
        ],
    );
    assert_eq!(&*directory.snapshot().label_choices[0].name, "Alpha");
    assert_eq!(&*named.label_choices[0].name, "Research");
}

#[test]
fn label_choices_share_across_activity_and_unlabeled_membership_changes() {
    use ev_protocol::session_labels::Label;

    let label = Label {
        id: "a".repeat(32),
        name: "Alpha".into(),
    };
    let mut labeled = summary("a", None, Idle, 1);
    let extra = || {
        Arc::new(Extra {
            organization_labels: Some(Arc::from([label.clone()])),
            ..Extra::default()
        })
    };
    labeled.extra = Some(extra());
    let mut plain = summary("b", None, Idle, 2);
    let mut directory = Directory::new();
    directory.relist(&m(), &[labeled.clone(), plain.clone()]);
    let kept = directory.snapshot().label_choices.clone();
    assert_eq!(&*kept, std::slice::from_ref(&label));

    // A second machine can list the same labels and later drop them.
    let machine: Arc<str> = "other".into();
    let mut other = summary("a", None, Idle, 1);
    other.key.machine = Arc::clone(&machine);
    other.extra = Some(extra());
    directory.relist(&machine, &[other]);
    assert!(Arc::ptr_eq(&kept, &directory.snapshot().label_choices));
    directory.relist(&machine, &[]);
    assert!(Arc::ptr_eq(&kept, &directory.snapshot().label_choices));

    // The source may allocate an equal new set along with other facts.
    labeled.extra = Some(extra());
    labeled.status = Running;
    labeled.title = "New title".into();
    directory.apply(&[SummaryChange::Upsert(labeled.clone())]);
    assert!(Arc::ptr_eq(&kept, &directory.snapshot().label_choices));

    // A full relist can reorder everything without changing the menu.
    plain.extra = Some(Arc::new(Extra {
        organization_labels: Some(Arc::from([])),
        ..Extra::default()
    }));
    plain.status = Approval;
    labeled.status = Idle;
    directory.relist(&m(), &[labeled.clone(), plain.clone()]);
    assert!(Arc::ptr_eq(&kept, &directory.snapshot().label_choices));

    let another = summary("c", None, Idle, 3);
    directory.apply(&[
        SummaryChange::Upsert(another.clone()),
        SummaryChange::Remove(plain.key),
    ]);
    assert!(Arc::ptr_eq(&kept, &directory.snapshot().label_choices));
    directory.apply(&[SummaryChange::Remove(another.key)]);
    assert!(Arc::ptr_eq(&kept, &directory.snapshot().label_choices));

    // An actual rename invalidates the choices; the previous snapshot is immutable.
    let renamed = Label {
        name: "Renamed".into(),
        ..label.clone()
    };
    labeled.extra = Some(Arc::new(Extra {
        organization_labels: Some(Arc::from([renamed.clone()])),
        ..Extra::default()
    }));
    directory.apply(&[SummaryChange::Upsert(labeled.clone())]);
    assert_eq!(&*directory.snapshot().label_choices, &[renamed]);
    assert_eq!(&*kept, &[label]);
    directory.relist(&m(), &[]);
    assert!(directory.snapshot().label_choices.is_empty());
}

fn order(directory: &Directory) -> Vec<(String, u8)> {
    directory
        .rows
        .iter()
        .map(|s| (s.key.id.to_string(), s.depth))
        .collect()
}

fn m() -> Arc<str> {
    "m".into()
}

use SessionStatus::{Approval, Idle, Question, Running};

#[test]
fn orders_by_attention_then_running_then_recency_and_nests_children() {
    let mut directory = Directory::new();
    directory.relist(
        &m(),
        &[
            summary("old", None, Idle, 10),
            summary("new", None, Idle, 50),
            summary("run", None, Running, 20),
            summary("ask", None, Question, 1),
            summary("app", None, Approval, 5),
            // children sort the same way among their siblings.
            summary("c-old", Some("new"), Idle, 11),
            summary("c-run", Some("new"), Running, 12),
            summary("gc", Some("c-old"), Idle, 3),
            // an orphan whose parent is not listed is a root.
            summary("orphan", Some("missing"), Idle, 30),
        ],
    );
    let expected = [
        ("app", 0),
        ("ask", 0),
        ("run", 0),
        ("new", 0),
        ("c-run", 1),
        ("c-old", 1),
        ("gc", 2),
        ("orphan", 0),
        ("old", 0),
    ];
    // attention sorts Approval and Question together, then by recency.
    let got = order(&directory);
    let expected: Vec<(String, u8)> = expected
        .iter()
        .map(|(i, d)| ((*i).to_string(), *d))
        .collect();
    assert_eq!(got, expected);
    let snap = directory.snapshot();
    assert_eq!((snap.running, snap.waiting, snap.total), (2, 2, 9));
    assert_eq!(snap.generation, 1);
}

#[test]
fn apply_matches_a_fresh_build_under_random_changes() {
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let statuses = [Idle, Running, Approval, Question, SessionStatus::Closed];
    let mut directory = Directory::new();
    let mut model: FxHashMap<String, Summary> = FxHashMap::default();
    for step in 0..6000 {
        let id = format!("s{}", next(150));
        let change = if next(10) == 0 {
            model.remove(&id);
            SummaryChange::Remove(SessionKey::new("m", &id))
        } else {
            // a parent is any session, so cycles and orphans occur too.
            let parent = (next(3) == 0).then(|| format!("s{}", next(150)));
            let mut s = summary(
                &id,
                parent.as_deref(),
                statuses[usize::try_from(next(5)).expect("small")],
                i64::try_from(next(40)).expect("small"),
            );
            if step % 3 != 0 {
                use ev_protocol::session_labels::Label;

                let mut labels = vec![Label {
                    id: format!("{:032x}", step % 11),
                    name: format!("Label {}", step % 7),
                }];
                if step % 2 == 0 {
                    labels.push(Label {
                        id: "project:p".into(),
                        name: if step % 4 == 0 { "p" } else { "Team" }.into(),
                    });
                }
                s.extra = Some(Arc::new(Extra {
                    organization_labels: Some(labels.into()),
                    ..Extra::default()
                }));
            }
            model.insert(id, s.clone());
            SummaryChange::Upsert(s)
        };
        directory.apply(&[change]);
        if step % 50 == 0 {
            let mut fresh = Directory::new();
            let listing: Vec<Summary> = model.values().cloned().collect();
            fresh.relist(&m(), &listing);
            assert_eq!(order(&directory), order(&fresh), "step {step}");
            assert_eq!(directory.running, fresh.running);
            assert_eq!(directory.waiting, fresh.waiting);
            assert_eq!(directory.len(), model.len());
            // Check both the incremental and bulk paths against the sessions
            // themselves, independently of the directory's label index.
            let mut expected: Vec<_> = listing
                .iter()
                .filter_map(Summary::labels)
                .flatten()
                .cloned()
                .collect();
            expected.sort_unstable_by_key(|l| {
                (l.id.clone(), l.unnamed_project().is_some(), l.name.clone())
            });
            expected.dedup_by(|a, b| a.id == b.id);
            for snap in [directory.snapshot(), fresh.snapshot()] {
                assert_eq!(&*snap.label_choices, expected, "step {step}");
            }
        }
    }
}

fn big(n: usize) -> Vec<Summary> {
    (0..n)
        .map(|i| {
            let parent = (i % 10 < 3 && i > 0)
                .then(|| format!("s{}", (i.wrapping_mul(2_654_435_761) >> 7) % i));
            summary(
                &format!("s{i}"),
                parent.as_deref(),
                if i % 50 == 0 { Running } else { Idle },
                i64::try_from((i * 104_729) % 1_000_003).expect("small"),
            )
        })
        .collect()
}

#[test]
fn a_relist_of_50k_with_500_changes_shares_arcs_and_diffs_small() {
    let mut listing = big(50_000);
    let mut directory = Directory::new();
    directory.relist(&m(), &listing);
    let before = directory.snapshot();
    assert_eq!(before.total, 50_000);
    let old_rows: HashSet<*const Summary> = before.rows.iter().map(Arc::as_ptr).collect();

    let mut changed = HashSet::new();
    for n in 0..500 {
        let at = (n * 99 + 7) % 50_000;
        let s = &mut listing[at];
        s.updated_ms += 2_000_000;
        s.status = if n % 3 == 0 { Approval } else { Running };
        changed.insert(s.key.clone());
    }
    directory.relist(&m(), &listing);
    let after = directory.snapshot();
    assert_eq!(after.total, 50_000);
    assert_eq!(after.generation, 2);
    // every row of an unchanged session is the same Arc as before; a
    // moved block shares its descendants too.
    let fresh = after
        .rows
        .iter()
        .filter(|s| !old_rows.contains(&Arc::as_ptr(s)))
        .count();
    assert!(fresh <= 500, "{fresh} new summaries for 500 changes");
    assert_eq!(
        after
            .rows
            .iter()
            .filter(|s| changed.contains(&s.key))
            .count(),
        changed.len()
    );

    let mut regions = 0;
    let mut rows = 0;
    after.rows.diff(&before.rows, Arc::ptr_eq, |c| {
        regions += 1;
        rows += c.old.len() + c.new.len();
    });
    assert!(regions <= 1500, "{regions} regions");
    assert!(rows <= 6000, "{rows} changed rows for 500 changes");

    assert_eq!(
        directory.reorders(),
        1,
        "only the first listing sorted everything"
    );
    let mut fresh = Directory::new();
    fresh.relist(&m(), &listing);
    assert_eq!(order(&directory), order(&fresh));
}

#[test]
fn an_only_child_stays_nested_but_an_orphan_moves_among_roots() {
    let mut directory = Directory::new();
    directory.relist(
        &m(),
        &[
            summary("parent", None, Idle, 4),
            summary("child", Some("parent"), Idle, 3),
            summary("leaf", Some("child"), Idle, 2),
            summary("orphan", Some("missing"), Idle, 1),
        ],
    );
    directory.apply(&[
        SummaryChange::Upsert(summary("child", Some("parent"), Approval, 6)),
        SummaryChange::Upsert(summary("orphan", Some("missing"), Running, 5)),
    ]);
    assert_eq!(
        order(&directory),
        [
            ("orphan".into(), 0),
            ("parent".into(), 0),
            ("child".into(), 1),
            ("leaf".into(), 2),
        ]
    );
    assert_eq!(directory.rows.get(2).unwrap().status, Approval);
}

#[test]
fn moving_a_parent_with_children_does_not_re_sort() {
    let mut listing = big(5000);
    let mut directory = Directory::new();
    directory.relist(&m(), &listing);
    // sessions that have children are the ones whose rows move in blocks.
    let parents: Vec<usize> = (0..listing.len())
        .filter(|&at| directory.children.contains_key(&listing[at].key))
        .take(300)
        .collect();
    assert!(parents.len() > 100);
    for (round, &at) in parents.iter().enumerate() {
        listing[at].updated_ms += 10_000_000 + i64::try_from(round).expect("small");
        listing[at].status = if round % 2 == 0 { Approval } else { Running };
        directory.apply(&[SummaryChange::Upsert(listing[at].clone())]);
    }
    assert_eq!(directory.reorders(), 1, "every move was placed by search");
    let mut fresh = Directory::new();
    fresh.relist(&m(), &listing);
    assert_eq!(order(&directory), order(&fresh));
}

#[test]
fn a_relist_of_nothing_new_changes_nothing_and_allocates_no_summary() {
    let listing = big(2000);
    let mut directory = Directory::new();
    directory.relist(&m(), &listing);
    let before = directory.snapshot();
    directory.relist(&m(), &listing);
    let after = directory.snapshot();
    let mut changes = 0;
    after.rows.diff(&before.rows, Arc::ptr_eq, |_| changes += 1);
    assert_eq!(changes, 0);
    assert!(
        after
            .rows
            .iter()
            .zip(before.rows.iter())
            .all(|(a, b)| Arc::ptr_eq(a, b))
    );
}

#[test]
fn removing_a_parent_makes_its_children_roots() {
    let mut directory = Directory::new();
    directory.relist(
        &m(),
        &[
            summary("p", None, Idle, 9),
            summary("c", Some("p"), Idle, 5),
            summary("d", None, Idle, 1),
        ],
    );
    directory.apply(&[SummaryChange::Remove(SessionKey::new("m", "p"))]);
    assert_eq!(order(&directory), [("c".into(), 0), ("d".into(), 0)]);
    // the parent returns and nests it again.
    directory.apply(&[SummaryChange::Upsert(summary("p", None, Idle, 9))]);
    assert_eq!(
        order(&directory),
        [("p".into(), 0), ("c".into(), 1), ("d".into(), 0)]
    );
}

#[test]
fn a_session_that_stops_being_listed_leaves_the_directory() {
    let mut directory = Directory::new();
    directory.relist(
        &m(),
        &[summary("a", None, Running, 1), summary("b", None, Idle, 2)],
    );
    directory.relist(&m(), &[summary("b", None, Idle, 2)]);
    assert_eq!(order(&directory), [("b".into(), 0)]);
    let snap = directory.snapshot();
    assert_eq!((snap.running, snap.total), (0, 1));
}

#[test]
fn a_parent_cycle_makes_roots_without_looping() {
    let mut directory = Directory::new();
    directory.relist(
        &m(),
        &[
            summary("a", Some("b"), Idle, 2),
            summary("b", Some("a"), Idle, 1),
        ],
    );
    assert_eq!(directory.rows.len(), 2);
}

#[test]
fn the_interner_shares_equal_strings() {
    let mut strings = Interner::default();
    let (a, b) = (strings.intern("host"), strings.intern("host"));
    assert!(Arc::ptr_eq(&a, &b));
}

#[test]
fn session_keys_sort_by_machine_then_id_with_or_without_interning() {
    let a = SessionKey::new("alpha", "z");
    let mut b = SessionKey::new("alpha", "a");
    assert!(b < a);
    b.machine = Arc::clone(&a.machine);
    assert!(b < a);
    assert_eq!(b.cmp(&SessionKey::new("alpha", "a")), Ordering::Equal);
    assert!(a < SessionKey::new("beta", "a"));
}

/// Applies random batches (upserts and removals, with cycles, orphans,
/// and parents that arrive late) and compares with a directory built
/// from scratch after every batch.
#[test]
fn random_batches_match_a_fresh_build_after_every_batch() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let statuses = [Idle, Running, Approval, Question, SessionStatus::Closed];
    for names in [12u64, 40] {
        let mut directory = Directory::new();
        let mut model: FxHashMap<String, Summary> = FxHashMap::default();
        for step in 0..1500 {
            let mut batch = Vec::new();
            for _ in 0..=next(10) {
                let id = format!("s{}", next(names));
                if next(6) == 0 {
                    model.remove(&id);
                    batch.push(SummaryChange::Remove(SessionKey::new("m", &id)));
                } else {
                    let parent = (next(10) < 6).then(|| format!("s{}", next(names)));
                    let s = summary(
                        &id,
                        parent.as_deref(),
                        statuses[usize::try_from(next(5)).expect("small")],
                        i64::try_from(next(30)).expect("small"),
                    );
                    model.insert(id, s.clone());
                    batch.push(SummaryChange::Upsert(s));
                }
            }
            directory.apply(&batch);
            let mut fresh = Directory::new();
            let listing: Vec<Summary> = model.values().cloned().collect();
            fresh.relist(&m(), &listing);
            assert_eq!(
                order(&directory),
                order(&fresh),
                "{names} names, step {step}"
            );
            assert_eq!(
                (directory.running, directory.waiting, directory.len()),
                (fresh.running, fresh.waiting, fresh.len())
            );
            // A batch can shift key positions before updating the sessions
            // at those positions. Both trees must hold the map's summaries.
            let snap = directory.snapshot();
            assert_eq!(snap.index.len(), directory.len());
            for row in &directory.rows {
                assert!(Arc::ptr_eq(row, &directory.by_key[&row.key].summary));
                assert!(Arc::ptr_eq(row, snap.session(&row.key).unwrap()));
            }
        }
    }
}

#[test]
fn many_parents_removed_in_one_batch_sort_nothing() {
    let listing = big(20_000);
    let mut directory = Directory::new();
    directory.relist(&m(), &listing);
    let parents: Vec<&Summary> = listing
        .iter()
        .filter(|s| directory.children.contains_key(&s.key))
        .step_by(5)
        .take(200)
        .collect();
    assert_eq!(parents.len(), 200);
    let removals: Vec<SummaryChange> = parents
        .iter()
        .map(|s| SummaryChange::Remove(s.key.clone()))
        .collect();
    directory.apply(&removals);
    assert_eq!(directory.reorders(), 1, "only the first listing sorted");
    let removed: HashSet<&SessionKey> = parents.iter().map(|s| &s.key).collect();
    let mut fresh = Directory::new();
    let rest: Vec<Summary> = listing
        .iter()
        .filter(|s| !removed.contains(&s.key))
        .cloned()
        .collect();
    fresh.relist(&m(), &rest);
    assert_eq!(order(&directory), order(&fresh));
    // and they come back, nesting their children again.
    let restores: Vec<SummaryChange> = parents
        .iter()
        .map(|s| SummaryChange::Upsert((*s).clone()))
        .collect();
    directory.apply(&restores);
    assert_eq!(directory.reorders(), 1);
    let mut fresh = Directory::new();
    fresh.relist(&m(), &listing);
    assert_eq!(order(&directory), order(&fresh));
}

#[test]
fn re_parenting_moves_the_block_and_shifts_its_depths() {
    let mut directory = Directory::new();
    directory.relist(
        &m(),
        &[
            summary("a", None, Idle, 9),
            summary("b", None, Idle, 8),
            summary("b1", Some("b"), Idle, 5),
            summary("b2", Some("b1"), Idle, 4),
        ],
    );
    // b joins a: its block nests one level deeper.
    directory.apply(&[SummaryChange::Upsert(summary("b", Some("a"), Idle, 8))]);
    assert_eq!(
        order(&directory),
        [
            ("a".into(), 0),
            ("b".into(), 1),
            ("b1".into(), 2),
            ("b2".into(), 3)
        ]
    );
    // and leaves again.
    directory.apply(&[SummaryChange::Upsert(summary("b", None, Idle, 8))]);
    assert_eq!(
        order(&directory),
        [
            ("a".into(), 0),
            ("b".into(), 0),
            ("b1".into(), 1),
            ("b2".into(), 2)
        ]
    );
    assert_eq!(directory.reorders(), 1);
}

#[test]
fn a_parent_cycle_is_broken_at_its_smallest_key_and_updates_stay_cheap() {
    let mut directory = Directory::new();
    // c names b, b names a, a names c: a cycle, with a leaf below c and
    // a session that is not part of it.
    directory.relist(
        &m(),
        &[
            summary("c", Some("b"), Idle, 3),
            summary("b", Some("a"), Idle, 2),
            summary("a", Some("c"), Idle, 1),
            summary("leaf", Some("c"), Idle, 0),
            summary("other", None, Idle, 7),
        ],
    );
    // a has the smallest key, so its link is the one cut and it is a
    // root; b names a, c names b, and the leaf names c.
    assert_eq!(
        order(&directory),
        [
            ("other".into(), 0),
            ("a".into(), 0),
            ("b".into(), 1),
            ("c".into(), 2),
            ("leaf".into(), 3),
        ]
    );
    let sorts = directory.reorders();
    // updates to members and to others place by search, with no sort.
    for round in 0..50i64 {
        directory.apply(&[
            SummaryChange::Upsert(summary("b", Some("a"), Running, 100 + round)),
            SummaryChange::Upsert(summary("a", Some("c"), Idle, 1 + round)),
            SummaryChange::Upsert(summary("other", None, Idle, round)),
            SummaryChange::Upsert(summary("leaf", Some("c"), Approval, round)),
        ]);
    }
    assert_eq!(directory.reorders(), sorts, "no update sorted everything");
    // removing a member breaks the cycle: one sort at the batch's end.
    directory.apply(&[SummaryChange::Remove(SessionKey::new("m", "b"))]);
    assert_eq!(directory.reorders(), sorts + 1);
    let mut fresh = Directory::new();
    fresh.relist(
        &m(),
        &[
            summary("c", Some("b"), Idle, 3),
            summary("a", Some("c"), Idle, 50),
            summary("leaf", Some("c"), Approval, 49),
            summary("other", None, Idle, 49),
        ],
    );
    assert_eq!(order(&directory), order(&fresh));
}

#[test]
fn a_listing_replaces_only_its_machines_sessions() {
    let on = |machine: &str, id: &str| Summary {
        key: SessionKey::new(machine, id),
        ..summary(id, None, Idle, 1)
    };
    let (alpha, beta): (Arc<str>, Arc<str>) = ("alpha".into(), "beta".into());
    let mut directory = Directory::new();
    directory.relist(&alpha, &[on("alpha", "a1"), on("alpha", "a2")]);
    directory.relist(&beta, &[on("beta", "b1")]);
    assert_eq!(directory.len(), 3);
    // alpha lists again without a2; beta's session stays.
    directory.relist(&alpha, &[on("alpha", "a1")]);
    assert_eq!(directory.len(), 2);
    let ids: Vec<String> = order(&directory).into_iter().map(|(id, _)| id).collect();
    assert!(ids.contains(&"a1".into()) && ids.contains(&"b1".into()));
    assert!(!ids.contains(&"a2".into()));
    // an empty listing empties that machine alone.
    directory.relist(&beta, &[]);
    assert_eq!(order(&directory), [("a1".into(), 0)]);
    let snap = directory.snapshot();
    let counts: Vec<(&str, u32)> = snap
        .machines
        .iter()
        .map(|m| (&*m.name, m.sessions))
        .collect();
    assert_eq!(counts, [("alpha", 1), ("beta", 0)]);
}

#[test]
fn machines_show_connected_or_lost_and_the_list_is_shared_while_unchanged() {
    let alpha: Arc<str> = "alpha".into();
    let mut directory = Directory::new();
    directory.relist(&alpha, &[]);
    let first = directory.snapshot();
    assert_eq!(first.machines.len(), 1);
    assert_eq!(first.machines[0].status, MachineStatus::Connected);
    let second = directory.snapshot();
    assert!(Arc::ptr_eq(&first.machines, &second.machines));
    directory.machine(&alpha, MachineStatus::Lost("timed out".into()));
    let lost = directory.snapshot();
    assert_eq!(
        lost.machines[0].status,
        MachineStatus::Lost("timed out".into())
    );
    assert!(!Arc::ptr_eq(&first.machines, &lost.machines));
    // a machine that never listed can be reported lost too.
    directory.machine(&"gamma".into(), MachineStatus::Lost("no route".into()));
    assert_eq!(directory.snapshot().machines.len(), 2);
    // listing again says it is reachable.
    directory.relist(&alpha, &[]);
    assert_eq!(
        directory.snapshot().machines[0].status,
        MachineStatus::Connected
    );
}

#[test]
fn the_interner_drops_what_no_summary_holds_a_part_at_a_time() {
    let mut strings = Interner::default();
    let mut held = Vec::new();
    for n in 0..4000 {
        let text = format!("/work/project-{n}");
        let shared = strings.intern(&text);
        if n % 10 == 0 {
            held.push(shared);
        }
    }
    assert_eq!(strings.len(), 4000);
    assert!(
        Arc::ptr_eq(&strings.intern(""), &strings.empty()),
        "empty is shared"
    );
    let mut most = 0;
    for _ in 0..SHARDS {
        let before = strings.len();
        strings.sweep();
        most = most.max(before - strings.len());
    }
    assert_eq!(strings.len(), held.len(), "only referenced strings remain");
    assert!(most < 4000 / 4, "a sweep takes one part: {most}");
    // a string that is held stays interned.
    assert!(Arc::ptr_eq(&held[3], &strings.intern(&held[3])));
}

#[test]
fn free_text_is_not_interned() {
    let info: ev_client::SessionInfo = serde_json::from_value(serde_json::json!({
        "id": "abc", "cwd": "/w", "title": "a title", "status": "running",
        "updated": "2026-10-18T12:00:00Z", "activity": "reading a file"
    }))
    .expect("session info");
    let mut strings = Interner::default();
    let machine: Arc<str> = "m".into();
    let summary = Summary::from_info(&machine, &info, &mut strings);
    assert_eq!(&*summary.activity, "reading a file");
    assert_eq!(&*summary.title, "a title");
    // the id and the cwd are interned; the title and the activity are not.
    assert_eq!(strings.len(), 2);
}

#[test]
fn a_resting_session_with_a_waiting_question_lists_as_one() {
    let mut strings = Interner::default();
    let machine: Arc<str> = "m".into();
    for (listed, shown) in [
        ("idle", SessionStatus::Question),
        ("running", SessionStatus::Running),
        ("approval", SessionStatus::Approval),
        ("closed", SessionStatus::Closed),
    ] {
        let info: ev_client::SessionInfo = serde_json::from_value(serde_json::json!({
            "id": "abc", "cwd": "/w", "status": listed, "updated": "2026-10-18T12:00:00Z",
            "waiting_question": {"count": 1, "text": "Which one?"}
        }))
        .expect("session info");
        let summary = Summary::from_info(&machine, &info, &mut strings);
        assert_eq!(summary.status, shown, "{listed}");
    }
}

#[test]
fn a_workspace_in_preparation_is_work_and_its_failure_is_told() {
    let mut strings = Interner::default();
    let machine: Arc<str> = "m".into();
    let mut listed = |error: serde_json::Value| {
        let info: ev_client::SessionInfo = serde_json::from_value(serde_json::json!({
            "id": "abc", "cwd": "/w", "status": "provisioning",
            "updated": "2026-10-18T12:00:00Z",
            "provisioning": {"ready": false, "error": error}
        }))
        .expect("session info");
        Summary::from_info(&machine, &info, &mut strings)
    };
    let preparing = listed(serde_json::Value::Null);
    assert_eq!(preparing.status, SessionStatus::Running);
    assert_eq!(preparing.last_turn, None);

    let stopped = listed(serde_json::json!({"phase": "sources", "message": "no access"}));
    assert_eq!(stopped.status, SessionStatus::Idle);
    let end = stopped.last_turn.expect("how it ended");
    assert_eq!(
        (end.end, end.error.as_deref(), end.time_ms),
        (TurnEnd::Failed, Some("no access"), stopped.updated_ms)
    );
}

#[path = "tests/sidebar_tests.rs"]
mod sidebar_tests;

#[test]
fn a_forgotten_machine_leaves_the_machines_the_snapshot_lists() {
    // a machine that stays lost after it is forgotten would refuse every
    // plan to delete for a peer that is gone
    let mut directory = Directory::default();
    let beta: Arc<str> = "beta".into();
    directory.relist(&beta, &[]);
    directory.machine(&beta, MachineStatus::Lost("gone".into()));
    let before = directory.snapshot();
    assert!(before.machines.iter().any(|m| m.name == beta));
    directory.forget_machine(&beta);
    let after = directory.snapshot();
    assert!(after.machines.iter().all(|m| m.name != beta));
}
