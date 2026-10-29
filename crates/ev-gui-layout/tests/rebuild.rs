//! Rebuilding a frame must not reuse an earlier frame's cached measurements.

#![allow(clippy::float_cmp)]

use ev_gui_layout::style::{Display, FlexDirection};
use ev_gui_layout::{AvailableSpace, Layout, LayoutTree, Size};

#[derive(Debug, PartialEq)]
struct Call {
    id: u32,
    known: Size<Option<f32>>,
    available: Size<AvailableSpace>,
}

fn build_frame(tree: &mut LayoutTree, count: u32, content: f32) -> (Vec<Layout>, Vec<Call>) {
    let mut nodes = Vec::new();
    let mut roots = Vec::new();
    for group in 0..2 {
        let children: Vec<_> = (0..count)
            .map(|i| {
                let node = tree.new_measured(group * count + i, |style| {
                    style.display = if (i + group) % 5 == 0 {
                        Display::None
                    } else {
                        Display::Flex
                    };
                });
                nodes.push(node);
                node
            })
            .collect();
        let root = tree.new_node(&children, |style| {
            style.display = if group == 0 {
                Display::Flex
            } else {
                Display::Block
            };
            style.flex_direction = FlexDirection::Column;
        });
        nodes.push(root);
        roots.push(root);
    }

    for &node in &nodes {
        assert_eq!(tree.layout(node), Layout::default());
    }
    let available = Size {
        width: AvailableSpace::Definite(123.37),
        height: AvailableSpace::MaxContent,
    };
    let mut calls = Vec::new();
    for root in roots {
        tree.compute_layout(root, available, &mut |known, available, id| {
            calls.push(Call {
                id,
                known,
                available,
            });
            Size {
                width: known.width.unwrap_or(content + 13.),
                height: known.height.unwrap_or(content + 7.),
            }
        });
        tree.compute_layout(root, available, &mut |_, _, _| {
            panic!("a repeated root should use this frame's cache")
        });
    }
    let layouts = nodes.into_iter().map(|node| tree.layout(node)).collect();
    (layouts, calls)
}

#[test]
fn rebuilt_frames_match_fresh_trees() {
    let mut reused = LayoutTree::new();
    for (count, content) in [
        (24, 11.),
        (2, 83.),
        (0, 1.),
        (24, 39.),
        (48, 7.),
        (1, 97.),
        (48, 61.),
    ] {
        reused.clear();
        assert!(reused.is_empty());
        assert_eq!(reused.len(), 0);
        let actual = if count == 0 {
            (Vec::new(), Vec::new())
        } else {
            build_frame(&mut reused, count, content)
        };
        let expected = if count == 0 {
            (Vec::new(), Vec::new())
        } else {
            build_frame(&mut LayoutTree::new(), count, content)
        };
        assert_eq!(actual, expected, "frame with {count} children per root");
    }
}

#[test]
fn clear_discards_same_node_measurement() {
    let mut tree = LayoutTree::new();
    let mut previous = None;
    for content in [19., 43., 11.] {
        tree.clear();
        let root = tree.new_measured(0, |style| style.display = Display::Flex);
        let mut calls = 0;
        tree.compute_layout(root, Size::MAX_CONTENT, &mut |_, _, _| {
            calls += 1;
            Size {
                width: content,
                height: content,
            }
        });
        assert!(calls > 0);
        let layout = tree.layout(root);
        assert_eq!(layout.size.width, content);
        assert_eq!(layout.size.height, content);
        assert_ne!(Some(layout), previous);
        previous = Some(layout);
    }
}

#[test]
fn appended_roots_preserve_prior_root_cache() {
    let mut tree = LayoutTree::new();
    let first = tree.new_measured(1, |style| style.display = Display::Flex);
    tree.compute_layout(first, Size::MAX_CONTENT, &mut |_, _, id| {
        assert_eq!(id, 1);
        Size {
            width: 37.,
            height: 19.,
        }
    });
    let first_layout = tree.layout(first);
    let second = tree.new_measured(2, |style| style.display = Display::Flex);
    tree.compute_layout(second, Size::MAX_CONTENT, &mut |_, _, id| {
        assert_eq!(id, 2);
        Size {
            width: 71.,
            height: 13.,
        }
    });
    tree.compute_layout(first, Size::MAX_CONTENT, &mut |_, _, _| {
        panic!("appending another root must preserve the first root's cache")
    });
    assert_eq!(tree.layout(first), first_layout);

    // a frame may clear after building more nodes than it laid out.
    tree.new_measured(3, |_| {});
    tree.clear();
    assert_eq!(tree.layout(first), Layout::default());
    assert_eq!(tree.layout(second), Layout::default());
    assert_eq!(
        build_frame(&mut tree, 2, 53.),
        build_frame(&mut LayoutTree::new(), 2, 53.)
    );
}
