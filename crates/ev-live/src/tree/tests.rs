use std::cell::Cell;
use std::ops::Range;

use super::*;

thread_local! {
    /// How many repacks this thread's trees made.
    pub(super) static REPACKS: Cell<usize> = const { Cell::new(0) };
}

/// xorshift64*: a seeded source, so a failure replays.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n.max(1) as u64).expect("small")
    }
}

/// Checks invariant 1: one depth, no empty node, counts add up.
fn check_node(node: &Node<u64>, height: u8) -> usize {
    assert_eq!(node.height(), height, "all leaves at one depth");
    match node {
        Node::Leaf(items) => {
            assert!(!items.is_empty() && items.len() <= MAX, "leaf size");
            items.len()
        }
        Node::Branch(b) => {
            assert!(!b.kids.is_empty() && b.kids.len() <= MAX, "branch size");
            let mut sum = 0;
            for kid in &b.kids {
                let len = check_node(&kid.node, height - 1);
                assert_eq!(len, kid.len, "kid count");
                sum += len;
            }
            assert_eq!(sum, b.len, "branch count");
            sum
        }
    }
}

fn check_structure(tree: &Tree<u64>) {
    match &tree.root {
        None => assert_eq!(tree.len(), 0),
        Some(root) => assert_eq!(check_node(root, root.height()), tree.len()),
    }
    assert!(tree.depth() <= depth_bound(tree.len()), "depth bound");
}

fn same_items(tree: &Tree<u64>, model: &[u64]) {
    assert_eq!(tree.len(), model.len());
    assert!(tree.iter().eq(model.iter()), "iteration order");
}

/// Applies `changes` to `old` taking new items from `new`.
fn apply(old: &[u64], new: &Tree<u64>, changes: &[Change]) -> Vec<u64> {
    let mut out = Vec::new();
    let mut at = 0;
    for change in changes {
        assert!(
            change.old.start >= at,
            "ascending, non-overlapping {changes:?}"
        );
        assert!(
            !(change.old.is_empty() && change.new.is_empty()),
            "empty change"
        );
        out.extend_from_slice(&old[at..change.old.start]);
        assert_eq!(
            out.len(),
            change.new.start,
            "new range starts where it should"
        );
        out.extend(new.range(change.new.clone()).copied());
        assert_eq!(out.len(), change.new.end);
        at = change.old.end;
    }
    out.extend_from_slice(&old[at..]);
    out
}

fn diffed(new: &Tree<u64>, old: &Tree<u64>) -> Vec<Change> {
    let mut changes = Vec::new();
    new.diff(old, |a, b| a == b, |c| changes.push(c));
    changes
}

#[test]
fn small_edits_match_a_vec() {
    let mut tree = Tree::new();
    let mut model = Vec::new();
    for i in 0..100u64 {
        tree.push(i);
        model.push(i);
    }
    tree.set(3, 1000);
    model[3] = 1000;
    tree.splice(10..20, [7, 8, 9]);
    model.splice(10..20, [7, 8, 9]);
    tree.splice(0..0, [5, 5]);
    model.splice(0..0, [5, 5]);
    tree.splice(tree.len()..tree.len(), [6]);
    model.splice(model.len()..model.len(), [6]);
    tree.truncate(50);
    model.truncate(50);
    same_items(&tree, &model);
    check_structure(&tree);
    assert_eq!(tree.get(2), model.get(2));
    assert_eq!(tree.get(50), None);
    assert!(tree.range(5..9).eq(model[5..9].iter()));
    assert!(tree.range(40..500).eq(model[40..].iter()), "range clamps");
    tree.truncate(0);
    assert!(tree.is_empty() && tree.depth() == 0);
}

#[test]
fn push_keeps_the_tree_packed() {
    let mut tree = Tree::new();
    for i in 0..100_000u64 {
        tree.push(i);
    }
    check_structure(&tree);
    // 32^3 < 100_000 <= 32^4: four levels, the packed minimum.
    assert_eq!(tree.depth(), 4);
    assert_eq!(tree.get(99_999), Some(&99_999));
}

