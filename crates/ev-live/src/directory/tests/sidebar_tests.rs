//! The sidebar's rows: nesting with a preview limit, following random
//! changes like a fresh build, sharing, and filters.

use super::*;
use crate::tree::Change;

/// The sidebar's rows as text: `depth id children`, or `depth more
/// parent hidden` (`less` once expanded).
fn shape(rows: &Tree<SidebarRow>) -> Vec<String> {
    rows.iter()
        .map(|row| match &row.body {
            SidebarBody::Session { summary, children } => {
                format!("{} {} {children}", row.depth, summary.key.id)
            }
            SidebarBody::More {
                parent,
                hidden,
                expanded,
            } => format!(
                "{} {} {} {hidden}",
                row.depth,
                if *expanded { "less" } else { "more" },
                parent.id
            ),
        })
        .collect()
}

#[test]
fn a_parent_shows_three_children_and_a_view_more_row() {
    let mut directory = Directory::new();
    let mut listing = vec![summary("p", None, Idle, 100)];
    for (n, id) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        listing.push(summary(id, Some("p"), Idle, 50 - i64::try_from(n).unwrap()));
    }
    // a grandchild under the first child, and a second root.
    listing.push(summary("g", Some("a"), Idle, 1));
    listing.push(summary("z", None, Idle, 10));
    directory.relist(&m(), &listing);
    let snap = directory.snapshot();
    assert_eq!(
        shape(&snap.shown),
        [
            "0 p 5",
            "1 a 1",
            "2 g 0",
            "1 b 0",
            "1 c 0",
            "1 more p 2",
            "0 z 0"
        ]
    );
    // the full list is untouched by the limit.
    assert_eq!(snap.rows.len(), 8);

    directory.expand_children(&SessionKey::new("m", "p"), true);
    let snap = directory.snapshot();
    assert_eq!(
        shape(&snap.shown),
        [
            "0 p 5",
            "1 a 1",
            "2 g 0",
            "1 b 0",
            "1 c 0",
            "1 d 0",
            "1 e 0",
            "1 less p 2",
            "0 z 0"
        ]
    );
    directory.expand_children(&SessionKey::new("m", "p"), false);
    assert_eq!(shape(&directory.snapshot().shown).len(), 7);
}

#[test]
fn removing_a_shown_child_brings_the_next_one_in() {
    let mut directory = Directory::new();
    let mut listing = vec![summary("p", None, Idle, 100)];
    for (n, id) in ["a", "b", "c", "d"].iter().enumerate() {
        listing.push(summary(id, Some("p"), Idle, 50 - i64::try_from(n).unwrap()));
    }
    directory.relist(&m(), &listing);
    assert_eq!(
        shape(&directory.snapshot().shown),
        ["0 p 4", "1 a 0", "1 b 0", "1 c 0", "1 more p 1"]
    );
    directory.apply(&[SummaryChange::Remove(SessionKey::new("m", "b"))]);
    assert_eq!(
        shape(&directory.snapshot().shown),
        ["0 p 3", "1 a 0", "1 c 0", "1 d 0"],
        "three children: no row to view more"
    );
}

/// Turns `old` into `new` with the regions of `changes`.
fn patched(old: &[String], changes: &[Change], new: &[String]) -> Vec<String> {
    let mut out = old.to_vec();
    // from the back so earlier regions keep their positions.
    for change in changes.iter().rev() {
        out.splice(change.old.clone(), new[change.new.clone()].iter().cloned());
    }
    out
}

#[test]
fn the_sidebar_rows_follow_random_changes_like_a_fresh_build() {
    follow_random_changes(&Filter::default());
}

/// Hiding closed sessions follows the incremental path: its rows and
/// its counts agree, event by event, with the whole build.
#[test]
fn hiding_closed_sessions_follows_random_changes_like_a_fresh_build() {
    follow_random_changes(&Filter {
        hide_closed: true,
        ..Filter::default()
    });
}

