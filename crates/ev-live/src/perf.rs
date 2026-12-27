//! Perf cases of the data plane, run by `examples/perf.rs` through
//! `ev-gauge`. Each case names the claim it measures.
//!
//! Reader-side cases (`live.slot.load`, `live.tree.diff`,
//! `live.tree.diff_unshared`, `live.hub.firehose`) are declared
//! `zero_alloc`: the gauge fails them on any allocating sample; writer-side cases (`live.fold.*`, `live.directory.*`) report
//! their rate in notes.

use std::hint::black_box;
use std::sync::Arc;

use ev_gauge::{Case, Run};

use crate::directory::{Directory, Filter, SessionStatus, Summary, SummaryChange};
use crate::firehose::{Firehose, Params};
use crate::row::{Fold, NoteKind, NoteRow, Row, RowBody, RowId};
use crate::session::SessionSnap;
use crate::slot::{Slot, Wakes};
use crate::tree::Tree;

mod child;
mod client;
mod derive;
mod notifications;
mod retire;
mod stream;
mod streaming;
mod summary;
mod terminal;
mod timeline;

/// Every case, with its p95 budget in microseconds.
pub const CASES: &[Case] = &[
    Case::new("live.slot.load", 1, slot_load).zero_alloc(),
    Case::new("live.tree.push", 200, tree_push),
    Case::new("live.tree.edit_tail", 50, tree_edit_tail),
    Case::new("live.tree.recorded_set_asc", 100, |run| {
        recorded_set(run, false);
    })
    .report_only(),
    Case::new("live.tree.recorded_set_desc", 100, |run| {
        recorded_set(run, true);
    })
    .report_only(),
    Case::new("live.tree.diff", 20, tree_diff).zero_alloc(),
    Case::new("live.tree.diff_unshared", 5, tree_diff_unshared).zero_alloc(),
    Case::new("live.fold.batch", 2000, stream::fold_batch),
    Case::new("live.publish.open_turn", 20, stream::publish_open_turn),
    Case::new("live.replay.300k", 2_000_000, stream::replay_300k),
    Case::new("live.replay.long_turn", 2_000_000, stream::replay_long_turn),
    Case::new("live.directory.relist_50k", 20_000, directory_relist),
    Case::new("live.directory.apply", 50, directory_apply),
    Case::new(
        "live.directory.label_activity_30k",
        50,
        directory_label_activity,
    )
    .report_only(),
    Case::new("live.directory.label_edit_30k", 5000, directory_label_edit).report_only(),
    // measured 62 to 67 us p50 before the fingerprint, 24 us and no
    // allocation after, on a loaded host: the budget is about eight times
    // the p95 seen
    Case::new("live.archives.tick_10k", 200, archives_tick_10k).zero_alloc(),
    Case::new("live.directory.filter_50k", 20_000, directory_filter_50k),
    Case::new(
        "live.directory.remove_parents",
        5000,
        directory_remove_parents,
    ),
    Case::new("live.directory.cycle", 5000, directory_cycle),
    Case::new("live.directory.hide_closed_50k", 50, directory_hide_closed),
    Case::new(
        "live.directory.close_reopen_50k",
        5000,
        directory_close_reopen,
    ),
    Case::new(
        "live.directory.child_update_50k",
        5000,
        directory_child_update,
    ),
    Case::new("live.directory.find_50k", 5000, directory_find),
    Case::new("live.directory.reveal_50k", 50, directory_reveal).report_only(),
    Case::new("live.summary.cold_100k", 3_000, summary::cold_100k),
    Case::new("live.summary.publish_100k", 300, summary::publish_100k),
    Case::new(
        "live.summary.build_watched_100k",
        6_000,
        summary::build_watched_100k,
    ),
    Case::new(
        "live.summary.publish_watched_100k",
        300,
        summary::publish_watched_100k,
    ),
    Case::new("live.child.route_256", 100, child::route).report_only(),
    Case::new("live.child.update", 60, child::child_update),
    Case::new("live.child.copublish_1024", 100, child::copublish).report_only(),
    // report-only until their numbers are known; see `perf::timeline`
    Case::new("live.timeline.watch_100k", 20_000, timeline::watch_100k).report_only(),
    Case::new(
        "live.timeline.aggregate_100k",
        20_000,
        timeline::aggregate_100k::<false>,
    )
    .report_only(),
    Case::new(
        "live.timeline.hot_paths_100k",
        20_000,
        timeline::aggregate_100k::<true>,
    )
    .report_only(),
    Case::new(
        "live.timeline.derive_active_tail_100k",
        1_000,
        timeline::derive_active_tail_100k,
    )
    .report_only(),
    Case::new(
        "live.timeline.publish_watched_100k",
        300,
        timeline::publish_watched_100k,
    )
    .report_only(),
    Case::new("live.timeline.layout_100k", 20_000, timeline::layout_100k).report_only(),
    Case::new(
        "live.timeline.relayout_100k",
        1_000,
        timeline::relayout_100k,
    )
    .report_only(),
    Case::new(
        "live.timeline.active_tail_100k",
        1_000,
        timeline::active_tail_100k,
    )
    .report_only(),
    Case::new(
        "live.timeline.child_keys_100k",
        100,
        timeline::child_keys_100k,
    )
    .report_only(),
    Case::new("live.hub.firehose", 100, stream::hub_firehose).zero_alloc(),
    // the last resort has a price too: a retire the caller must free
    // itself (a snapshot of about half a megabyte) stays under this.
    Case::new("live.hub.retire_burst", 250, retire::retire_burst),
    Case::new("live.hub.retire_frames", 20, retire::retire_frames),
    Case::new("live.hub.replay_lag", 5000, stream::replay_lag),
    Case::new("live.stream.sustained_1k", 20, streaming::sustained_1k),
    Case::new("live.stream.sustained_16k", 20, streaming::sustained_16k),
    Case::new("live.stream.sustained_256k", 20, streaming::sustained_256k),
    Case::new(
        "live.stream.adversarial_tail",
        20,
        streaming::adversarial_tail,
    ),
    Case::new(
        "live.stream.adversarial_fence",
        40,
        streaming::adversarial_fence,
    ),
    Case::new("live.stream.growth.list_8k", 1, |run| {
        streaming::growth(run, streaming::Growth::List, 8 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.list_32k", 1, |run| {
        streaming::growth(run, streaming::Growth::List, 32 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.list_128k", 1, |run| {
        streaming::growth(run, streaming::Growth::List, 128 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.formatted_list_8k", 1, |run| {
        streaming::growth(run, streaming::Growth::FormattedList, 8 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.formatted_list_32k", 1, |run| {
        streaming::growth(run, streaming::Growth::FormattedList, 32 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.formatted_list_128k", 1, |run| {
        streaming::growth(run, streaming::Growth::FormattedList, 128 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.nested_list_8k", 1, |run| {
        streaming::growth(run, streaming::Growth::NestedList, 8 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.nested_list_32k", 1, |run| {
        streaming::growth(run, streaming::Growth::NestedList, 32 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.nested_list_128k", 1, |run| {
        streaming::growth(run, streaming::Growth::NestedList, 128 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.quote_8k", 1, |run| {
        streaming::growth(run, streaming::Growth::Quote, 8 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.quote_32k", 1, |run| {
        streaming::growth(run, streaming::Growth::Quote, 32 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.quote_128k", 1, |run| {
        streaming::growth(run, streaming::Growth::Quote, 128 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.table_8k", 1, |run| {
        streaming::growth(run, streaming::Growth::Table, 8 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.table_32k", 1, |run| {
        streaming::growth(run, streaming::Growth::Table, 32 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.table_128k", 1, |run| {
        streaming::growth(run, streaming::Growth::Table, 128 << 10);
    })
    .report_only(),
    Case::new("live.stream.table_shape.stable", 1, |run| {
        streaming::table_growth(run, "| alpha | 12  |\n");
    })
    .report_only(),
    Case::new("live.stream.table_shape.wider", 1, |run| {
        streaming::table_growth(run, "| alphagrow|12|\n");
    })
    .report_only(),
    Case::new("live.stream.table_shape.text", 1, |run| {
        streaming::table_growth(run, "| alpha | no  |\n");
    })
    .report_only(),
    Case::new("live.stream.growth.paragraph_8k", 1, |run| {
        streaming::growth(run, streaming::Growth::Paragraph, 8 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.paragraph_32k", 1, |run| {
        streaming::growth(run, streaming::Growth::Paragraph, 32 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.paragraph_128k", 1, |run| {
        streaming::growth(run, streaming::Growth::Paragraph, 128 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.fence_8k", 1, |run| {
        streaming::growth(run, streaming::Growth::Fence, 8 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.fence_32k", 1, |run| {
        streaming::growth(run, streaming::Growth::Fence, 32 << 10);
    })
    .report_only(),
    Case::new("live.stream.growth.fence_128k", 1, |run| {
        streaming::growth(run, streaming::Growth::Fence, 128 << 10);
    })
    .report_only(),
    Case::new("live.client.decode_batch", 400, client::decode_batch),
    Case::new("live.client.listing_50k", 30_000, client::listing_50k),
    Case::new("live.markdown.parse", 60, derive::markdown_parse),
    Case::new(
        "live.markdown.table_2000",
        3000,
        derive::markdown_table_2000,
    ),
    Case::new(
        "live.markdown.stream_delta",
        30,
        derive::markdown_stream_delta,
    ),
    Case::new("live.derive.tool_result", 60, derive::derive_tool_result),
    Case::new("live.derive.group_append", 20, derive::derive_group_append),
    Case::new("live.derive.plan_append", 75, derive::derive_plan_append),
    Case::new("live.derive.diff_2000", 1000, derive::derive_diff),
    Case::new(
        "live.notifications.upsert_remove_100k",
        200,
        notifications::upsert_remove_100k,
    ),
    Case::new("live.term.burst", 400, terminal::burst),
    Case::new("live.term.redraw", 100, terminal::redraw),
];

fn row(n: u64) -> Row {
    Row {
        id: RowId(n),
        rev: 0,
        depth: 1,
        fold: Fold::None,
        body: Arc::new(RowBody::Note(NoteRow {
            kind: NoteKind::Close,
            text: "row".into(),
            detail: "".into(),
            lines: (0, 0),
        })),
    }
}

/// 1,000 generation checks and 4 loads: what a frame spends on slots
/// that did not change, plus the ones that did.
fn slot_load(run: &mut Run) {
    let wakes = Wakes::new(|| {});
    let slots: Vec<Slot<SessionSnap>> = (0..64)
        .map(|n| {
            Slot::new(
                Arc::new(SessionSnap::connecting(format!("s{n}").into())),
                &wakes,
            )
        })
        .collect();
    for _ in 0..300 {
        run.sample(|| {
            let mut sum = 0u64;
            for at in 0..1000 {
                sum = sum.wrapping_add(slots[at & 63].generation());
            }
            let mut rows = 0;
            for slot in &slots[..4] {
                rows += slot.load().rows.len();
            }
            black_box((sum, rows))
        });
    }
}

/// 10,000 pushes into a new tree.
fn tree_push(run: &mut Run) {
    for _ in 0..100 {
        let tree = run.sample(|| {
            let mut tree = Tree::new();
            for n in 0..10_000u64 {
                tree.push(n);
            }
            tree
        });
        black_box(tree);
    }
}

/// A publish of a long session: set the last row, push one, clone. The
/// held snapshot keeps the old path alive, so each edit copies it.
fn tree_edit_tail(run: &mut Run) {
    let mut tree: Tree<Row> = (0..300_000).map(row).collect();
    let mut held = tree.clone();
    let mut copied = 0;
    for n in 0..200u64 {
        let (last, next) = (row(1_000_000 + n), row(2_000_000 + n));
        let published = run.sample(|| {
            tree.set(tree.len() - 1, last);
            tree.push(next);
            tree.clone()
        });
        copied = published.unshared_nodes(&held);
        held = published;
    }
    run.note(
        "nodes_copied_per_publish",
        f64::from(u32::try_from(copied).unwrap_or(u32::MAX)),
    );
    run.note(
        "depth",
        f64::from(u32::try_from(tree.depth()).unwrap_or(u32::MAX)),
    );
}

/// A full edit record of disjoint same-length replacements, built either
/// from the front or from the back. Both orders must record the same ranges.
fn recorded_set(run: &mut Run, reverse: bool) {
    const EDITS: usize = crate::tree::MAX_REGIONS;
    let mut changes = Vec::with_capacity(EDITS);
    for _ in 0..300 {
        let mut tree: Tree<usize> = (0..EDITS * 8).collect();
        assert!(!tree.take_changes(&mut changes));
        run.sample(|| {
            for n in 0..EDITS {
                let n = if reverse { EDITS - 1 - n } else { n };
                tree.set(n * 8, usize::MAX);
            }
        });
        assert!(tree.take_changes(&mut changes));
        assert_eq!(changes.len(), EDITS);
        for (n, change) in changes.iter().enumerate() {
            let at = n * 8;
            assert_eq!(change.old, at..at + 1);
            assert_eq!(change.new, change.old);
        }
        black_box(tree);
    }
}

/// The diff of two 300,000-row snapshots that differ in 3 tail rows.
fn tree_diff(run: &mut Run) {
    let old: Tree<Row> = (0..300_000).map(row).collect();
    let mut new = old.clone();
    for (at, n) in [(299_997, 1u64), (299_998, 2), (299_999, 3)] {
        new.set(at, row(5_000_000 + n));
    }
    let mut rows = 0;
    for _ in 0..300 {
        rows = run.sample(|| {
            let mut rows = 0;
            new.diff(&old, Row::same, |change| rows += change.new.len());
            rows
        });
    }
    run.note(
        "changed_rows",
        f64::from(u32::try_from(rows).unwrap_or(u32::MAX)),
    );
}

/// The diff of two 300,000-row snapshots that share no node, as after a
/// reset, a rebuild, or the first snapshot: the consumer is told to
/// rebuild at once instead of walking both trees.
fn tree_diff_unshared(run: &mut Run) {
    let old: Tree<Row> = (0..300_000).map(row).collect();
    let new: Tree<Row> = (0..300_000).map(|n| row(n + 1)).collect();
    let mut rows = 0;
    for _ in 0..30 {
        rows = run.sample(|| {
            let mut rows = 0;
            new.diff(&old, Row::same, |change| rows += change.new.len());
            rows
        });
    }
    run.note(
        "changed_rows",
        f64::from(u32::try_from(rows).unwrap_or(u32::MAX)),
    );
}

/// The machine every perf listing is of: one machine's full listing is
/// what a relist replaces.
fn machine() -> Arc<str> {
    "alpha".into()
}

fn directory_listing(sessions: usize) -> Vec<Summary> {
    let machine = machine();
    let mut listing = Firehose::new(Params {
        sessions,
        ..Params::default()
    })
    .summaries();
    for summary in &mut listing {
        summary.key.machine = Arc::clone(&machine);
        if let Some(parent) = &mut summary.parent {
            parent.machine = Arc::clone(&machine);
        }
    }
    listing
}

/// Changes `count` sessions of a listing, spread over it, and returns
/// their new summaries.
fn touch(listing: &mut [Summary], round: usize, count: usize) -> Vec<Summary> {
    let stride = listing.len() / count;
    (0..count)
        .map(|n| {
            let summary = &mut listing[(n * stride + round * 7) % listing.len()];
            summary.updated_ms += 1_000_000 + i64::try_from(round).unwrap_or(0);
            summary.status = if (n + round).is_multiple_of(5) {
                SessionStatus::Approval
            } else {
                SessionStatus::Running
            };
            summary.clone()
        })
        .collect()
}

/// A new listing of 50,000 sessions with 1% changed, to a published
/// snapshot.
fn directory_relist(run: &mut Run) {
    let mut listing = directory_listing(50_000);
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    let mut published = directory.snapshot();
    let mut regions = 0;
    for round in 0..40 {
        touch(&mut listing, round, 500);
        let next = run.sample(|| {
            directory.relist(&machine(), &listing);
            directory.snapshot()
        });
        regions = 0;
        next.rows
            .diff(&published.rows, Arc::ptr_eq, |_| regions += 1);
        published = next;
    }
    run.note(
        "changed_regions",
        f64::from(u32::try_from(regions).unwrap_or(u32::MAX)),
    );
}

/// Ten changes from a push stream applied to 50,000 sessions, and the
/// snapshot that publishes them.
fn directory_apply(run: &mut Run) {
    let mut listing = directory_listing(50_000);
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    let mut published = directory.snapshot();
    for round in 0..300 {
        let changes: Vec<SummaryChange> = touch(&mut listing, round, 10)
            .into_iter()
            .map(SummaryChange::Upsert)
            .collect();
        published = run.sample(|| {
            directory.apply(&changes);
            directory.snapshot()
        });
    }
    black_box(published);
}

fn directory_label_activity(run: &mut Run) {
    directory_labels(run, false);
}

fn directory_label_edit(run: &mut Run) {
    directory_labels(run, true);
}

/// One changed summary in a labeled catalogue: either activity only or an actual rename.
fn directory_labels(run: &mut Run, edit: bool) {
    use ev_protocol::session_labels::Label;

    let mut listing = directory_listing(30_000);
    for (i, summary) in listing.iter_mut().enumerate() {
        let labels = [i % 32, i % 32 + 32].map(|id| Label {
            id: format!("{id:032x}"),
            name: format!("Label {id}"),
        });
        let extra = summary.extra.get_or_insert_with(Arc::default);
        Arc::make_mut(extra).organization_labels = Some(Arc::from(labels));
    }
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    let mut published = directory.snapshot();
    assert_eq!(published.label_choices.len(), 64);
    for round in 0..300 {
        let mut updated = touch(&mut listing, round, 1).pop().expect("one change");
        // The producer can reconstruct the equal set in a separately allocated summary.
        let extra = Arc::make_mut(updated.extra.as_mut().expect("labeled summary"));
        let mut labels = extra
            .organization_labels
            .as_deref()
            .expect("labels")
            .to_vec();
        if edit {
            // Each edit becomes the displayed name, even when the ID repeats.
            // The earlier name starts with Label, and these decrease lexically.
            labels[0].name = format!("A {:04}", 300 - round);
        }
        extra.organization_labels = Some(Arc::from(labels));
        let changes = [SummaryChange::Upsert(updated)];
        let next = run.sample(|| {
            directory.apply(&changes);
            directory.snapshot()
        });
        if edit {
            assert_ne!(next.label_choices, published.label_choices);
        } else {
            assert!(Arc::ptr_eq(&next.label_choices, &published.label_choices));
        }
        published = next;
    }
    assert_eq!(published.label_choices.len(), 64);
    black_box(published);
}

/// `live.archives.tick_10k`: an open Archives library over 10,000
/// archived records while one live session ticks in the directory. Each
/// sample is the archive task's step for one directory generation: what
/// the runtime pays, off the UI thread, for a change that is not the
/// library's. The step builds and publishes nothing when no archived
/// record changed; what it costs to know that is the number.
fn archives_tick_10k(run: &mut Run) {
    let mut listing = directory_listing(10_000);
    for (at, summary) in listing.iter_mut().enumerate() {
        summary.status = SessionStatus::Closed;
        summary.parent = None;
        summary.updated_ms = 1_700_000_000_000 - i64::try_from(at).unwrap_or(0) * 60_000;
    }
    let mut live = listing[0].clone();
    live.key.id = "ticking".into();
    live.status = SessionStatus::Running;
    listing.push(live.clone());
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    let mut snap = directory.snapshot();
    let mut builder = crate::archives::Builder::default();
    let query: Arc<str> = "".into();
    let first = builder
        .step(
            &snap,
            snap.generation,
            &query,
            &crate::ArchiveSnap::default(),
        )
        .expect("the first list");
    let mut built = 0u32;
    for round in 0..300 {
        live.updated_ms += 1_000 + i64::from(round);
        directory.apply(&[SummaryChange::Upsert(live.clone())]);
        snap = directory.snapshot();
        let step = run.sample(|| builder.step(&snap, snap.generation, &query, &first));
        built += u32::from(step.is_some());
    }
    run.note("snapshots_built", f64::from(built));
    black_box((snap, first));
}

/// A new filter over 50,000 sessions, to the snapshot that publishes its
/// rows: a text query that keeps about one session in ten, a query that
/// keeps few, and a machine filter, in turn.
fn directory_filter_50k(run: &mut Run) {
    let listing = directory_listing(50_000);
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    let mut published = directory.snapshot();
    let filters = [
        Filter {
            query: "SESSION 1".into(),
            ..Filter::default()
        },
        Filter {
            query: "session 4 ab".into(),
            ..Filter::default()
        },
        Filter {
            machine: Some(machine()),
            ..Filter::default()
        },
        Filter::default(),
    ];
    for round in 0..40 {
        let filter = filters[round % filters.len()].clone();
        published = run.sample(|| {
            directory.set_filter(filter);
            directory.snapshot()
        });
    }
    black_box(published);
}

/// 200 removals of sessions that have children, in one batch of 50,000
/// sessions: the children become roots. The parents come back between
/// samples, which are not timed.
fn directory_remove_parents(run: &mut Run) {
    let listing = directory_listing(50_000);
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    let named: rustc_hash::FxHashSet<&crate::directory::SessionKey> =
        listing.iter().filter_map(|s| s.parent.as_ref()).collect();
    let parents: Vec<&Summary> = listing
        .iter()
        .filter(|s| named.contains(&s.key))
        .step_by(7)
        .take(200)
        .collect();
    assert_eq!(parents.len(), 200, "enough parents");
    let removals: Vec<SummaryChange> = parents
        .iter()
        .map(|s| SummaryChange::Remove(s.key.clone()))
        .collect();
    let restores: Vec<SummaryChange> = parents
        .iter()
        .map(|s| SummaryChange::Upsert((*s).clone()))
        .collect();
    let mut published = directory.snapshot();
    for _ in 0..20 {
        published = run.sample(|| {
            directory.apply(&removals);
            directory.snapshot()
        });
        directory.apply(&restores);
    }
    black_box(published);
}

/// One summary change among 50,000 sessions with the application's own
/// filter (`hide_closed` alone), to the snapshot that publishes it. It
/// must cost like an unfiltered change, not like a rebuild of the rows.
fn directory_hide_closed(run: &mut Run) {
    let mut listing = directory_listing(50_000);
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    directory.set_filter(Filter {
        hide_closed: true,
        ..Filter::default()
    });
    let mut published = directory.snapshot();
    for round in 0..300 {
        let changes: Vec<SummaryChange> = touch(&mut listing, round, 1)
            .into_iter()
            .map(SummaryChange::Upsert)
            .collect();
        published = run.sample(|| {
            directory.apply(&changes);
            directory.snapshot()
        });
    }
    run.note("shown", rows_shown(&published));
    black_box(published);
}

/// A session that has children closes and reopens under `hide_closed`
/// among 50,000: each sample is one of the two, with its snapshot. A
/// closed session takes its children out of the sidebar with it.
fn directory_close_reopen(run: &mut Run) {
    let listing = directory_listing(50_000);
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    directory.set_filter(Filter {
        hide_closed: true,
        ..Filter::default()
    });
    let named: rustc_hash::FxHashSet<&crate::directory::SessionKey> =
        listing.iter().filter_map(|s| s.parent.as_ref()).collect();
    let parents: Vec<&Summary> = listing
        .iter()
        .filter(|s| s.parent.is_none() && named.contains(&s.key))
        .step_by(11)
        .take(100)
        .collect();
    assert!(!parents.is_empty(), "parents to close");
    let mut published = directory.snapshot();
    for round in 0..200 {
        let open = (*parents[round / 2 % parents.len()]).clone();
        let mut change = open.clone();
        if round % 2 == 0 {
            change.status = SessionStatus::Closed;
        }
        let changes = [SummaryChange::Upsert(change)];
        published = run.sample(|| {
            directory.apply(&changes);
            directory.snapshot()
        });
    }
    run.note("shown", rows_shown(&published));
    black_box(published);
}

/// The sidebar's row count, as a note takes it.
fn rows_shown(snap: &crate::DirectorySnap) -> f64 {
    f64::from(u32::try_from(snap.shown.len()).unwrap_or(u32::MAX))
}

/// The top sessions that have children, every eleventh, `count` of them.
fn parents_of(listing: &[Summary], count: usize) -> Vec<Summary> {
    let named: rustc_hash::FxHashSet<&crate::directory::SessionKey> =
        listing.iter().filter_map(|s| s.parent.as_ref()).collect();
    let parents: Vec<Summary> = listing
        .iter()
        .filter(|s| s.parent.is_none() && named.contains(&s.key))
        .step_by(11)
        .take(count)
        .cloned()
        .collect();
    assert_eq!(parents.len(), count, "enough parents");
    parents
}

/// A child changes among 50,000: each sample is one change, with the
/// snapshot that publishes its parent's new [`crate::Descendants`]. It
/// must cost like any other change of a tree.
fn directory_child_update(run: &mut Run) {
    let mut listing = directory_listing(50_000);
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    directory.set_filter(Filter {
        hide_closed: true,
        ..Filter::default()
    });
    let parents: rustc_hash::FxHashSet<_> = parents_of(&listing, 100)
        .iter()
        .map(|s| s.key.clone())
        .collect();
    let under: Vec<usize> = listing
        .iter()
        .enumerate()
        .filter(|(_, s)| s.parent.as_ref().is_some_and(|p| parents.contains(p)))
        .map(|(at, _)| at)
        .collect();
    assert!(!under.is_empty(), "children of the parents");
    let mut published = directory.snapshot();
    for round in 0..300 {
        let child = &mut listing[under[round * 7 % under.len()]];
        child.updated_ms += 1_000_000;
        child.status = if round % 3 == 0 {
            SessionStatus::Approval
        } else {
            SessionStatus::Running
        };
        let changes = [SummaryChange::Upsert(child.clone())];
        published = run.sample(|| {
            directory.apply(&changes);
            directory.snapshot()
        });
    }
    run.note("shown", rows_shown(&published));
    black_box(published);
}

/// 64 sessions found by key among 50,000 with the application's filter:
/// each sample is 64 lookups spread over the listing (a child under a
/// parent among them), which say where the row is or what hides it.
fn directory_find(run: &mut Run) {
    let listing = directory_listing(50_000);
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    directory.set_filter(Filter {
        hide_closed: true,
        ..Filter::default()
    });
    let published = directory.snapshot();
    let keys: Vec<_> = listing.iter().map(|s| s.key.clone()).collect();
    let mut listed = 0;
    for round in 0..300 {
        listed = run.sample(|| {
            let mut listed = 0;
            for n in 0..64 {
                let key = &keys[(round * 64 + n) * 7919 % keys.len()];
                listed += usize::from(published.find(key).is_some_and(|f| f.shown.is_some()));
            }
            black_box(listed)
        });
    }
    run.note(
        "listed of 64",
        f64::from(u32::try_from(listed).unwrap_or(0)),
    );
}

/// The sidebar opens a session while a search is waiting to publish.
/// Each lookup must check whether a descendant keeps the parent visible.
fn directory_reveal(run: &mut Run) {
    let mut directory = Directory::new();
    directory.relist(&machine(), &directory_listing(50_000));
    let published = directory.snapshot();
    let pending = Filter {
        query: "unmatched-search".into(),
        hide_closed: true,
        ..Filter::default()
    };
    let roots: Vec<_> = published
        .rows
        .iter()
        .filter(|s| s.depth == 0 && s.status != SessionStatus::Closed && !s.is_assistant())
        .collect();
    for n in 0..300 {
        let key = &roots[n * 7919 % roots.len()].key;
        let hidden = run.sample(|| published.hiding_for(key, &pending));
        assert!(hidden.expect("listed session").query);
    }
}

/// 100 updates spread over 50,000 sessions while a parent cycle is
/// present, in one batch.
fn directory_cycle(run: &mut Run) {
    let mut listing = directory_listing(50_000);
    // sessions 10 and 20 name each other as parent.
    let (a, b) = (listing[10].key.clone(), listing[20].key.clone());
    listing[10].parent = Some(b);
    listing[20].parent = Some(a);
    let mut directory = Directory::new();
    directory.relist(&machine(), &listing);
    let mut published = directory.snapshot();
    for round in 0..100 {
        let mut changes: Vec<SummaryChange> = touch(&mut listing, round, 99)
            .into_iter()
            .map(SummaryChange::Upsert)
            .collect();
        // and one member of the cycle itself.
        listing[10].updated_ms += 1_000;
        changes.push(SummaryChange::Upsert(listing[10].clone()));
        published = run.sample(|| {
            directory.apply(&changes);
            directory.snapshot()
        });
    }
    black_box(published);
}