/// A tree built apart from the same items has another epoch, and the
/// diff to it is the whole tree in one change.
fn across_epochs(tree: &Tree<u64>, model: &[u64], op: usize) {
    let rebuilt: Tree<u64> = model.iter().copied().collect();
    assert_ne!(rebuilt.epoch(), tree.epoch());
    let changes = diffed(&rebuilt, tree);
    assert_eq!(
        apply(
            &tree.iter().copied().collect::<Vec<_>>(),
            &rebuilt,
            &changes
        ),
        model,
        "epoch diff at op {op}"
    );
    if !model.is_empty() {
        assert_eq!(changes.len(), 1, "one change across epochs at op {op}");
    }
}

#[test]
fn model_test_100k_random_operations() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut tree: Tree<u64> = Tree::new();
    let mut model: Vec<u64> = Vec::new();
    let mut next = 0u64;
    let mut fresh = |n: usize| -> Vec<u64> {
        (0..n)
            .map(|_| {
                next += 1;
                next
            })
            .collect()
    };
    let mut near = (tree.clone(), model.clone());
    let mut far = near.clone();
    let mut max_len = 0;
    for op in 0..100_000usize {
        let len = model.len();
        match rng.below(100) {
            0..=59 => {
                let item = fresh(1)[0];
                tree.push(item);
                model.push(item);
            }
            60..=66 if len > 0 => {
                let item = fresh(1)[0];
                tree.set(len - 1, item);
                model[len - 1] = item;
            }
            67..=72 if len > 0 => {
                let (at, item) = (rng.below(len), fresh(1)[0]);
                tree.set(at, item);
                model[at] = item;
            }
            73..=84 => {
                let start = rng.below(len + 1);
                let end = (start + rng.below(41)).min(len);
                let items = fresh(rng.below(41));
                tree.splice(start..end, items.clone());
                model.splice(start..end, items);
            }
            85..=94 => {
                let start = rng.below(len + 1);
                let end = (start + rng.below(12)).min(len);
                tree.splice(start..end, []);
                model.splice(start..end, []);
            }
            95..=97 if rng.below(500) == 0 => {
                let keep = len - rng.below(len / 4 + 1);
                tree.truncate(keep);
                model.truncate(keep);
            }
            98 if rng.below(10) == 0 => {
                let start = rng.below(len + 1);
                let items = fresh(100 + rng.below(2000));
                tree.splice(start..start, items.clone());
                model.splice(start..start, items);
            }
            99 if rng.below(1500) == 0 => {
                // a deep cut: the tree must not stay tall for few items.
                let keep = rng.below(len + 1) / 8;
                tree.truncate(keep);
                model.truncate(keep);
            }
            _ => {}
        }
        max_len = max_len.max(model.len());
        assert_eq!(tree.len(), model.len());
        assert_eq!(tree.get(model.len() / 2), model.get(model.len() / 2));
        if op % 500 == 0 {
            same_items(&tree, &model);
            check_structure(&tree);
        }
        assert!(tree.depth() <= depth_bound(tree.len()), "depth at op {op}");
        if op % 97 == 0 {
            let changes = diffed(&tree, &near.0);
            assert_eq!(
                apply(&near.1, &tree, &changes),
                model,
                "near diff at op {op}"
            );
            near = (tree.clone(), model.clone());
        }
        assert_eq!(
            tree.epoch(),
            near.0.epoch(),
            "edits and repacks keep the build"
        );
        if op % 2503 == 0 {
            across_epochs(&tree, &model, op);
            let changes = diffed(&tree, &far.0);
            assert_eq!(apply(&far.1, &tree, &changes), model, "far diff at op {op}");
            far = (tree.clone(), model.clone());
        }
    }
    same_items(&tree, &model);
    check_structure(&tree);
    assert!(
        max_len > 20_000,
        "the run grew past a few levels: {max_len}"
    );
}

#[test]
fn diff_of_unrelated_shapes_is_still_correct() {
    let mut rng = Rng(7);
    for round in 0..200usize {
        let a: Vec<u64> = (0..rng.below(3000) as u64).collect();
        let mut b: Vec<u64> = a.clone();
        for _ in 0..rng.below(6) {
            let start = rng.below(b.len() + 1);
            let end = (start + rng.below(70)).min(b.len());
            let items: Vec<u64> = (0..rng.below(70) as u64)
                .map(|i| 1_000_000 + i + round as u64 * 100)
                .collect();
            b.splice(start..end, items);
        }
        // `b` is built by one bulk load, so no node is shared with `a`.
        let (old, new): (Tree<u64>, Tree<u64>) =
            (a.iter().copied().collect(), b.iter().copied().collect());
        let changes = diffed(&new, &old);
        assert_eq!(apply(&a, &new, &changes), b, "round {round}");
    }
}

