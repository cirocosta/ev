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

/// `shape` with what a row leaves out and whether it is folded, so that
/// the change lists have to cover those too.
fn detail(rows: &Tree<SidebarRow>) -> Vec<String> {
    rows.iter()
        .zip(shape(rows))
        .map(|(row, text)| {
            format!(
                "{text} {} {} {:?} {} {}",
                row.folded,
                row.hidden.count,
                row.hidden.strongest,
                row.hidden.newest_ms,
                row.descendants
            )
        })
        .collect()
}

/// What each session row of `shown` leaves out, computed from the full
/// list alone: the descendants (in path order) that are not themselves
/// shown, charged to their nearest ancestor that is, and not the closed
/// ones when `hide_closed` drops them.
fn left_out(rows: &Tree<Arc<Summary>>, shown: &Tree<SidebarRow>, hide_closed: bool) -> Vec<String> {
    let listed: FxHashSet<SessionKey> = shown
        .iter()
        .filter_map(|row| row.session().map(|s| s.key.clone()))
        .collect();
    let mut totals: FxHashMap<SessionKey, Hidden> = FxHashMap::default();
    let mut below: FxHashMap<SessionKey, u32> = FxHashMap::default();
    // the ancestors of the next session: (depth, key, shown), and the
    // depth below which sessions are gone with a closed one
    let mut chain: Vec<(u8, SessionKey, bool)> = Vec::new();
    let mut gone_below: Option<u8> = None;
    for s in rows {
        while chain.last().is_some_and(|top| top.0 >= s.depth) {
            chain.pop();
        }
        if gone_below.is_some_and(|d| s.depth <= d) {
            gone_below = None;
        }
        let gone = gone_below.is_some() || (hide_closed && s.status == SessionStatus::Closed);
        if gone && gone_below.is_none() {
            gone_below = Some(s.depth);
        }
        let on = listed.contains(&s.key);
        if !gone {
            for (_, owner, _) in &chain {
                *below.entry(owner.clone()).or_default() += 1;
            }
        }
        if !gone
            && !on
            && let Some((_, owner, _)) = chain.iter().rev().find(|c| c.2)
        {
            totals.entry(owner.clone()).or_default().add(s);
        }
        chain.push((s.depth, s.key.clone(), on));
    }
    shown
        .iter()
        .filter_map(|row| {
            let s = row.session()?;
            let h = totals.get(&s.key).copied().unwrap_or_default();
            Some(format!(
                "{} {} {:?} {} {}",
                s.key.id,
                h.count,
                h.strongest,
                h.newest_ms,
                below.get(&s.key).copied().unwrap_or(0)
            ))
        })
        .collect()
}