fn follow_random_changes(filter: &Filter) {
    let mut seed = 0x0bad_cafe_f00d_1234u64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let statuses = [Idle, Running, Approval, Question, SessionStatus::Closed];
    let mut directory = Directory::new();
    directory.set_filter(filter.clone());
    let mut model: FxHashMap<String, Summary> = FxHashMap::default();
    let mut expanded: Vec<String> = Vec::new();
    let mut last = directory.snapshot();
    for step in 0..4000 {
        let mut batch = Vec::new();
        for _ in 0..=next(3) {
            let id = format!("s{}", next(120));
            if next(10) == 0 {
                model.remove(&id);
                batch.push(SummaryChange::Remove(SessionKey::new("m", &id)));
            } else {
                // a few parents have many children: those limit.
                let parent = match next(4) {
                    0 => Some(format!("s{}", next(6))),
                    1 => Some(format!("s{}", next(120))),
                    _ => None,
                };
                let s = summary(
                    &id,
                    parent.as_deref(),
                    statuses[usize::try_from(next(5)).expect("small")],
                    i64::try_from(next(40)).expect("small"),
                );
                model.insert(id.clone(), s.clone());
                batch.push(SummaryChange::Upsert(s));
            }
        }
        directory.apply(&batch);
        if next(25) == 0 {
            let parent = format!("s{}", next(6));
            let on = !expanded.contains(&parent);
            if on {
                expanded.push(parent.clone());
            } else {
                expanded.retain(|p| *p != parent);
            }
            directory.expand_children(&SessionKey::new("m", &parent), on);
        }
        // snapshots come between batches at irregular intervals.
        if step % 3 == 0 || next(4) == 0 {
            let snap = directory.snapshot();
            let (old, new) = (shape(&last.shown), shape(&snap.shown));
            if !snap.shown_full && last.generation == snap.prev_generation {
                let recorded = patched(&old, &snap.shown_changes, &new);
                assert_eq!(recorded, new, "step {step}: the published regions");
            }
            let mut read = Vec::new();
            snap.shown_changes_since(last.generation, &last.shown, &mut read);
            assert_eq!(patched(&old, &read, &new), new, "step {step}: read");
            last = snap;
            let mut fresh = Directory::new();
            fresh.set_filter(filter.clone());
            let listing: Vec<Summary> = model.values().cloned().collect();
            fresh.relist(&m(), &listing);
            for parent in &expanded {
                fresh.expand_children(&SessionKey::new("m", parent), true);
            }
            let whole = fresh.snapshot();
            assert_eq!(shape(&whole.shown), shape(&last.shown), "step {step}");
            assert_eq!(whole.matched, last.matched, "step {step}: matched");
            // the filtered build, which reads every session, is the oracle
            // for the incremental one.
            let open: FxHashSet<SessionKey> = expanded
                .iter()
                .map(|parent| SessionKey::new("m", parent))
                .collect();
            let (oracle, kept) =
                super::super::sidebar::filtered(last.rows.iter().cloned(), filter, &open);
            let oracle: Tree<SidebarRow> = oracle.into_iter().collect();
            assert_eq!(shape(&oracle), shape(&last.shown), "step {step}: oracle");
            assert_eq!(kept, last.matched, "step {step}: oracle matched");
        }
    }
}

#[test]
fn closing_a_session_changes_few_rows_while_closed_ones_are_hidden() {
    let mut listing = big(50_000);
    let mut directory = Directory::new();
    directory.set_filter(Filter {
        hide_closed: true,
        ..Filter::default()
    });
    directory.relist(&m(), &listing);
    let before = directory.snapshot();
    assert_eq!(before.matched, before.total);
    let mut changes = Vec::new();
    for n in 0..20 {
        let s = &mut listing[(n * 2477 + 11) % 50_000];
        s.status = if n % 2 == 0 {
            SessionStatus::Closed
        } else {
            Running
        };
        s.updated_ms += 3_000_000;
        changes.push(SummaryChange::Upsert(s.clone()));
    }
    directory.apply(&changes);
    let after = directory.snapshot();
    assert!(!after.shown_full, "an update is not a rebuild");
    let mut read = Vec::new();
    after.shown_changes_since(before.generation, &before.shown, &mut read);
    let rows: usize = read.iter().map(|c| c.old.len() + c.new.len()).sum();
    assert!(rows <= 20 * 40, "{rows} sidebar rows changed");
    assert!(after.matched < after.total, "closed sessions are not shown");
    assert_eq!(directory.reorders(), 1, "never sorted everything again");
    // reopening brings them back.
    for change in &mut changes {
        if let SummaryChange::Upsert(s) = change {
            s.status = Idle;
        }
    }
    directory.apply(&changes);
    assert_eq!(directory.snapshot().matched, after.total);
}

#[test]
fn few_changed_sessions_change_few_sidebar_rows() {
    let mut listing = big(50_000);
    let mut directory = Directory::new();
    directory.relist(&m(), &listing);
    let before = directory.snapshot();
    assert!(before.shown.len() <= before.rows.len() + before.rows.len() / 3);
    let mut changes = Vec::new();
    for n in 0..20 {
        let s = &mut listing[(n * 2477 + 11) % 50_000];
        s.updated_ms += 3_000_000;
        s.status = Running;
        changes.push(SummaryChange::Upsert(s.clone()));
    }
    directory.apply(&changes);
    let after = directory.snapshot();
    assert!(!after.shown_full);
    let mut read = Vec::new();
    after.shown_changes_since(before.generation, &before.shown, &mut read);
    let rows: usize = read.iter().map(|c| c.old.len() + c.new.len()).sum();
    assert!(
        rows <= 20 * 40,
        "{rows} sidebar rows changed for 20 sessions"
    );
    // a reader that skipped a snapshot still gets small changes.
    let mut diffed = 0;
    after.shown.diff(&before.shown, SidebarRow::same, |c| {
        diffed += c.old.len() + c.new.len();
    });
    assert!(diffed <= 20 * 40, "{diffed}");
    assert_eq!(directory.reorders(), 1, "never sorted everything again");
}

fn titled(id: &str, parent: Option<&str>, title: &str, machine: &str, project: &str) -> Summary {
    Summary {
        key: SessionKey::new(machine, id),
        title: title.into(),
        parent: parent.map(|p| SessionKey::new(machine, p)),
        project: (!project.is_empty()).then(|| project.into()),
        ..summary(id, parent, Idle, 1)
    }
}