fn differing(a: &Arc<Node<u64>>, b: &Arc<Node<u64>>) -> usize {
    if Arc::ptr_eq(a, b) {
        return 0;
    }
    1 + match (&**a, &**b) {
        (Node::Branch(x), Node::Branch(y)) => {
            // a push can add a kid at the end of a branch.
            x.kids.len().abs_diff(y.kids.len())
                + x.kids
                    .iter()
                    .zip(&y.kids)
                    .map(|(p, q)| differing(&p.node, &q.node))
                    .sum::<usize>()
        }
        _ => 0,
    }
}

#[test]
fn an_edit_copies_only_the_path() {
    let old: Tree<u64> = (0..100_000).collect();
    let mut new = old.clone();
    new.set(54_321, 0);
    let (Some(a), Some(b)) = (&old.root, &new.root) else {
        panic!("roots");
    };
    assert!(differing(a, b) <= old.depth(), "one node per level differs");
    assert_eq!(old.get(54_321), Some(&54_321), "the snapshot is untouched");

    let mut pushed = old.clone();
    pushed.push(1);
    let (Some(a), Some(b)) = (&old.root, &pushed.root) else {
        panic!("roots");
    };
    assert!(differing(a, b) <= old.depth() + 1);
}

#[test]
fn a_uniquely_owned_path_is_mutated_in_place() {
    let mut tree: Tree<u64> = (0..5000).collect();
    let before = Arc::as_ptr(tree.root.as_ref().expect("root"));
    tree.set(10, 1);
    tree.push(2);
    assert_eq!(before, Arc::as_ptr(tree.root.as_ref().expect("root")));
    let snapshot = tree.clone();
    tree.set(10, 3);
    assert_ne!(before, Arc::as_ptr(tree.root.as_ref().expect("root")));
    assert_eq!(snapshot.get(10), Some(&1));
}

#[test]
fn diff_of_one_change_in_100k_is_small() {
    let old: Tree<u64> = (0..100_000).collect();
    let mut compared_total = 0;
    for at in [0, 31, 32, 54_321, 99_999] {
        let mut new = old.clone();
        new.set(at, u64::MAX);
        let mut changes = Vec::new();
        let stats = new.diff_stats(&old, |a, b| a == b, |c| changes.push(c));
        assert_eq!(
            changes,
            [Change {
                old: at..at + 1,
                new: at..at + 1
            }]
        );
        assert!(
            stats.visited <= 4 * 2 * MAX,
            "visited {} nodes",
            stats.visited
        );
        assert!(
            stats.compared <= 2 * MAX,
            "compared {} items",
            stats.compared
        );
        compared_total += stats.compared;
    }
    assert!(compared_total > 0);

    let mut new = old.clone();
    new.push(7);
    let mut changes = Vec::new();
    let stats = new.diff_stats(&old, |a, b| a == b, |c| changes.push(c));
    assert_eq!(
        changes,
        [Change {
            old: 100_000..100_000,
            new: 100_000..100_001
        }]
    );
    assert!(stats.compared <= 2 * MAX && stats.visited <= 4 * 2 * MAX);
}

#[test]
fn diff_merges_adjacent_changes_and_keeps_separate_ones() {
    let old: Tree<u64> = (0..1000).collect();
    let mut new = old.clone();
    new.set(500, 0);
    new.set(501, 0);
    new.set(900, 0);
    let ranges: Vec<Range<usize>> = diffed(&new, &old).into_iter().map(|c| c.new).collect();
    assert_eq!(ranges, [500..502, 900..901]);
}

#[test]
fn diff_after_an_insert_reports_only_the_insert() {
    let old: Tree<u64> = (0..5000).collect();
    let mut new = old.clone();
    new.splice(2500..2500, [9_999_999]);
    let changes = diffed(&new, &old);
    assert_eq!(
        changes,
        [Change {
            old: 2500..2500,
            new: 2500..2501
        }]
    );
    let mut gone = old.clone();
    gone.splice(10..13, []);
    assert_eq!(
        diffed(&gone, &old),
        [Change {
            old: 10..13,
            new: 10..10
        }]
    );
}

