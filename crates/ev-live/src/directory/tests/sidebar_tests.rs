//! The sidebar's rows: one for each top session, following random
//! changes like a fresh build, sharing, and filters.

use super::sidebar::query_excludes;
use super::*;
use crate::directory::Extra;
use crate::tree::Change;
use ev_protocol::session_labels::Label;

/// The sidebar's rows as text: `id count` of what the session started.
fn shape(rows: &Tree<SidebarRow>) -> Vec<String> {
    rows.iter()
        .map(|row| format!("{} {}", row.summary.key.id, row.descendants.count))
        .collect()
}

/// `shape` with all a row says, so that the change lists have to cover it.
fn detail(rows: &Tree<SidebarRow>) -> Vec<String> {
    rows.iter()
        .map(|row| {
            let d = row.descendants;
            format!(
                "{} {:?} {} {} {} {:?} {}",
                row.summary.key.id,
                row.summary.status,
                row.summary.updated_ms,
                d.count,
                d.failed,
                d.strongest,
                d.newest_ms,
            )
        })
        .collect()
}

/// The rows as the full list alone says they are: every session charged
/// to the one at the top of its parent chain.
fn expected(snap: &DirectorySnap, filter: &Filter) -> Vec<String> {
    let mut totals: FxHashMap<SessionKey, (Descendants, bool)> = FxHashMap::default();
    let words = filter.words();
    for s in &snap.rows {
        let mut chain = vec![s];
        for _ in 0..s.depth {
            let parent = chain.last().unwrap().parent.as_ref().expect("a parent");
            chain.push(snap.session(parent).expect("listed"));
        }
        let top = *chain.last().unwrap();
        if filter.hide_closed && chain.iter().any(|s| s.status == SessionStatus::Closed) {
            continue;
        }
        let total = totals.entry(top.key.clone()).or_default();
        if s.depth > 0 {
            total.0.add(s);
        }
        total.1 |= !query_excludes(s, &words);
    }
    snap.rows
        .iter()
        .filter(|top| top.depth == 0 && !top.is_assistant() && !filter.machine_excludes(top))
        .filter_map(|top| {
            let labeled = match &filter.label {
                LabelFilter::Any => true,
                LabelFilter::Unlabeled => top.labels() == Some(&[]),
                LabelFilter::Pair(pair) => top.labels().is_some_and(|labels| {
                    labels
                        .iter()
                        .any(|label| label.key == pair.key && label.value == pair.value)
                }),
            };
            let (d, matched) = totals.get(&top.key)?;
            (*matched && labeled).then(|| {
                format!(
                    "{} {:?} {} {} {} {:?} {}",
                    top.key.id,
                    top.status,
                    top.updated_ms,
                    d.count,
                    d.failed,
                    d.strongest,
                    d.newest_ms,
                )
            })
        })
        .collect()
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

#[test]
fn hiding_closed_sessions_follows_random_changes_like_a_fresh_build() {
    follow_random_changes(&Filter {
        hide_closed: true,
        ..Filter::default()
    });
}

#[test]
fn a_search_follows_random_changes_like_a_fresh_build() {
    follow_random_changes(&Filter {
        query: "7".into(),
        hide_closed: true,
        ..Filter::default()
    });
}

#[test]
fn sidebar_label_filters_follow_random_changes_like_a_fresh_build() {
    for label in [
        LabelFilter::Pair(Label::parse("team=one").unwrap()),
        LabelFilter::Unlabeled,
    ] {
        follow_random_changes(&Filter {
            label,
            hide_closed: true,
            ..Filter::default()
        });
    }
}

fn with_labels(labels: impl Into<Arc<[Label]>>) -> Arc<Extra> {
    Arc::new(Extra {
        organization_labels: Some(labels.into()),
        ..Extra::default()
    })
}

// one oracle loop: rows, change lists and finding
fn follow_random_changes(filter: &Filter) {
    let mut seed = 0x0bad_cafe_f00d_1234u64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let statuses = [Idle, Running, Question, SessionStatus::Closed];
    let mut directory = Directory::new();
    directory.set_filter(filter.clone());
    let mut model: FxHashMap<String, Summary> = FxHashMap::default();
    let mut last = directory.snapshot();
    for step in 0..4000 {
        let mut batch = Vec::new();
        for _ in 0..=next(3) {
            let id = format!("s{}", next(120));
            if next(10) == 0 {
                model.remove(&id);
                batch.push(SummaryChange::Remove(SessionKey::new("m", &id)));
            } else {
                // a few parents have many children
                let parent = match next(4) {
                    0 => Some(format!("s{}", next(6))),
                    1 => Some(format!("s{}", next(120))),
                    _ => None,
                };
                let mut s = summary(
                    &id,
                    parent.as_deref(),
                    statuses[usize::try_from(next(statuses.len() as u64)).expect("small")],
                    i64::try_from(next(40)).expect("small"),
                );
                if next(30) == 0 {
                    s.extra = Some(assistant());
                } else if filter.label != LabelFilter::Any {
                    s.extra = match next(4) {
                        0 => None,
                        1 => Some(with_labels([])),
                        n => {
                            let value = if n == 2 { "one" } else { "two" };
                            Some(with_labels([Label {
                                key: "team".into(),
                                value: value.into(),
                            }]))
                        }
                    };
                }
                model.insert(id.clone(), s.clone());
                batch.push(SummaryChange::Upsert(s));
            }
        }
        directory.apply(&batch);
        // snapshots come between batches at irregular intervals.
        if step % 3 == 0 || next(4) == 0 {
            let snap = directory.snapshot();
            let (old, new) = (detail(&last.shown), detail(&snap.shown));
            let mut read = Vec::new();
            snap.shown
                .diff(&last.shown, SidebarRow::same, |c| read.push(c));
            assert_eq!(patched(&old, &read, &new), new, "step {step}: read");
            last = snap;
            let mut fresh = Directory::new();
            fresh.set_filter(filter.clone());
            let listing: Vec<Summary> = model.values().cloned().collect();
            fresh.relist(&m(), &listing);
            assert_eq!(
                detail(&fresh.snapshot().shown),
                detail(&last.shown),
                "step {step}: fresh"
            );
            assert_eq!(
                expected(&last, filter),
                detail(&last.shown),
                "step {step}: the full list"
            );
            check_find(&last, &model, filter, step);
        }
    }
}

fn assistant() -> Arc<Extra> {
    Arc::new(Extra {
        assistant: true,
        ..Extra::default()
    })
}

/// `find` agrees with the rows: the index holds exactly the sessions in
/// key order, a session is `shown` where the row of its top session is,
/// and one without a row says why.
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
        if !model.contains_key(&id) {
            assert!(found.is_none(), "step {step}: {id} is gone");
            continue;
        }
        let found = found.unwrap_or_else(|| panic!("step {step}: {id} is listed"));
        let top = snap.top(&found.summary);
        assert_eq!(top.depth, 0);
        let at = snap.shown.iter().position(|row| row.summary.key == top.key);
        assert_eq!(found.shown, at, "step {step}: where {id} is");
        let h = &found.hiding;
        if at.is_none() {
            assert!(
                h.closed || h.assistant || h.filtered(),
                "step {step}: {id} is out, so something hides it: {h:?}"
            );
        } else {
            assert!(!h.filtered() && !h.assistant, "step {step}: {id}: {h:?}");
        }
        assert!(!h.closed || filter.hide_closed, "step {step}: {id}");
    }
}

