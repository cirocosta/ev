use std::collections::HashSet;

use super::*;

fn summary(id: &str, parent: Option<&str>, status: SessionStatus, updated_ms: i64) -> Summary {
    Summary {
        key: SessionKey::new("m", id),
        title: id.into(),
        status,
        updated_ms,
        parent: parent.map(|p| SessionKey::new("m", p)),
        depth: 0,
        cwd: "/w".into(),
        activity: "".into(),
    }
}

fn order(directory: &Directory) -> Vec<(String, u8)> {
    directory
        .rows
        .iter()
        .map(|s| (s.key.id.to_string(), s.depth))
        .collect()
}

use SessionStatus::{Approval, Idle, Question, Running};

#[test]
fn orders_by_attention_then_running_then_recency_and_nests_children() {
    let mut directory = Directory::new();
    directory.relist(&[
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
    ]);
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
            let s = summary(
                &id,
                parent.as_deref(),
                statuses[usize::try_from(next(5)).expect("small")],
                i64::try_from(next(40)).expect("small"),
            );
            model.insert(id, s.clone());
            SummaryChange::Upsert(s)
        };
        directory.apply(&[change]);
        if step % 50 == 0 {
            let mut fresh = Directory::new();
            let listing: Vec<Summary> = model.values().cloned().collect();
            fresh.relist(&listing);
            assert_eq!(order(&directory), order(&fresh), "step {step}");
            assert_eq!(directory.running, fresh.running);
            assert_eq!(directory.waiting, fresh.waiting);
            assert_eq!(directory.len(), model.len());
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
    directory.relist(&listing);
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
    directory.relist(&listing);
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
    fresh.relist(&listing);
    assert_eq!(order(&directory), order(&fresh));
}

#[test]
fn moving_a_parent_with_children_does_not_re_sort() {
    let mut listing = big(5000);
    let mut directory = Directory::new();
    directory.relist(&listing);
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
    fresh.relist(&listing);
    assert_eq!(order(&directory), order(&fresh));
}

#[test]
fn a_relist_of_nothing_new_changes_nothing_and_allocates_no_summary() {
    let listing = big(2000);
    let mut directory = Directory::new();
    directory.relist(&listing);
    let before = directory.snapshot();
    directory.relist(&listing);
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
    directory.relist(&[
        summary("p", None, Idle, 9),
        summary("c", Some("p"), Idle, 5),
        summary("d", None, Idle, 1),
    ]);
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
    directory.relist(&[summary("a", None, Running, 1), summary("b", None, Idle, 2)]);
    directory.relist(&[summary("b", None, Idle, 2)]);
    assert_eq!(order(&directory), [("b".into(), 0)]);
    let snap = directory.snapshot();
    assert_eq!((snap.running, snap.total), (0, 1));
}

#[test]
fn a_parent_cycle_makes_roots_without_looping() {
    let mut directory = Directory::new();
    directory.relist(&[
        summary("a", Some("b"), Idle, 2),
        summary("b", Some("a"), Idle, 1),
    ]);
    assert_eq!(directory.rows.len(), 2);
}

#[test]
fn the_interner_shares_equal_strings() {
    let mut strings = Interner::default();
    let (a, b) = (strings.intern("host"), strings.intern("host"));
    assert!(Arc::ptr_eq(&a, &b));
}