#[test]
fn dense_scattered_changes_diff_exactly() {
    let mut rng = Rng(99);
    let model: Vec<u64> = (0..100_000).collect();
    let old: Tree<u64> = model.iter().copied().collect();
    let mut new = old.clone();
    let mut want = model.clone();
    for _ in 0..3000 {
        let at = rng.below(model.len());
        new.set(at, u64::MAX - at as u64);
        want[at] = u64::MAX - at as u64;
    }
    let changes = diffed(&new, &old);
    assert_eq!(apply(&model, &new, &changes), want);
    let rows: usize = changes.iter().map(|c| c.new.len()).sum();
    assert!(rows <= 3000, "only changed rows are reported: {rows}");
}

#[test]
fn epochs_name_builds_not_edits() {
    let a: Tree<u64> = (0..1000).collect();
    let b: Tree<u64> = (0..1000).collect();
    assert_ne!(a.epoch(), b.epoch(), "each build has its own");
    assert_ne!(Tree::<u64>::new().epoch(), Tree::<u64>::new().epoch());
    let mut c = a.clone();
    assert_eq!(c.epoch(), a.epoch(), "a clone is the same build");
    c.set(5, 0);
    c.push(1);
    c.splice(10..300, [1, 2, 3]);
    c.truncate(100);
    assert_eq!(c.epoch(), a.epoch(), "edits keep it");
}

#[test]
fn diff_between_epochs_is_one_change_found_at_once() {
    let old: Tree<u64> = (0..300_000).collect();
    let new: Tree<u64> = (0..300_000).collect();
    let mut changes = Vec::new();
    let stats = new.diff_stats(&old, |a, b| a == b, |c| changes.push(c));
    assert_eq!(
        changes,
        [Change {
            old: 0..300_000,
            new: 0..300_000
        }]
    );
    assert_eq!((stats.visited, stats.compared), (0, 0), "O(1)");
    // a different length, and an empty side.
    let short: Tree<u64> = (0..10).collect();
    assert_eq!(
        diffed(&short, &old),
        [Change {
            old: 0..300_000,
            new: 0..10
        }]
    );
    assert_eq!(
        diffed(&old, &Tree::new()),
        [Change {
            old: 0..0,
            new: 0..300_000
        }]
    );
    assert_eq!(diffed(&Tree::<u64>::new(), &Tree::new()), []);
    // the same build is diffed as before.
    let mut edited = old.clone();
    edited.set(7, u64::MAX);
    assert_eq!(diffed(&edited, &old).len(), 1);
    assert_eq!(diffed(&edited, &old)[0].new, 7..8);
}

#[test]
fn a_repack_keeps_the_epoch_and_shares_its_leaves() {
    let mut tree: Tree<u64> = (0..40_000).collect();
    let epoch = tree.epoch();
    let repacks = REPACKS.with(Cell::get);
    let mut repacked_at = None;
    // delete the middle in steps: the leaves left are sparse and far
    // apart, so the branches above them must be built again.
    while tree.len() > 2 {
        let before = tree.clone();
        let before_repacks = REPACKS.with(Cell::get);
        let cut = (tree.len() - 2).min(5000);
        tree.splice(1..1 + cut, []);
        assert_eq!(tree.epoch(), epoch, "no step starts a new build");
        check_structure(&tree);
        assert!(tree.depth() <= depth_bound(tree.len()));
        let mut changes = Vec::new();
        let stats = tree.diff_stats(&before, |a, b| a == b, |c| changes.push(c));
        let model: Vec<u64> = before.iter().copied().collect();
        assert_eq!(
            apply(&model, &tree, &changes),
            tree.iter().copied().collect::<Vec<_>>()
        );
        if REPACKS.with(Cell::get) > before_repacks {
            repacked_at = Some(tree.len());
            // the walk after a repack is small: the leaves are shared.
            assert!(
                stats.visited <= 8 * MAX
                    && changes.iter().map(|c| c.new.len()).sum::<usize>() <= 2 * MAX,
                "visited {} nodes, changes {changes:?}",
                stats.visited
            );
        }
    }
    assert!(
        REPACKS.with(Cell::get) > repacks,
        "the scenario repacked at least once"
    );
    assert!(repacked_at.is_some());
}