/// `p` with children `a` (which started `g`), `b`, `c` and `d`.
fn branchy() -> Vec<Summary> {
    let mut listing = vec![summary("p", None, Idle, 100)];
    for (n, id) in ["a", "b", "c", "d"].iter().enumerate() {
        listing.push(summary(id, Some("p"), Idle, 50 - i64::try_from(n).unwrap()));
    }
    listing.push(summary("g", Some("a"), Running, 7));
    listing
}

#[test]
fn children_never_have_rows_and_their_parent_says_what_they_hold() {
    let mut directory = Directory::new();
    let mut listing = branchy();
    listing.push(summary("z", None, Idle, 10));
    directory.relist(&m(), &listing);
    let before = directory.snapshot();
    assert_eq!(shape(&before.shown), ["p 5", "z 0"]);
    assert_eq!(before.rows.len(), 7, "the full list keeps them");
    let row = before.shown.get(0).expect("p");
    assert_eq!(
        (row.descendants.strongest, row.descendants.newest_ms),
        (Attention::Running, 50)
    );
    // a grandchild that asks for approval changes its parent's row alone
    directory.apply(&[SummaryChange::Upsert(summary("g", Some("a"), Question, 90))]);
    let after = directory.snapshot();
    let row = after.shown.get(0).expect("p");
    assert_eq!(
        (row.descendants.strongest, row.descendants.newest_ms),
        (Attention::Question, 90)
    );
    assert_eq!(row.summary.status, Idle);
    let mut changes = Vec::new();
    after
        .shown
        .diff(&before.shown, SidebarRow::same, |c| changes.push(c));
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].new, 0..1);
    // a child is found on its parent's row
    let g = after.find(&SessionKey::new("m", "g")).expect("g");
    assert_eq!((g.shown, g.hiding), (Some(0), Hiding::default()));
    assert!(after.find(&SessionKey::new("m", "nobody")).is_none());
}

