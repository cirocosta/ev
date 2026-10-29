use crate::{Bounds, ScaledPixels};
use std::{cmp, marker::PhantomData, mem};

/// A unit the tree keeps bounds in: plain floats underneath.
pub(crate) trait TreeUnit:
    Copy + std::ops::Add<Output = Self> + std::fmt::Debug + Default + PartialEq
{
    fn value(self) -> f32;
}

impl TreeUnit for f32 {
    #[inline]
    fn value(self) -> f32 {
        self
    }
}

impl TreeUnit for ScaledPixels {
    #[inline]
    fn value(self) -> f32 {
        self.0
    }
}

const NONE: u32 = u32::MAX;
const MAX_UNBALANCED_DEPTH: usize = 64;
// at most 2^31 leaves need 31 median-tree edges below this cut.
const LOCAL_REBUILD_DEPTH: usize = MAX_UNBALANCED_DEPTH / 2;
const UNKNOWN_HEIGHT: u8 = u8::MAX;

/// Hands out draw orders: each bounds inserted gets one above the highest
/// order among the bounds it intersects, so primitives that do not
/// overlap share orders and batch together.
///
/// A bounding volume hierarchy over the inserted bounds, kept as parallel
/// arrays: the corners every visit tests, the children of internal nodes,
/// and each node's highest order beneath, so a search reads little memory.
#[derive(Debug)]
pub(crate) struct BoundsTree<U> {
    root: u32,
    /// x0, y0, x1, y1: a leaf's bounds, an internal node's union.
    rects: Vec<[f32; 4]>,
    /// An internal node's children; `NONE` for a leaf.
    kids: Vec<[u32; 2]>,
    /// A leaf's order, an internal node's highest order beneath it.
    orders: Vec<u32>,
    /// empty until the first repair; unknown nodes retain baseline ordering.
    heights: Vec<u8>,
    stack: Vec<u32>,
    /// The leaf inserted last, which a new primitive most often overlaps.
    last: u32,
    unit: PhantomData<U>,
}

impl<U> Default for BoundsTree<U> {
    fn default() -> Self {
        BoundsTree {
            root: NONE,
            rects: Vec::new(),
            kids: Vec::new(),
            orders: Vec::new(),
            heights: Vec::new(),
            stack: Vec::new(),
            last: NONE,
            unit: PhantomData,
        }
    }
}