/// One random edit of `tree`, in a few regions near the ends and the
/// middle so that edits touch, merge, and miss each other.
fn random_edit(tree: &mut Tree<u64>, rng: &mut Rng, fresh: &mut u64) {
    let len = tree.len();
    let mut next = |n: usize| -> Vec<u64> {
        (0..n)
            .map(|_| {
                *fresh += 1;
                *fresh
            })
            .collect()
    };
    match rng.below(5) {
        0 if len > 0 => {
            let at = rng.below(len);
            tree.set(at, next(1)[0]);
        }
        1 => tree.push(next(1)[0]),
        2 => {
            let start = rng.below(len + 1);
            let end = (start + rng.below(6)).min(len);
            tree.splice(start..end, next(rng.below(6)));
        }
        3 => tree.truncate(len - rng.below(len.min(4) + 1)),
        _ => {
            let start = rng.below(len + 1);
            tree.splice(start..start, next(rng.below(4)));
        }
    }
}

#[test]
fn recorded_changes_reproduce_the_tree() {
    let mut rng = Rng(0x00c0_ffee);
    let mut fresh = 1_000_000;
    for round in 0..400 {
        let mut tree: Tree<u64> = (0..rng.below(300) as u64).collect();
        let mut out = Vec::new();
        assert!(
            !tree.take_changes(&mut out),
            "the first take starts a record"
        );
        for _ in 0..8 {
            let model: Vec<u64> = tree.iter().copied().collect();
            let edits = 1 + rng.below(12);
            for _ in 0..edits {
                random_edit(&mut tree, &mut rng, &mut fresh);
            }
            let good = tree.take_changes(&mut out);
            assert!(good, "round {round}: few edits fit the record");
            assert_eq!(
                apply(&model, &tree, &out),
                tree.iter().copied().collect::<Vec<_>>(),
                "round {round}: {out:?}"
            );
        }
    }
}

#[test]
fn a_record_of_many_regions_is_dropped_and_a_scratch_tree_has_none() {
    let mut tree: Tree<u64> = (0..2000).collect();
    let mut out = Vec::new();
    assert!(!tree.take_changes(&mut out));
    // every tenth item: more regions than the record keeps.
    for at in (0..2000).step_by(7) {
        tree.set(at, 9_000_000 + at as u64);
    }
    assert!(!tree.take_changes(&mut out), "overflowed");
    assert_eq!(out.len(), 0);
    // recording went on and is good again.
    tree.set(5, 1);
    assert!(tree.take_changes(&mut out));
    assert_eq!(
        out,
        [Change {
            old: 5..6,
            new: 5..6
        }]
    );
    // clones and rebuilt trees carry no record.
    let mut clone = tree.clone();
    assert!(!clone.take_changes(&mut out));
    let mut rebuilt: Tree<u64> = tree.iter().copied().collect();
    assert!(!rebuilt.take_changes(&mut out));
}

#[test]
fn edits_that_cancel_leave_no_region_and_touching_regions_merge() {
    let mut tree: Tree<u64> = (0..100).collect();
    let mut out = Vec::new();
    tree.take_changes(&mut out);
    tree.splice(10..10, [1, 2, 3]);
    tree.splice(10..13, std::iter::empty());
    assert!(tree.take_changes(&mut out));
    assert!(out.is_empty(), "{out:?}");
    tree.set(20, 0);
    tree.set(21, 0);
    tree.set(23, 0);
    assert!(tree.take_changes(&mut out));
    assert_eq!(
        out,
        [
            Change {
                old: 20..22,
                new: 20..22
            },
            Change {
                old: 23..24,
                new: 23..24
            }
        ]
    );
}

