//! The tree's iterator: a descent stack in a fixed array, so a frame
//! that reads rows allocates nothing.

use std::ops::Range;

use super::{Kid, Node, Tree, locate};

/// 32^13 is past `usize`, so 16 frames hold any tree.
const FRAMES: usize = 16;

struct Frame<'a, T> {
    kids: &'a [Kid<T>],
    /// The next kid to visit.
    next: usize,
}

/// Items of a [`Tree`] in order, from [`Tree::iter`] or [`Tree::range`].
pub struct Iter<'a, T> {
    stack: [Frame<'a, T>; FRAMES],
    depth: usize,
    leaf: std::slice::Iter<'a, T>,
    left: usize,
}

impl<'a, T> Iter<'a, T> {
    pub(super) fn new(tree: &'a Tree<T>, range: Range<usize>) -> Self {
        let end = range.end.min(tree.len);
        let mut iter = Self {
            stack: [const { Frame { kids: &[], next: 0 } }; FRAMES],
            depth: 0,
            leaf: [].iter(),
            left: end.saturating_sub(range.start),
        };
        let Some(mut node) = tree.root.as_deref() else {
            iter.left = 0;
            return iter;
        };
        if iter.left == 0 {
            return iter;
        }
        let mut index = range.start;
        loop {
            match node {
                Node::Leaf(items) => {
                    iter.leaf = items[index..].iter();
                    return iter;
                }
                Node::Branch(b) => {
                    let Some((at, rest)) = locate(&b.kids, index) else {
                        iter.left = 0;
                        return iter;
                    };
                    iter.stack[iter.depth] = Frame {
                        kids: &b.kids,
                        next: at + 1,
                    };
                    iter.depth += 1;
                    node = &b.kids[at].node;
                    index = rest;
                }
            }
        }
    }
}

impl<'a, T> Iterator for Iter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<&'a T> {
        if self.left == 0 {
            return None;
        }
        loop {
            if let Some(item) = self.leaf.next() {
                self.left -= 1;
                return Some(item);
            }
            // the leaf is spent: climb to a frame with a kid left, then
            // descend its leftmost path.
            let (kids, next) = loop {
                let frame = self.stack.get_mut(self.depth.checked_sub(1)?)?;
                if frame.next < frame.kids.len() {
                    frame.next += 1;
                    break (frame.kids, frame.next - 1);
                }
                self.depth -= 1;
            };
            let mut node: &'a Node<T> = &kids[next].node;
            loop {
                match node {
                    Node::Leaf(items) => {
                        self.leaf = items.iter();
                        break;
                    }
                    Node::Branch(b) => {
                        self.stack[self.depth] = Frame {
                            kids: &b.kids,
                            next: 1,
                        };
                        self.depth += 1;
                        node = &b.kids[0].node;
                    }
                }
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some(self.left))
    }
}