#[test]
fn a_failure_below_is_counted_and_is_not_attention() {
    let mut directory = Directory::new();
    let mut listing = branchy();
    listing[5].status = Idle;
    listing[5].last_turn = Some(LastTurn {
        time_ms: 5,
        end: TurnEnd::Failed,
        error: None,
    });
    directory.relist(&m(), &listing);
    let snap = directory.snapshot();
    let below = snap.shown.get(0).expect("p").descendants;
    assert_eq!((below.failed, below.strongest), (1, Attention::Quiet));
}

#[test]
fn the_assistant_has_no_row_and_stays_in_the_full_list() {
    let mut directory = Directory::new();
    let mut helper = summary("helper", None, Question, 100);
    helper.extra = Some(assistant());
    directory.relist(
        &m(),
        &[
            helper,
            summary("its child", Some("helper"), Running, 90),
            summary("p", None, Idle, 10),
        ],
    );
    let snap = directory.snapshot();
    assert_eq!(shape(&snap.shown), ["p 0"]);
    assert_eq!(snap.rows.len(), 3);
    let found = snap.find(&SessionKey::new("m", "its child")).expect("kid");
    assert!(found.shown.is_none() && found.hiding.assistant);
    assert!(!found.hiding.filtered(), "no filter to clear");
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
    assert_eq!(
        before.shown.len(),
        before.rows.iter().filter(|s| s.depth == 0).count()
    );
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
    let mut rows = 0;
    after.shown.diff(&before.shown, SidebarRow::same, |c| {
        rows += c.old.len() + c.new.len();
    });
    assert!(rows <= 20 * 40, "{rows} sidebar rows changed");
    assert!(
        after.shown.len() < before.shown.len(),
        "closed sessions are not shown"
    );
    assert_eq!(directory.reorders(), 1, "never sorted everything again");
    // reopening brings them back.
    for change in &mut changes {
        if let SummaryChange::Upsert(s) = change {
            s.status = Idle;
        }
    }
    directory.apply(&changes);
    assert_eq!(directory.snapshot().shown.len(), before.shown.len());
}

#[test]
fn few_changed_sessions_change_few_sidebar_rows() {
    let mut listing = big(50_000);
    let mut directory = Directory::new();
    directory.relist(&m(), &listing);
    let before = directory.snapshot();
    assert!(before.shown.len() < before.rows.len());
    let mut changes = Vec::new();
    for n in 0..20 {
        let s = &mut listing[(n * 2477 + 11) % 50_000];
        s.updated_ms += 3_000_000;
        s.status = Running;
        changes.push(SummaryChange::Upsert(s.clone()));
    }
    directory.apply(&changes);
    let after = directory.snapshot();
    let mut diffed = 0;
    after.shown.diff(&before.shown, SidebarRow::same, |c| {
        diffed += c.old.len() + c.new.len();
    });
    assert!(diffed <= 20 * 40, "{diffed}");
    assert_eq!(directory.reorders(), 1, "never sorted everything again");
}

fn titled(id: &str, parent: Option<&str>, title: &str, machine: &str) -> Summary {
    Summary {
        key: SessionKey::new(machine, id),
        title: title.into(),
        parent: parent.map(|p| SessionKey::new(machine, p)),
        ..summary(id, parent, Idle, 1)
    }
}

#[test]
fn label_filter_combines_with_machine_and_uses_top_session() {
    let mut directory = Directory::new();
    let alpha: Arc<str> = "alpha".into();
    let mut labeled = titled("a1", None, "first", "alpha");
    labeled.extra = Some(with_labels([Label::parse("team=one").unwrap()]));
    let mut unlabeled = titled("a2", None, "second", "alpha");
    unlabeled.extra = Some(with_labels([]));
    directory.relist(
        &alpha,
        &[
            labeled,
            titled("child", Some("a1"), "child", "alpha"),
            unlabeled,
            titled("old", None, "unknown labels", "alpha"),
        ],
    );
    directory.set_filter(Filter {
        label: LabelFilter::Pair(Label::parse("team=one").unwrap()),
        machine: Some("alpha".into()),
        ..Filter::default()
    });
    assert_eq!(shape(&directory.snapshot().shown), ["a1 1"]);
    let snapshot = directory.snapshot();
    let hidden = snapshot.find(&SessionKey::new("alpha", "a2")).unwrap();
    assert!(hidden.hiding.label && hidden.hiding.filtered());
    directory.set_filter(Filter {
        label: LabelFilter::Unlabeled,
        ..Filter::default()
    });
    assert_eq!(shape(&directory.snapshot().shown), ["a2 0"]);
    directory.set_filter(Filter {
        label: LabelFilter::Pair(Label::parse("team=one").unwrap()),
        machine: Some("beta".into()),
        ..Filter::default()
    });
    assert!(directory.snapshot().shown.is_empty());
}