#[test]
fn a_filter_keeps_what_the_old_viewer_matched() {
    let mut directory = Directory::new();
    let (alpha, beta): (Arc<str>, Arc<str>) = ("alpha".into(), "beta".into());
    directory.relist(
        &alpha,
        &[
            titled("a1", None, "Fix the Parser", "alpha", "p1"),
            titled("a2", Some("a1"), "write docs", "alpha", ""),
            titled("a3", Some("a2"), "parser tests", "alpha", ""),
            titled("a4", None, "other", "alpha", "p2"),
        ],
    );
    directory.relist(&beta, &[titled("b1", None, "parser on beta", "beta", "")]);
    let names: Arc<[(Arc<str>, Arc<str>)]> = Arc::from([
        ("p1".into(), "Compiler".into()),
        ("p2".into(), "Website".into()),
    ]);
    let with = |query: &str| Filter {
        query: query.into(),
        project_names: Arc::clone(&names),
        ..Filter::default()
    };

    // every word, in any case, in the title.
    directory.set_filter(with("PARSER tests"));
    let snap = directory.snapshot();
    assert_eq!(shape(&snap.shown), ["0 a3 0"], "a3 nests alone");
    assert_eq!((snap.matched, snap.total), (1, 5));

    // a word of the machine's name, or of the project's name.
    directory.set_filter(with("beta"));
    assert_eq!(shape(&directory.snapshot().shown), ["0 b1 0"]);
    directory.set_filter(with("compiler"));
    // the project is the outermost listed parent's, which a2 and a3 share.
    assert_eq!(
        shape(&directory.snapshot().shown),
        ["0 a1 1", "1 a2 1", "2 a3 0"]
    );

    // a session whose parent does not match nests under the nearest one
    // that does, or is a root.
    directory.set_filter(with("docs parser"));
    assert_eq!(directory.snapshot().shown.len(), 0);
    directory.set_filter(with("parser"));
    assert_eq!(
        shape(&directory.snapshot().shown),
        ["0 a1 1", "1 a3 0", "0 b1 0"]
    );

    // machine and project filters.
    directory.set_filter(Filter {
        machine: Some("alpha".into()),
        ..Filter::default()
    });
    assert_eq!(directory.snapshot().matched, 4);
    directory.set_filter(Filter {
        project: ProjectFilter::Id("p2".into()),
        ..Filter::default()
    });
    assert_eq!(shape(&directory.snapshot().shown), ["0 a4 0"]);
    directory.set_filter(Filter {
        project: ProjectFilter::Unassigned,
        ..Filter::default()
    });
    assert_eq!(shape(&directory.snapshot().shown), ["0 b1 0"]);

    // no filter: every session again, built whole once.
    directory.set_filter(Filter::default());
    let snap = directory.snapshot();
    assert_eq!(snap.shown.len(), 5);
    assert_eq!(snap.matched, 5);
}

#[test]
fn hiding_closed_sessions_hides_what_they_started_too() {
    let mut directory = Directory::new();
    directory.relist(
        &m(),
        &[
            summary("open", None, Idle, 100),
            summary("kid", Some("open"), Idle, 90),
            summary("closed kid", Some("open"), SessionStatus::Closed, 80),
            summary("shut", None, SessionStatus::Closed, 70),
            summary("orphan", Some("shut"), Idle, 60),
            summary("last", None, Idle, 10),
        ],
    );
    assert_eq!(directory.snapshot().shown.len(), 6, "listed by default");
    directory.set_filter(Filter {
        hide_closed: true,
        ..Filter::default()
    });
    let snap = directory.snapshot();
    assert_eq!(shape(&snap.shown), ["0 open 1", "1 kid 0", "0 last 0"]);
    assert_eq!((snap.matched, snap.total), (3, 6));
}

#[test]
fn a_text_filter_opens_every_branch_and_a_machine_filter_keeps_the_preview() {
    let mut listing = vec![titled("p", None, "parent child", "m", "")];
    for id in ["a", "b", "c", "d", "e"] {
        listing.push(titled(id, Some("p"), "child", "m", ""));
    }
    let mut directory = Directory::new();
    directory.relist(&m(), &listing);
    directory.set_filter(Filter {
        machine: Some("m".into()),
        ..Filter::default()
    });
    assert_eq!(shape(&directory.snapshot().shown).len(), 5);
    directory.set_filter(Filter {
        query: "child parent".into(),
        ..Filter::default()
    });
    assert_eq!(
        shape(&directory.snapshot().shown),
        ["0 p 0"],
        "only the parent has both words"
    );
    directory.set_filter(Filter {
        query: "child".into(),
        ..Filter::default()
    });
    assert_eq!(shape(&directory.snapshot().shown).len(), 6, "all children");
    // changes under a filter show in the next snapshot.
    directory.apply(&[SummaryChange::Remove(SessionKey::new("m", "a"))]);
    assert_eq!(shape(&directory.snapshot().shown).len(), 5);
}