#[test]
fn partition_point_finds_the_boundary_in_any_shape() {
    let mut rng = Rng(0x5eed);
    for len in [0usize, 1, 31, 32, 33, 1000, 40_000] {
        let mut model: Vec<u64> = (0..len as u64).map(|n| n * 4).collect();
        let mut tree: Tree<u64> = model.iter().copied().collect();
        // edits that keep the order and leave sparse leaves, which the
        // search must read.
        for _ in 0..50.min(len) {
            let at = rng.below(model.len());
            model.remove(at);
            tree.splice(at..at + 1, std::iter::empty());
            let value = (rng.next() % (len as u64 * 4 + 1)) | 1;
            let at = model.partition_point(|x| *x < value);
            model.insert(at, value);
            tree.splice(at..at, [value]);
        }
        same_items(&tree, &model);
        for _ in 0..200 {
            let probe = rng.next() % (len as u64 * 4 + 8);
            assert_eq!(
                tree.partition_point(|x| *x < probe),
                model.partition_point(|x| *x < probe),
                "{len} {probe}"
            );
        }
    }
}

#[test]
fn an_edit_inside_one_leaf_changes_only_that_leaf() {
    let before: Tree<u64> = (0..1000).collect();
    let mut tree = before.clone();
    // one item out of a full leaf, one item into it.
    tree.splice(40..41, std::iter::empty());
    tree.splice(40..40, [7777]);
    check_structure(&tree);
    let mut model: Vec<u64> = (0..1000).collect();
    model.remove(40);
    model.insert(40, 7777);
    same_items(&tree, &model);
    assert_eq!(differing_leaves(&tree, &before), 1);
}

/// How many leaves of `a` are not shared with `b`, as a count of
/// regions `diff` reports.
fn differing_leaves(a: &Tree<u64>, b: &Tree<u64>) -> usize {
    let mut regions = 0;
    a.diff(b, |x, y| x == y, |_| regions += 1);
    regions
}

#[test]
fn leaf_prefix_ends_at_index_and_starts_at_actual_leaf_boundary() {
    // Walk leaves in order, independent of the counts used by `locate`.
    fn visit(node: &Node<usize>, tree: &Tree<usize>, index: &mut usize) {
        match node {
            Node::Leaf(items) => {
                for end in 0..items.len() {
                    assert_eq!(tree.leaf_prefix(*index), Some(&items[..=end]));
                    *index += 1;
                }
            }
            Node::Branch(b) => {
                for kid in &b.kids {
                    visit(&kid.node, tree, index);
                }
            }
        }
    }

    for len in [0, 1, MAX, MAX + 1, MAX * MAX + 1] {
        let mut tree: Tree<usize> = (0..len).collect();
        if len > MAX {
            // Leave a short interior leaf so boundaries aren't multiples of MAX.
            tree.splice(1..MAX - 1, [len]);
        }
        let mut index = 0;
        if let Some(root) = &tree.root {
            visit(root, &tree, &mut index);
        }
        assert_eq!(index, tree.len());
        assert_eq!(tree.leaf_prefix(index), None);
        assert_eq!(tree.leaf_prefix(usize::MAX), None);
    }
}

#[test]
fn borrowed_neighbors_follow_the_sequence_across_sparse_leaves() {
    fn check(tree: &Tree<u64>, model: &[u64]) {
        assert_eq!(tree.len(), model.len());
        for (i, value) in model.iter().enumerate() {
            let (row, next) = tree.get_with_next(i).expect("in bounds");
            assert_eq!(row, value);
            assert_eq!(next, model.get(i + 1));
            assert!(std::ptr::eq(row, tree.get(i).unwrap()));
            assert_eq!(
                next.map(std::ptr::from_ref),
                tree.get(i + 1).map(std::ptr::from_ref)
            );
        }
        for i in [model.len(), model.len() + 1, usize::MAX] {
            assert!(tree.get_with_next(i).is_none());
        }
    }
    let mut tree = Tree::new();
    let mut model = Vec::new();
    check(&tree, &model);
    for i in 0..2049 {
        model.push(i);
        tree.push(i);
        if [0, 31, 32, 2048].contains(&i) {
            check(&tree, &model);
        }
    }
    assert!(tree.depth() >= 3);
    let snapshot = tree.clone();
    // Leave just one item in a middle leaf, then splice across branches.
    for (range, replacement) in [(33..64, vec![]), (993..1070, vec![8091, 7120, 6059])] {
        tree.splice(range.clone(), replacement.iter().copied());
        model.splice(range, replacement);
        check(&tree, &model);
    }
    check(&snapshot, &(0..2049).collect::<Vec<_>>());
}
