use crate::{Bounds, ScaledPixels};
use std::{cmp, marker::PhantomData};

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

        for node in self.stack.drain(..).rev() {
            let max = &mut self.orders[node as usize];
            if *max >= ordering {
                break;
            }
            *max = ordering;
        }

        max_intersecting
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
}