#[inline]
fn intersects(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

#[inline]
fn union(a: &[f32; 4], b: &[f32; 4]) -> [f32; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

#[inline]
fn half_perimeter(r: &[f32; 4]) -> f32 {
    (r[2] - r[0]) + (r[3] - r[1])
}

impl<U: TreeUnit> BoundsTree<U> {
    pub fn clear(&mut self) {
        self.root = NONE;
        self.rects.clear();
        self.kids.clear();
        self.orders.clear();
        self.heights.clear();
        self.stack.clear();
        self.last = NONE;
    }

    pub fn insert(&mut self, new_bounds: Bounds<U>) -> u32 {
        self.insert_spanning(new_bounds, 1) + 1
    }

    /// Inserts `new_bounds` as one leaf over `span` orders above the
    /// highest order it intersects, and returns that highest order: a
    /// sealed scene chunk whose own orders run from 1 to `span` takes
    /// those orders above the base it returns.
    pub fn insert_spanning(&mut self, new_bounds: Bounds<U>, span: u32) -> u32 {
        let origin = new_bounds.origin;
        let size = new_bounds.size;
        let new = [
            origin.x.value(),
            origin.y.value(),
            (origin.x + size.width).value(),
            (origin.y + size.height).value(),
        ];

        if self.root == NONE {
            let leaf = self.push_leaf(new, span);
            self.root = leaf;
            self.last = leaf;
            return 0;
        }

        // paint is local: a primitive mostly overlaps the one painted just
        // before, often the highest order yet, which prunes every search.
        let last = self.last as usize;
        let mut max_intersecting = if intersects(&self.rects[last], &new) {
            self.orders[last]
        } else {
            0
        };

        // descend to the child whose bounds grow least, searching the other
        // for orders the new bounds overlap.
        let mut index = self.root as usize;
        while self.kids[index][0] != NONE {
            let [left, right] = self.kids[index];
            self.rects[index] = union(&self.rects[index], &new);
            self.stack.push(index as u32);
            let left_cost = half_perimeter(&union(&new, &self.rects[left as usize]));
            let right_cost = half_perimeter(&union(&new, &self.rects[right as usize]));
            let (descend, other) = if left_cost < right_cost {
                (left, right)
            } else {
                (right, left)
            };
            max_intersecting = self.find_max_ordering(other as usize, &new, max_intersecting);
            index = descend as usize;
        }

        let sibling = index;
        if intersects(&self.rects[sibling], &new) {
            max_intersecting = cmp::max(max_intersecting, self.orders[sibling]);
        }

        let ordering = max_intersecting + span;
        let leaf = self.push_leaf(new, ordering);
        self.last = leaf;
        let parent = self.push_internal(sibling as u32, leaf);

        match self.stack.last() {
            Some(&old_parent) => {
                let kids = &mut self.kids[old_parent as usize];
                if kids[0] == sibling as u32 {
                    kids[0] = parent;
                } else {
                    kids[1] = parent;
                }
            }
            None => self.root = parent,
        }

        if self.stack.len() >= MAX_UNBALANCED_DEPTH {
            let root = self.rebuild_root(LOCAL_REBUILD_DEPTH);
            for node in self.stack.drain(..).rev() {
                let max = &mut self.orders[node as usize];
                if *max >= ordering {
                    break;
                }
                *max = ordering;
            }
            self.heights.resize(self.rects.len(), UNKNOWN_HEIGHT);
            self.rebuild(root);
        } else if self.heights.is_empty() {
            for node in self.stack.drain(..).rev() {
                let max = &mut self.orders[node as usize];
                if *max >= ordering {
                    break;
                }
                *max = ordering;
            }
        } else {
            // the insertion replaced a leaf, including outside known regions.
            self.heights[sibling] = 0;
            self.heights.extend_from_slice(&[0, 1]);
            while let Some(node) = self.stack.pop() {
                let index = node as usize;
                let old_order = self.orders[index];
                if old_order < ordering {
                    self.orders[index] = ordering;
                }
                if self.heights[index] == UNKNOWN_HEIGHT {
                    if old_order >= ordering {
                        self.stack.clear();
                        break;
                    }
                    continue;
                }
                let old_height = self.heights[index];
                let [left, right] = self.kids[index];
                self.heights[index] = self.parent_height(left as usize, right as usize);
                self.balance(index);
                if self.heights[index] == old_height && old_order >= ordering {
                    // ancestor bounds already grew on descent; neither their
                    // height nor maximum order changes above this subtree.
                    self.stack.clear();
                    break;
                }
            }
        }

        max_intersecting
    }

    fn rebuild_root(&self, mut index: usize) -> u32 {
        // rebuild a whole known region if the cut enters one. otherwise a
        // large height reduction could leave a known outside parent stale.
        if !self.heights.is_empty() {
            while index != 0 && self.heights[self.stack[index - 1] as usize] != UNKNOWN_HEIGHT {
                index -= 1;
            }
        }
        self.stack[index]
    }

    fn rebuild(&mut self, root: u32) {
        // repair only the selected subtree, reusing the insertion path
        // allocation. leaf slots, including `last`, never move.
        let mut nodes = mem::take(&mut self.stack);
        nodes.push(root);
        let mut visited = 0;
        while visited < nodes.len() {
            let [left, right] = self.kids[nodes[visited] as usize];
            if left != NONE {
                nodes.extend([left, right]);
            }
            visited += 1;
        }
        let mut leaf_count = 0;
        let mut end = nodes.len();
        while leaf_count < end {
            if self.kids[nodes[leaf_count] as usize][0] == NONE {
                leaf_count += 1;
            } else {
                end -= 1;
                nodes.swap(leaf_count, end);
            }
        }
        let root_index = nodes[leaf_count..]
            .iter()
            .position(|&node| node == root)
            .expect("the repair root is internal");
        // the outside parent still references this slot after the repair.
        nodes.swap(leaf_count, leaf_count + root_index);
        let (leaves, internals) = nodes.split_at_mut(leaf_count);
        let mut next_internal = 0;
        let rebuilt = self.rebuild_subtree(leaves, internals, &mut next_internal);
        debug_assert_eq!(rebuilt, root);
        debug_assert_eq!(next_internal, internals.len());
        nodes.clear();
        self.stack = nodes;
    }

    fn rebuild_subtree(
        &mut self,
        leaves: &mut [u32],
        internals: &[u32],
        next_internal: &mut usize,
    ) -> u32 {
        if leaves.len() == 1 {
            self.heights[leaves[0] as usize] = 0;
            return leaves[0];
        }
        let bounds = leaves
            .iter()
            .skip(1)
            .fold(self.rects[leaves[0] as usize], |bounds, leaf| {
                union(&bounds, &self.rects[*leaf as usize])
            });
        let axis = usize::from(bounds[2] - bounds[0] <= bounds[3] - bounds[1]);
        let middle = leaves.len() / 2;
        leaves.select_nth_unstable_by(middle, |left, right| {
            let a = self.rects[*left as usize];
            let b = self.rects[*right as usize];
            let a = a[axis] * 0.5 + a[axis + 2] * 0.5;
            let b = b[axis] * 0.5 + b[axis + 2] * 0.5;
            a.total_cmp(&b).then_with(|| left.cmp(right))
        });
        let root = internals[*next_internal];
        *next_internal += 1;
        let (left, right) = leaves.split_at_mut(middle);
        let left = self.rebuild_subtree(left, internals, next_internal);
        let right = self.rebuild_subtree(right, internals, next_internal);
        self.kids[root as usize] = [left, right];
        self.refit(root as usize);
        root
    }

    fn parent_height(&self, left: usize, right: usize) -> u8 {
        debug_assert_ne!(self.heights[left], UNKNOWN_HEIGHT);
        debug_assert_ne!(self.heights[right], UNKNOWN_HEIGHT);
        cmp::max(self.heights[left], self.heights[right])
            .checked_add(1)
            .expect("balanced bounds tree height fits in u8")
    }

    fn balance(&mut self, index: usize) {
        let [left, right] = self.kids[index];
        let left_height = self.heights[left as usize];
        let right_height = self.heights[right as usize];
        if right_height > left_height.saturating_add(1) {
            let [a, b] = self.kids[right as usize];
            let (inside, outside) = if self.heights[a as usize] > self.heights[b as usize] {
                (b, a)
            } else {
                (a, b)
            };
            // keep the subtree root's slot stable for the insertion path.
            // only internal slots move; leaf ids, including `last`, stay put.
            self.kids[index] = [right, outside];
            self.kids[right as usize] = [left, inside];
            self.refit(right as usize);
            self.refit(index);
        } else if left_height > right_height.saturating_add(1) {
            let [a, b] = self.kids[left as usize];
            let (outside, inside) = if self.heights[a as usize] > self.heights[b as usize] {
                (a, b)
            } else {
                (b, a)
            };
            self.kids[index] = [outside, left];
            self.kids[left as usize] = [inside, right];
            self.refit(left as usize);
            self.refit(index);
        }
    }

    fn refit(&mut self, index: usize) {
        let [left, right] = self.kids[index].map(|child| child as usize);
        self.rects[index] = union(&self.rects[left], &self.rects[right]);
        self.orders[index] = cmp::max(self.orders[left], self.orders[right]);
        self.heights[index] = self.parent_height(left, right);
    }

    fn find_max_ordering(&self, index: usize, new: &[f32; 4], mut max_ordering: u32) -> u32 {
        let [left, right] = self.kids[index];
        if left == NONE {
            if intersects(new, &self.rects[index]) {
                max_ordering = cmp::max(self.orders[index], max_ordering);
            }
        } else if max_ordering < self.orders[index] && intersects(new, &self.rects[index]) {
            // the child with the higher orders first, to prune the other.
            let (first, second) = if self.orders[left as usize] > self.orders[right as usize] {
                (left, right)
            } else {
                (right, left)
            };
            max_ordering = self.find_max_ordering(first as usize, new, max_ordering);
            max_ordering = self.find_max_ordering(second as usize, new, max_ordering);
        }
        max_ordering
    }

    fn push_leaf(&mut self, rect: [f32; 4], order: u32) -> u32 {
        self.rects.push(rect);
        self.kids.push([NONE, NONE]);
        self.orders.push(order);
        (self.rects.len() - 1) as u32
    }

    fn push_internal(&mut self, left: u32, right: u32) -> u32 {
        let (l, r) = (left as usize, right as usize);
        self.rects.push(union(&self.rects[l], &self.rects[r]));
        self.kids.push([left, right]);
        self.orders.push(cmp::max(self.orders[l], self.orders[r]));
        (self.rects.len() - 1) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Bounds, Point, Size};
    use rand::{Rng, SeedableRng};

    #[test]
    fn test_insert() {
        let mut tree = BoundsTree::<f32>::default();
        let bounds1 = Bounds {
            origin: Point { x: 0.0, y: 0.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };
        let bounds2 = Bounds {
            origin: Point { x: 5.0, y: 5.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };
        let bounds3 = Bounds {
            origin: Point { x: 10.0, y: 10.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };

        // Insert the bounds into the tree and verify the order is correct
        assert_eq!(tree.insert(bounds1), 1);
        assert_eq!(tree.insert(bounds2), 2);
        assert_eq!(tree.insert(bounds3), 3);

        // Insert non-overlapping bounds and verify they can reuse orders
        let bounds4 = Bounds {
            origin: Point { x: 20.0, y: 20.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };
        let bounds5 = Bounds {
            origin: Point { x: 40.0, y: 40.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };
        let bounds6 = Bounds {
            origin: Point { x: 25.0, y: 25.0 },
            size: Size {
                width: 10.0,
                height: 10.0,
            },
        };
        assert_eq!(tree.insert(bounds4), 1); // bounds4 does not overlap with bounds1, bounds2, or bounds3
        assert_eq!(tree.insert(bounds5), 1); // bounds5 does not overlap with any other bounds
        assert_eq!(tree.insert(bounds6), 2); // bounds6 overlaps with bounds4, so it should have a different order
    }

    #[test]
    fn test_random_iterations() {
        let max_bounds = 100;
        for seed in 1..=1000 {
            // let seed = 44;
            let mut tree = BoundsTree::default();
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed as u64);
            let mut expected_quads: Vec<(Bounds<f32>, u32)> = Vec::new();

            // Insert a random number of random AABBs into the tree.
            let num_bounds = rng.random_range(1..=max_bounds);
            for _ in 0..num_bounds {
                let min_x: f32 = rng.random_range(-100.0..100.0);
                let min_y: f32 = rng.random_range(-100.0..100.0);
                let width: f32 = rng.random_range(0.0..50.0);
                let height: f32 = rng.random_range(0.0..50.0);
                let bounds = Bounds {
                    origin: Point { x: min_x, y: min_y },
                    size: Size { width, height },
                };

                let expected_ordering = expected_quads
                    .iter()
                    .filter_map(|quad| quad.0.intersects(&bounds).then_some(quad.1))
                    .max()
                    .unwrap_or(0)
                    + 1;
                expected_quads.push((bounds, expected_ordering));

                // Insert the AABB into the tree and collect intersections.
                let actual_ordering = tree.insert(bounds);
                assert_eq!(actual_ordering, expected_ordering);
            }
        }
    }

    fn assert_tree(tree: &BoundsTree<f32>) -> usize {
        assert_eq!(tree.rects.len(), tree.kids.len());
        assert_eq!(tree.rects.len(), tree.orders.len());
        if !tree.heights.is_empty() {
            assert_eq!(tree.rects.len(), tree.heights.len());
        }
        if tree.root == NONE {
            assert!(tree.rects.is_empty());
            assert_eq!(tree.last, NONE);
            return 0;
        }
        assert_eq!(tree.kids[tree.last as usize], [NONE, NONE]);
        let mut seen = vec![false; tree.rects.len()];
        let mut pending = vec![(tree.root, 1)];
        let mut depth = 0;
        while let Some((node, height)) = pending.pop() {
            let ix = node as usize;
            assert!(!seen[ix], "cycle or duplicate child at {ix}");
            seen[ix] = true;
            depth = cmp::max(depth, height);
            let [left, right] = tree.kids[ix];
            if left == NONE {
                assert_eq!(right, NONE);
                if !tree.heights.is_empty() {
                    assert!(matches!(tree.heights[ix], 0 | UNKNOWN_HEIGHT));
                }
                continue;
            }
            let (l, r) = (left as usize, right as usize);
            assert_eq!(tree.rects[ix], union(&tree.rects[l], &tree.rects[r]));
            assert_eq!(tree.orders[ix], cmp::max(tree.orders[l], tree.orders[r]));
            if !tree.heights.is_empty() && tree.heights[ix] != UNKNOWN_HEIGHT {
                assert_ne!(tree.heights[l], UNKNOWN_HEIGHT);
                assert_ne!(tree.heights[r], UNKNOWN_HEIGHT);
                assert_eq!(tree.heights[ix], tree.parent_height(l, r));
                assert!(tree.heights[l].abs_diff(tree.heights[r]) <= 1);
            }
            pending.extend([(left, height + 1), (right, height + 1)]);
        }
        assert!(seen.into_iter().all(|visited| visited));
        assert!(tree.stack.is_empty());
        assert!(depth <= MAX_UNBALANCED_DEPTH + 1, "depth {depth}");
        depth
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<f32> {
        Bounds {
            origin: Point { x, y },
            size: Size { width, height },
        }
    }

    #[test]
    fn ordered_bounds_keep_bounded_depth() {
        let mut tree = BoundsTree::default();
        for i in 0..8192 {
            assert_eq!(tree.insert(rect(0., i as f32 * 20., 100., 10.)), 1);
        }
        assert_tree(&tree);

        tree.clear();
        assert_tree(&tree);
        for i in 0..8192 {
            assert_eq!(tree.insert(rect(0., 0., 100., 100.)), i + 1);
        }
        assert_tree(&tree);
    }

    #[test]
    fn rotations_preserve_spans_and_degenerate_intersections() {
        let mut rng = rand::rngs::StdRng::seed_from_u64(0x4a8f_2bc9);
        let mut tree = BoundsTree::default();
        let mut previous = Vec::<([f32; 4], u32)>::new();
        let fixed = [
            rect(0., 0., 10., 10.),
            rect(10., 0., 10., 10.),
            rect(5., 5., 0., 0.),
            rect(5., 5., -10., 20.),
            rect(-20., -20., 50., -20.),
            rect(-100., -100., 200., 200.),
        ];
        for i in 0..2096 {
            let bounds = if i < 96 {
                rect(0., 1000. + i as f32 * 20., 100., 10.)
            } else {
                fixed.get(i - 96).copied().unwrap_or_else(|| {
                    rect(
                        rng.random_range(-100.0..100.0),
                        rng.random_range(-100.0..100.0),
                        rng.random_range(-50.0..50.0),
                        rng.random_range(-50.0..50.0),
                    )
                })
            };
            let raw = [
                bounds.origin.x,
                bounds.origin.y,
                bounds.origin.x + bounds.size.width,
                bounds.origin.y + bounds.size.height,
            ];
            let expected = previous
                .iter()
                .filter_map(|(bounds, order)| intersects(bounds, &raw).then_some(*order))
                .max()
                .unwrap_or(0);
            let span = (i % 8) as u32;
            assert_eq!(tree.insert_spanning(bounds, span), expected, "insert {i}");
            previous.push((raw, expected + span));
            assert_tree(&tree);
        }
        assert!(!tree.heights.is_empty());
    }

    #[test]
    fn balancing_activates_only_for_deep_insertions() {
        let mut tree = BoundsTree::default();
        for _ in 0..2 {
            for i in 0..65 {
                assert_eq!(tree.insert(rect(0., i as f32 * 20., 100., 10.)), 1);
            }
            assert!(tree.heights.is_empty());
            assert_eq!(assert_tree(&tree), 65);
            for i in 65..512 {
                assert_eq!(tree.insert(rect(0., i as f32 * 20., 100., 10.)), 1);
                assert_tree(&tree);
            }
            assert!(!tree.heights.is_empty());
            assert_eq!(tree.heights[tree.root as usize], UNKNOWN_HEIGHT);
            assert_tree(&tree);
            tree.clear();
            assert!(tree.heights.is_empty());
            assert_eq!(assert_tree(&tree), 0);
        }
    }

    #[test]
    fn outside_insertions_form_owned_balanced_regions() {
        let mut tree = BoundsTree::default();
        for i in 0..100 {
            tree.insert(rect(0., i as f32 * 20., 100., 10.));
        }
        let root = tree.root;
        let old_leaf = tree.kids[root as usize][0];
        assert_eq!(tree.kids[old_leaf as usize], [NONE, NONE]);
        assert_eq!(tree.heights[old_leaf as usize], UNKNOWN_HEIGHT);
        assert_eq!(tree.insert(rect(0., 0., 100., 10.)), 2);
        let region = tree.kids[root as usize][0];
        assert_eq!(tree.heights[root as usize], UNKNOWN_HEIGHT);
        assert_eq!(tree.heights[old_leaf as usize], 0);
        assert_eq!(tree.heights[region as usize], 1);
        for order in 3..=16 {
            assert_eq!(tree.insert(rect(0., 0., 100., 10.)), order);
            assert_eq!(tree.kids[root as usize][0], region);
            assert_tree(&tree);
        }
        // exercise ownership promotion with a valid known path, independent
        // of the production depth threshold that makes this fallback rare.
        let mut child = region;
        tree.stack.push(root);
        while tree.kids[child as usize][0] != NONE {
            tree.stack.push(child);
            let [left, right] = tree.kids[child as usize];
            child = if tree.heights[left as usize] >= tree.heights[right as usize] {
                left
            } else {
                right
            };
        }
        assert!(tree.stack.len() > 2);
        assert_eq!(tree.rebuild_root(tree.stack.len() - 1), region);
        tree.stack.clear();
        assert_tree(&tree);
    }

    #[test]
    fn late_repairs_preserve_a_large_shallow_prefix() {
        let mut tree = BoundsTree::default();
        let mut rng = rand::rngs::StdRng::seed_from_u64(0x94c3_f6a7);
        let mut previous = Vec::<([f32; 4], u32)>::new();
        for i in 0..16_384 {
            let bounds = rect(
                rng.random_range(0.0..900.0),
                rng.random_range(0.0..600.0),
                8.,
                8.,
            );
            let span = i % 7 + 1;
            let base = tree.insert_spanning(bounds, span);
            previous.push((
                [
                    bounds.origin.x,
                    bounds.origin.y,
                    bounds.origin.x + bounds.size.width,
                    bounds.origin.y + bounds.size.height,
                ],
                base + span,
            ));
        }
        assert!(assert_tree(&tree) < MAX_UNBALANCED_DEPTH);
        let root = tree.root;
        let root_children = tree.kids[root as usize];
        let old_leaves: Vec<_> = tree
            .kids
            .iter()
            .enumerate()
            .filter(|(_, kids)| kids[0] == NONE)
            .map(|(index, _)| (index, tree.rects[index], tree.orders[index]))
            .collect();
        let mut known_before_random = 0;
        for i in 0..544 {
            if i == 512 {
                known_before_random = tree
                    .heights
                    .iter()
                    .filter(|&&h| h != UNKNOWN_HEIGHT)
                    .count();
                assert!(tree.heights.iter().any(|&h| h == UNKNOWN_HEIGHT));
            }
            let bounds = if i < 512 {
                rect(0., 2000. + i as f32 * 20., 100., 10.)
            } else {
                rect(
                    rng.random_range(0.0..900.0),
                    rng.random_range(0.0..600.0),
                    8.,
                    8.,
                )
            };
            let raw = [
                bounds.origin.x,
                bounds.origin.y,
                bounds.origin.x + bounds.size.width,
                bounds.origin.y + bounds.size.height,
            ];
            let expected = previous
                .iter()
                .filter_map(|(bounds, order)| intersects(bounds, &raw).then_some(*order))
                .max()
                .unwrap_or(0);
            let span = i % 8;
            assert_eq!(tree.insert_spanning(bounds, span), expected, "tail {i}");
            previous.push((raw, expected + span));
        }
        assert_tree(&tree);
        assert_eq!(tree.root, root);
        assert_eq!(tree.kids[root as usize], root_children);
        assert_eq!(tree.heights[root as usize], UNKNOWN_HEIGHT);
        assert!(
            tree.heights
                .iter()
                .filter(|&&h| h != UNKNOWN_HEIGHT)
                .count()
                >= known_before_random + 64
        );
        for (index, bounds, order) in old_leaves {
            assert_eq!(tree.kids[index], [NONE, NONE]);
            assert_eq!(tree.rects[index], bounds);
            assert_eq!(tree.orders[index], order);
        }
    }
}