/// What the rows say they leave out, in `left_out`'s words.
fn reported(shown: &Tree<SidebarRow>) -> Vec<String> {
    shown
        .iter()
        .filter_map(|row| {
            let s = row.session()?;
            let h = row.hidden;
            Some(format!(
                "{} {} {:?} {} {}",
                s.key.id, h.count, h.strongest, h.newest_ms, row.descendants
            ))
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

// one oracle loop: rows, change lists, counts and what rows leave out
#[allow(clippy::too_many_lines)]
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
    let mut folded: Vec<String> = Vec::new();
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
        if next(20) == 0 {
            let parent = format!("s{}", next(12));
            let on = !folded.contains(&parent);
            if on {
                folded.push(parent.clone());
            } else {
                folded.retain(|p| *p != parent);
            }
            directory.fold_children(&SessionKey::new("m", &parent), on);
        }
        // snapshots come between batches at irregular intervals.
        if step % 3 == 0 || next(4) == 0 {
            let snap = directory.snapshot();
            let (old, new) = (detail(&last.shown), detail(&snap.shown));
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
            for parent in &folded {
                fresh.fold_children(&SessionKey::new("m", parent), true);
            }
            let whole = fresh.snapshot();
            assert_eq!(detail(&whole.shown), detail(&last.shown), "step {step}");
            assert_eq!(
                left_out(&last.rows, &last.shown, filter.hide_closed),
                reported(&last.shown),
                "step {step}: what each row leaves out"
            );
            assert_eq!(whole.matched, last.matched, "step {step}: matched");
            // the filtered build, which reads every session, is the oracle
            // for the incremental one.
            let open: FxHashSet<SessionKey> = expanded
                .iter()
                .map(|parent| SessionKey::new("m", parent))
                .collect();
            let shut: FxHashSet<SessionKey> = folded
                .iter()
                .map(|parent| SessionKey::new("m", parent))
                .collect();
            let (oracle, kept) =
                super::super::sidebar::filtered(last.rows.iter().cloned(), filter, &open, &shut);
            let oracle: Tree<SidebarRow> = oracle.into_iter().collect();
            assert_eq!(detail(&oracle), detail(&last.shown), "step {step}: oracle");
            assert_eq!(kept, last.matched, "step {step}: oracle matched");
            check_find(&last, &model, filter, step);
        }
    }
}

/// `find` agrees with the rows: the index holds exactly the sessions in
/// key order, a session is `shown` where its row is, and one that is not
/// listed says why (closed, or an ancestor's fold or preview).
fn check_find(
    snap: &DirectorySnap,
    model: &FxHashMap<String, Summary>,
    filter: &Filter,
    step: u32,
) {
    let mut keys: Vec<SessionKey> = model.keys().map(|id| SessionKey::new("m", id)).collect();
    keys.sort();
    let indexed: Vec<SessionKey> = snap.index.iter().map(|s| s.key.clone()).collect();
    assert_eq!(indexed, keys, "step {step}: the index");
    for n in 0..120 {
        let id = format!("s{n}");
        let key = SessionKey::new("m", &id);
        let found = snap.find(&key);
        let Some(summary) = model.get(&id) else {
            assert!(found.is_none(), "step {step}: {id} is gone");
            continue;
        };
        let found = found.unwrap_or_else(|| panic!("step {step}: {id} is listed"));
        assert_eq!(found.summary.key, summary.key);
        assert!(
            snap.rows.iter().any(|s| Arc::ptr_eq(s, &found.summary)),
            "step {step}: {id} is the summary the rows hold"
        );
        let at = snap
            .shown
            .iter()
            .position(|row| row.session().is_some_and(|s| s.key == key));
        assert_eq!(found.shown, at, "step {step}: where {id} is");
        if at.is_none() {
            let h = &found.hiding;
            assert!(
                h.closed || h.filtered() || !h.ancestors.is_empty(),
                "step {step}: {id} is out, so something hides it: {h:?}"
            );
            assert!(
                !h.closed || filter.hide_closed,
                "step {step}: {id} is closed only for a filter that hides them"
            );
        } else {
            assert_eq!(
                found.hiding,
                Hiding::default(),
                "step {step}: {id} is listed"
            );
        }
    }
}

#[test]
fn a_filter_and_a_fold_are_named_as_what_hides_a_session() {
    let mut directory = Directory::new();
    directory.relist(&m(), &branchy());
    directory.fold_children(&SessionKey::new("m", "p"), true);
    let snap = directory.snapshot();
    let g = snap.find(&SessionKey::new("m", "g")).expect("g");
    assert_eq!(g.shown, None);
    let names: Vec<_> = g.hiding.ancestors.iter().map(|k| &*k.id).collect();
    assert_eq!(names, ["a", "p"], "nearest first");
    assert!(!g.hiding.filtered() && !g.hiding.closed);
    assert_eq!(
        snap.find(&SessionKey::new("m", "p")).expect("p").shown,
        Some(0)
    );
    assert!(snap.find(&SessionKey::new("m", "nobody")).is_none());
    // `d` is past the preview while the parent is open
    directory.fold_children(&SessionKey::new("m", "p"), false);
    let snap = directory.snapshot();
    let d = snap.find(&SessionKey::new("m", "d")).expect("d");
    assert_eq!((d.shown, d.hiding.ancestors.len()), (None, 1));
    // a search that names neither its title nor its machine
    directory.set_filter(Filter {
        query: "title".into(),
        machine: Some("other".into()),
        ..Filter::default()
    });
    let snap = directory.snapshot();
    let a = snap.find(&SessionKey::new("m", "a")).expect("a");
    assert!(
        a.hiding.machine && a.hiding.query && !a.hiding.project,
        "{a:?}"
    );
    assert_eq!(a.shown, None);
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

/// A tree that hides: `p` with children `a` (which has `g`), `b`, `c`, `d`
/// past the preview.
fn branchy() -> Vec<Summary> {
    let mut listing = vec![summary("p", None, Idle, 100)];
    for (n, id) in ["a", "b", "c", "d"].iter().enumerate() {
        listing.push(summary(id, Some("p"), Idle, 50 - i64::try_from(n).unwrap()));
    }
    listing.push(summary("g", Some("a"), Running, 7));
    listing
}

#[test]
fn project_filters_keep_folds_and_previews_unless_text_search_opens_them() {
    for project in [ProjectFilter::Id("p1".into()), ProjectFilter::Unassigned] {
        let assigned = matches!(project, ProjectFilter::Id(_));
        let mut listing = branchy();
        for session in &mut listing[..5] {
            session.title = format!("release {}", session.key.id).into();
        }
        listing[0].project = assigned.then(|| Arc::from("p1"));
        // The root's project decides membership, not the child's own project.
        listing[1].project = Some("other".into());
        listing.push(titled("other", None, "other", "m", "other"));
        let mut directory = Directory::new();
        directory.relist(&m(), &listing);
        directory.relist(
            &Arc::from("beta"),
            &[titled(
                "remote",
                None,
                "remote",
                "beta",
                if assigned { "p1" } else { "" },
            )],
        );
        let parent = SessionKey::new("m", "p");
        directory.fold_children(&parent, true);
        assert!(directory.snapshot().shown.iter().any(|row| row.folded));

        let mut filter = Filter {
            project,
            ..Filter::default()
        };
        directory.set_filter(filter.clone());
        assert_eq!(directory.snapshot().matched, 7, "project membership");
        filter.machine = Some(m());
        directory.set_filter(filter.clone());
        let snap = directory.snapshot();
        assert_eq!(snap.matched, 6, "project and machine membership");
        assert_eq!(shape(&snap.shown), ["0 p 4"]);
        assert!(snap.shown.get(0).unwrap().folded);

        directory.fold_children(&parent, false);
        let preview = ["0 p 4", "1 a 1", "2 g 0", "1 b 0", "1 c 0", "1 more p 1"];
        assert_eq!(shape(&directory.snapshot().shown), preview);
        directory.expand_children(&parent, true);
        assert_eq!(
            shape(&directory.snapshot().shown).last().unwrap(),
            "1 less p 1"
        );
        directory.expand_children(&parent, false);
        assert_eq!(shape(&directory.snapshot().shown), preview);

        directory.fold_children(&parent, true);
        directory.set_filter(Filter::default());
        assert!(directory.snapshot().shown.iter().any(|row| row.folded));
        filter.query = "  ".into();
        directory.set_filter(filter.clone());
        assert_eq!(shape(&directory.snapshot().shown), ["0 p 4"]);
        directory.set_filter(Filter {
            query: "d".into(),
            ..filter.clone()
        });
        assert_eq!(shape(&directory.snapshot().shown), ["0 d 0"]);
        directory.set_filter(Filter {
            query: "release".into(),
            ..filter.clone()
        });
        let snap = directory.snapshot();
        assert_eq!(
            shape(&snap.shown),
            ["0 p 4", "1 a 0", "1 b 0", "1 c 0", "1 d 0"]
        );
        assert!(snap.shown.iter().all(|row| !row.folded));
        directory.set_filter(filter);
        assert_eq!(shape(&directory.snapshot().shown), ["0 p 4"]);
        assert!(directory.snapshot().shown.get(0).unwrap().folded);
    }
}

#[test]
fn a_folded_parent_shows_no_children_and_says_what_they_hold() {
    let mut directory = Directory::new();
    directory.relist(&m(), &branchy());
    let p = SessionKey::new("m", "p");
    let open = directory.snapshot();
    // the preview leaves `d` out: a quiet one, updated at 47
    let row = open.shown.get(0).expect("p");
    assert_eq!(
        (row.hidden.count, row.hidden.strongest, row.hidden.newest_ms),
        (1, Attention::Quiet, 47)
    );
    // `a`, `g`, `b`, `c` shown and `d` left out; `a` holds `g`
    assert_eq!(row.descendants, 5);
    assert_eq!(open.shown.get(1).expect("a").descendants, 1);
    directory.fold_children(&p, true);
    let folded = directory.snapshot();
    assert_eq!(shape(&folded.shown), ["0 p 4"], "no children, no view more");
    let row = folded.shown.get(0).expect("p");
    assert!(row.folded);
    assert_eq!(row.descendants, 5, "folding does not change the count");
    // a, b, c, d and g: the running grandchild is the strongest
    assert_eq!(
        (row.hidden.count, row.hidden.strongest, row.hidden.newest_ms),
        (5, Attention::Running, 50)
    );
    assert_eq!(folded.rows.len(), 6, "the full list keeps them");
    // a child changing changes the parent's aggregate, nothing else
    let mut ask = summary("g", Some("a"), Question, 90);
    ask.last_turn = None;
    directory.apply(&[SummaryChange::Upsert(ask)]);
    let after = directory.snapshot();
    let row = after.shown.get(0).expect("p");
    assert_eq!(
        (row.hidden.count, row.hidden.strongest, row.hidden.newest_ms),
        (5, Attention::Question, 90)
    );
    let mut changes = Vec::new();
    after.shown_changes_since(folded.generation, &folded.shown, &mut changes);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].new, 0..1);
    directory.fold_children(&p, false);
    assert_eq!(
        shape(&directory.snapshot().shown),
        ["0 p 4", "1 a 1", "2 g 0", "1 b 0", "1 c 0", "1 more p 1"]
    );
}