#[test]
fn label_listing_changes_refresh_the_filtered_rows() {
    let machine: Arc<str> = "m".into();
    let mut strings = Interner::default();
    let make = |labels: serde_json::Value, strings: &mut Interner| {
        let info: ev_client::SessionInfo = serde_json::from_value(serde_json::json!({
            "id": "abc", "cwd": "/w", "status": "idle",
            "updated": "2026-10-18T12:00:00Z", "labels": labels
        }))
        .unwrap();
        Summary::from_info(&machine, &info, strings)
    };
    let mut directory = Directory::new();
    directory.set_filter(Filter {
        label: LabelFilter::Pair(Label::parse("team=one").unwrap()),
        ..Filter::default()
    });
    directory.relist(&machine, &[make(serde_json::json!([]), &mut strings)]);
    assert!(directory.snapshot().shown.is_empty());
    directory.relist(
        &machine,
        &[make(
            serde_json::json!([{ "key": "team", "value": "one" }]),
            &mut strings,
        )],
    );
    assert_eq!(shape(&directory.snapshot().shown), ["abc 0"]);
    for (key, value) in [("team", "One"), ("Team", "one"), ("area", "one")] {
        directory.relist(
            &machine,
            &[make(
                serde_json::json!([{ "key": key, "value": value }]),
                &mut strings,
            )],
        );
        assert!(directory.snapshot().shown.is_empty(), "{key}={value}");
    }
    directory.relist(&machine, &[make(serde_json::json!([]), &mut strings)]);
    assert!(directory.snapshot().shown.is_empty());
}

#[test]
fn a_search_finds_a_parent_by_what_it_started() {
    let mut directory = Directory::new();
    let (alpha, beta): (Arc<str>, Arc<str>) = ("alpha".into(), "beta".into());
    directory.relist(
        &alpha,
        &[
            titled("a1", None, "Fix the Parser", "alpha"),
            titled("a2", Some("a1"), "write docs", "alpha"),
            titled("a3", Some("a2"), "lexer tests", "alpha"),
            titled("a4", None, "other", "alpha"),
        ],
    );
    directory.relist(&beta, &[titled("b1", None, "parser on beta", "beta")]);
    let with = |query: &str| Filter {
        query: query.into(),
        ..Filter::default()
    };
    let mut rows = |filter: Filter| {
        directory.set_filter(filter);
        let mut rows = shape(&directory.snapshot().shown);
        rows.sort();
        rows
    };

    // every word, in any case, in one session of the tree
    assert_eq!(rows(with("LEXER tests")), ["a1 2"]);
    assert_eq!(rows(with("parser")), ["a1 2", "b1 0"]);
    assert_eq!(
        rows(with("docs parser")),
        [""; 0],
        "no one session has both"
    );
    // the machine's name
    assert_eq!(rows(with("beta")), ["b1 0"]);

    // the machine filter looks at the top session
    let on = Filter {
        machine: Some("alpha".into()),
        ..Filter::default()
    };
    assert_eq!(rows(on), ["a1 2", "a4 0"]);
    assert_eq!(rows(Filter::default()), ["a1 2", "a4 0", "b1 0"]);

    // a search is judged alone, whatever else leaves the row out
    directory.set_filter(Filter {
        query: "nothing".into(),
        machine: Some("beta".into()),
        ..Filter::default()
    });
    let found = directory.snapshot();
    let a3 = found.find(&SessionKey::new("alpha", "a3")).expect("a3");
    assert!(a3.hiding.machine && a3.hiding.query && !a3.hiding.label);
}

#[test]
fn closed_sessions_count_for_nothing_while_they_are_hidden() {
    let mut directory = Directory::new();
    directory.relist(
        &m(),
        &[
            summary("open", None, Idle, 100),
            summary("kid", Some("open"), Idle, 90),
            summary("closed kid", Some("open"), SessionStatus::Closed, 80),
            summary("under closed", Some("closed kid"), Question, 75),
            summary("shut", None, SessionStatus::Closed, 70),
            summary("orphan", Some("shut"), Idle, 60),
            summary("last", None, Idle, 10),
        ],
    );
    assert_eq!(
        shape(&directory.snapshot().shown),
        ["open 3", "shut 1", "last 0"],
        "listed by default"
    );
    directory.set_filter(Filter {
        hide_closed: true,
        ..Filter::default()
    });
    let snap = directory.snapshot();
    assert_eq!(shape(&snap.shown), ["open 1", "last 0"]);
    assert_eq!(
        snap.shown.get(0).expect("open").descendants.strongest,
        Attention::Quiet
    );
    // nor does a search find a session by what was closed under it
    directory.set_filter(Filter {
        query: "under".into(),
        hide_closed: true,
        ..Filter::default()
    });
    assert!(directory.snapshot().shown.is_empty());
}
