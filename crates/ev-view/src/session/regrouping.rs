//! Keeps what the reader opened or is looking at in place as calls regroup.

use ev_protocol::{Entry, Item};

use super::Key;
use super::rows::{Folds, Row, Step, ToolCache, find_run};

/// a call keeps its scroll anchor when adaptive grouping changes its indentation.
pub(super) fn same_call(left: Row, right: Row) -> bool {
    match (left, right) {
        (Row::Item(e, i), Row::Nested(f, j)) | (Row::Nested(e, i), Row::Item(f, j)) => {
            (e, i) == (f, j)
        }
        (Row::Child(call, Step::Item(e, i)), Row::Child(other, Step::Nested(f, j)))
        | (Row::Child(call, Step::Nested(e, i)), Row::Child(other, Step::Item(f, j))) => {
            call == other && (e, i) == (f, j)
        }
        (Row::Diff(a), Row::Diff(b)) => (a.entry, a.item, a.line) == (b.entry, b.item, b.line),
        (Row::Test(a), Row::Test(b)) => {
            (a.entry, a.item, a.file, a.case) == (b.entry, b.item, b.file, b.case)
        }
        _ => false,
    }
}

/// The call whose row or output the reader is inspecting.
pub(super) fn inspected_call(row: Row) -> Option<Key> {
    match row {
        Row::Item(e, i) | Row::Nested(e, i) => Some(Key::top(e, i)),
        Row::Child(call, Step::Item(e, i) | Step::Nested(e, i)) => Some(Key::child(call, e, i)),
        Row::Diff(row) => Some(Key::top(row.entry, row.item)),
        Row::Test(row) => Some(row.key()),
        _ => None,
    }
}

/// newly formed runs must not swallow something the reader was inspecting.
pub(super) fn protect_regrouping(
    transcript: &ev_protocol::Transcript,
    children: &std::collections::HashMap<(usize, usize), crate::subagent::Child>,
    views: &ToolCache,
    folds: &mut Folds,
    visible: Option<Row>,
    from: usize,
    originals: bool,
) {
    use std::collections::{BTreeMap, BTreeSet};

    let visible = visible.and_then(inspected_call).filter(|key| {
        let source = key.call.map_or(Some(transcript), |call| {
            children.get(&call).map(|c| &c.transcript)
        });
        key.row_entry() >= from
            && matches!(source.and_then(|t| t.entries.get(key.entry)),
            Some(Entry::Turn(turn)) if matches!(turn.items.get(key.item), Some(Item::Tool(_))))
    });
    // ordinary status updates need no protection maps.
    if visible.is_none()
        && !folds.calls.iter().any(|key| key.row_entry() >= from)
        && !folds.runs.iter().any(|key| key.row_entry() >= from)
    {
        return;
    }
    if !views.grouping_changed(transcript, children, folds, visible, from, originals) {
        return;
    }
    #[cfg(test)]
    views
        .protection_passes
        .set(views.protection_passes.get() + 1);
    let mut protected: BTreeMap<_, BTreeSet<usize>> = BTreeMap::new();
    for key in folds.calls.iter().copied().chain(visible) {
        if key.row_entry() >= from {
            protected
                .entry((key.call, key.entry))
                .or_default()
                .insert(key.item);
        }
    }
    for ((call, entry), items) in protected {
        let source = match call {
            Some(call) => children.get(&call).map(|child| &child.transcript),
            None => Some(transcript),
        };
        let Some(Entry::Turn(turn)) = source.and_then(|t| t.entries.get(entry)) else {
            continue;
        };
        // visit each affected turn once, including turns inside child sessions.
        let opened = std::cell::RefCell::new(Vec::new());
        let collapsed: Vec<_> = super::rows::activity_ranges(turn)
            .into_iter()
            .filter(|(item, _)| {
                let key = Key {
                    call,
                    entry,
                    item: *item,
                };
                folds.activities.contains(&key)
                    && super::rows::activity_group(
                        turn,
                        super::rows::RunContext {
                            transcript: source.expect("source turn"),
                            folds,
                            key,
                            originals,
                        },
                        Some(views),
                    )
            })
            .collect();
        find_run(
            super::rows::RunContext {
                transcript: source.expect("source turn"),
                folds,
                key: Key {
                    call,
                    entry,
                    item: 0,
                },
                originals,
            },
            turn,
            |(start, end)| {
                if collapsed
                    .iter()
                    .any(|(first, last)| *first <= start && start < *last)
                {
                    return false;
                }
                if items.range(start..end).next().is_some() {
                    opened.borrow_mut().push(Key {
                        call,
                        entry,
                        item: start,
                    });
                }
                false
            },
        );
        folds.runs.extend(opened.into_inner());
    }
}