#[test]
fn a_hidden_failure_is_not_rolled_up_as_attention_and_a_search_ignores_folds() {
    let mut directory = Directory::new();
    let mut listing = branchy();
    listing[5].status = Idle;
    listing[5].last_turn = Some(LastTurn {
        time_ms: 5,
        end: TurnEnd::Failed,
        error: None,
    });
    directory.relist(&m(), &listing);
    directory.fold_children(&SessionKey::new("m", "p"), true);
    let snap = directory.snapshot();
    assert_eq!(
        snap.shown.get(0).expect("p").hidden.strongest,
        Attention::Quiet
    );
    assert_eq!(snap.shown.get(0).expect("p").hidden.failed, 1);
    // a text filter opens every branch whatever was folded
    directory.set_filter(Filter {
        query: "m".into(),
        ..Filter::default()
    });
    let snap = directory.snapshot();
    assert!(snap.shown.iter().all(|row| !row.folded));
    assert!(snap.shown.len() > 1);
    assert!(snap.shown.iter().all(|row| row.hidden.failed == 0));
}

#[test]
fn overflow_counts_failures_only_on_the_nearest_shown_ancestor() {
    let mut directory = Directory::new();
    let mut listing = branchy();
    // `g` now belongs to overflow child `d`, rather than shown child `a`.
    listing[5] = summary("g", Some("d"), Idle, 7);
    listing[5].last_turn = Some(LastTurn {
        time_ms: 7,
        end: TurnEnd::Failed,
        error: None,
    });
    listing[4].last_turn = listing[5].last_turn.clone();
    directory.relist(&m(), &listing);
    let p = SessionKey::new("m", "p");
    let preview = directory.snapshot();
    assert_eq!(preview.shown.get(0).expect("p").hidden.failed, 2);
    directory.expand_children(&p, true);
    directory.fold_children(&listing[4].key, true);
    let revealed = directory.snapshot();
    assert_eq!(revealed.shown.get(0).expect("p").hidden.failed, 0);
    let d = revealed
        .shown
        .iter()
        .find(|r| r.session().is_some_and(|s| s.key == listing[4].key))
        .expect("d");
    assert_eq!(d.hidden.failed, 1);
}
