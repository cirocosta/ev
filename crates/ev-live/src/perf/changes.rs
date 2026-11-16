//! Changes: the first walk a watch makes of a long session's edits, a
//! publish while they are watched, and the list of a session that
//! changed 2,000 files, built on the runtime when an edit arrives.

use std::sync::Arc;
use std::time::Duration;

use ev_gauge::Run;

use crate::changes::{Edit, Edits, Source, SourceEdits, build};
use crate::directory::SessionKey;
use crate::firehose::journal::Journal;
use crate::session::Folder;
use crate::source::Signal;
use crate::tree::Tree;

/// A session of `events` events that edits files as a real one does
/// (the firehose's rich journal), folded.
fn history(events: u64, id: &str) -> (Folder, Journal) {
    let mut journal = Journal::new(7, id, "/work").rich(true);
    let mut folder = Folder::new(id.into());
    folder.apply(vec![Signal::Connected]);
    let mut batch = Vec::with_capacity(1100);
    while journal.seq() < events {
        journal.step(&mut batch, false);
        if batch.len() >= 1024 {
            folder.apply(std::mem::take(&mut batch));
        }
    }
    folder.apply(batch);
    drop(folder.snapshot(Duration::ZERO));
    (folder, journal)
}

/// The one-time walk a first watch makes on a session of 100,000
/// events: the snapshot that holds every edit.
pub(super) fn watch_100k(run: &mut Run) {
    let (mut folder, _journal) = history(100_000, "edits");
    let mut edits = 0;
    for _ in 0..10 {
        folder.watch_edits(false);
        folder.snapshot(Duration::ZERO);
        let snap = run.sample(|| {
            folder.watch_edits(true);
            folder.snapshot(Duration::ZERO)
        });
        edits = snap.edits.list.len();
    }
    run.note("edits", f64::from(u32::try_from(edits).unwrap_or(u32::MAX)));
}

/// One more batch folded into a watched session of 100,000 events, with
/// the snapshot that publishes it: the walk covers what the batch
/// touched, not the session.
pub(super) fn publish_watched_100k(run: &mut Run) {
    let (mut folder, mut journal) = history(100_000, "publish-edits");
    folder.watch_edits(true);
    let batches: Vec<Vec<Signal>> = (0..300)
        .map(|_| {
            let mut batch = Vec::with_capacity(8);
            journal.step(&mut batch, false);
            batch
        })
        .collect();
    let mut last = folder.snapshot(Duration::ZERO).edits;
    let mut changed = 0.0;
    for batch in batches {
        let edits = run.sample(|| {
            folder.apply(batch);
            folder.snapshot(Duration::ZERO).edits
        });
        if !Arc::ptr_eq(&edits, &last) {
            changed += 1.0;
        }
        last = edits;
    }
    run.note("changed", changed);
}

/// The list of a session and one subagent that changed 2,000 files in
/// 40 directories, two edits each: what the watch builds when one of
/// them edits again.
pub(super) fn build_2000(run: &mut Run) {
    let edits = |source: u32| {
        let mut list = Tree::new();
        for n in 0..2000u32 {
            list.push(Edit {
                path: format!("/work/src/dir{}/file{n}.rs", n % 40).into(),
                added: u64::from(n % 17),
                removed: u64::from(n % 5),
                human: false,
                entry: n,
                item: Some(source),
                row: None,
            });
        }
        Edits {
            watched: true,
            revision: 1,
            list,
            children: Arc::from([]),
        }
    };
    let (own, child) = (edits(0), edits(1));
    let source = |id: &str| Source {
        key: SessionKey::new("m", id),
        label: id.into(),
        cwd: "/work".into(),
        call: None,
        revision: 1,
    };
    let mut rows = 0;
    for _ in 0..30 {
        let snap = run.sample(|| {
            build(
                vec![
                    SourceEdits {
                        source: source("own"),
                        edits: &own,
                    },
                    SourceEdits {
                        source: source("child"),
                        edits: &child,
                    },
                ],
                true,
            )
        });
        rows = snap.rows.len();
    }
    run.note("rows", f64::from(u32::try_from(rows).unwrap_or(u32::MAX)));
}
