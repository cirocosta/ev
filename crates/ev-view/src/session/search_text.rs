//! Exact display leaves for the search worker. Diagram sources use separate
//! selection scopes, so their visibility never changes these logical indexes.

use super::search::{Kind, Leaf};
use crate::markdown::{self, Block};

pub(super) fn parse(kind: Kind, source: &str) -> Vec<Leaf> {
    match kind {
        Kind::User
            if crate::jev::continuation(source.trim()).is_some()
                || source.trim().starts_with(crate::jev::RESUME) =>
        {
            Vec::new()
        }
        Kind::User => vec![Leaf {
            block: 0,
            text: markdown::code_spans(source.trim()).text.as_ref().into(),
        }],
        Kind::Review | Kind::Tool => vec![Leaf {
            block: 0,
            text: if kind == Kind::Review {
                source.trim().into()
            } else {
                source.into()
            },
        }],
        Kind::Assistant => leaves(&markdown::parse(source)),
        Kind::Stream => {
            let mut growing = markdown::Growing::default();
            growing.update(source);
            let mut out = Vec::new();
            for (block, node) in growing.parts().into_iter().flatten().enumerate() {
                walk(node, block, &mut out);
            }
            out
        }
    }
}

pub(super) fn leaf_count(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(_) | Block::Heading(..) | Block::Code { .. } => 1,
            Block::List { items, .. } => items.iter().map(|item| leaf_count(item)).sum(),
            Block::Quote(blocks) => leaf_count(blocks),
            Block::Table { head, rows, .. } => {
                head.len() + rows.iter().map(Vec::len).sum::<usize>()
            }
            _ => 0,
        })
        .sum()
}

fn leaves(blocks: &[Block]) -> Vec<Leaf> {
    let mut out = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        walk(block, index, &mut out);
    }
    out
}

fn walk(node: &Block, block: usize, out: &mut Vec<Leaf>) {
    match node {
        Block::Paragraph(inline) | Block::Heading(_, inline) => {
            out.push(Leaf {
                block,
                text: inline.text.as_ref().into(),
            });
        }
        Block::Code { text, .. } => out.push(Leaf {
            block,
            text: text.trim_end().into(),
        }),
        Block::List { items, .. } => {
            for child in items.iter().flatten() {
                walk(child, block, out);
            }
        }
        Block::Quote(children) => {
            for child in children {
                walk(child, block, out);
            }
        }
        Block::Table { head, rows, .. } => {
            // table::render reserves even empty cells in row-major order.
            for cell in head.iter().chain(rows.iter().flatten()) {
                out.push(Leaf {
                    block,
                    text: cell.text.as_ref().into(),
                });
            }
        }
        Block::Rule
        | Block::Image { .. }
        | Block::Diagram { .. }
        | Block::Svg { .. }
        | Block::Frontmatter(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{markdown::Diagrams, selection};
    use ev_gui::{
        Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window, div, px,
    };

    struct Display {
        blocks: Vec<Block>,
        warm: Option<selection::Texts>,
    }

    impl Render for Display {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(selection::scope_as_search(
                    "search-walker-test".into(),
                    Some(selection::Search {
                        ranges: std::rc::Rc::from([]),
                        active: None,
                        reveal: None,
                    }),
                    |selection| {
                        let sources = self
                            .blocks
                            .iter()
                            .filter_map(|block| match block {
                                Block::Diagram { hash, .. } | Block::Svg { hash, .. } => {
                                    Some(*hash)
                                }
                                _ => None,
                            })
                            .collect();
                        let diagrams = Diagrams::new(std::rc::Rc::new(sources), None);
                        if let Some(texts) = &self.warm {
                            selection.reserve_shared(texts.clone());
                            let count = selection.len();
                            selection.refill(0..count, || {
                                markdown::render(
                                    &self.blocks,
                                    &diagrams.selectable(selection.clone()),
                                )
                            })
                        } else {
                            markdown::render(&self.blocks, &diagrams.selectable(selection))
                        }
                    },
                ))
                .w(px(600.))
        }
    }

    #[ev_gui::test]
    fn walker_matches_rendered_and_warmed_reservations(cx: &mut TestAppContext) {
        let source = "# Héading\n\n- first `e\u{301}` [label](https://hidden.example)\n  - nested 世界\n\n> quote\n>\n> ```sh\n> echo hi   \n> ```\n\n| A | B |\n| - | - |\n| | `😀` |\n\n```mermaid\nunsupported diagram\n```\n\n```svg\n<svg/>\n```\n\nAfter.";
        let expected = parse(Kind::Assistant, source);
        assert!(expected.iter().any(|leaf| leaf.text.is_empty()));
        assert!(
            !expected
                .iter()
                .any(|leaf| leaf.text.contains("hidden.example"))
        );
        assert_eq!(expected.last().unwrap().text.as_ref(), "After.");
        let (view, cx) = cx.add_window_view(|_, _| Display {
            blocks: markdown::parse(source),
            warm: None,
        });
        for warmed in [false, true] {
            cx.update(|window, cx| window.draw(cx).clear());
            let drawn = selection::drawn(&"search-walker-test".into()).unwrap();
            assert_eq!(
                drawn
                    .iter()
                    .map(|(text, _)| text.as_ref())
                    .collect::<Vec<_>>(),
                expected
                    .iter()
                    .map(|leaf| leaf.text.as_ref())
                    .collect::<Vec<_>>(),
                "warmed={warmed}"
            );
            view.update(cx, |view, cx| {
                view.warm = Some(drawn);
                cx.notify();
            });
        }
    }

    #[test]
    fn user_and_stream_use_presentation_transformations() {
        assert_eq!(
            parse(Kind::User, "  **literal** `open\nline`  ")[0]
                .text
                .as_ref(),
            "**literal** open line"
        );
        assert_eq!(
            parse(Kind::Stream, "before [words](ev:ref/sh")[0]
                .text
                .as_ref(),
            "before words"
        );
        let result = parse(Kind::Assistant, "before\n\n- one\n  - two\n\nafter");
        assert_eq!(
            result.iter().map(|leaf| leaf.block).collect::<Vec<_>>(),
            [0, 1, 1, 2]
        );
    }
}
