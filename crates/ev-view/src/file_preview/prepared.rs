//! Sendable blocks: table measurement caches belong only to the UI thread.
use std::sync::Arc;

use crate::{
    diagram,
    markdown::{Align, Block, Inline, Widths},
};

pub(super) enum Prepared {
    Frontmatter(
        crate::markdown::frontmatter::Frontmatter,
        Vec<crate::file_editor::syntax::Span>,
    ),
    Paragraph(Inline),
    Heading(u8, Inline),
    Code(String, String, Vec<crate::file_editor::syntax::Span>),
    List(Option<u64>, Vec<Vec<Self>>),
    Quote(Vec<Self>),
    Rule,
    Image(String, String),
    Diagram(String, u64, Option<String>),
    Svg(Arc<str>, u64, Option<(f32, f32)>),
    Table(Vec<Align>, Vec<Inline>, Vec<Vec<Inline>>),
}

impl Prepared {
    pub(super) fn take(block: Block) -> Self {
        match block {
            Block::Frontmatter(metadata) => {
                let spans = super::syntax::highlight("yaml", &metadata.source);
                Self::Frontmatter(metadata, spans)
            }
            Block::Paragraph(text) => Self::Paragraph(text),
            Block::Heading(level, text) => Self::Heading(level, text),
            Block::Code { language, text } => {
                let spans = super::syntax::highlight(&language, &text);
                Self::Code(language, text, spans)
            }
            Block::List { start, items } => Self::List(
                start,
                items
                    .into_iter()
                    .map(|item| item.into_iter().map(Self::take).collect())
                    .collect(),
            ),
            Block::Quote(blocks) => Self::Quote(blocks.into_iter().map(Self::take).collect()),
            Block::Rule => Self::Rule,
            Block::Image { source, alt } => Self::Image(source, alt),
            Block::Svg { source, hash, size } => Self::Svg(source, hash, size),
            Block::Diagram {
                source,
                hash,
                problem,
            } => Self::Diagram(source, hash, problem),
            Block::Table {
                aligns, head, rows, ..
            } => Self::Table(aligns, head, rows),
        }
    }

    /// transfers worker-owned spans once, immediately before restoring the blocks.
    pub(super) fn highlights(&mut self, out: &mut super::syntax::Highlights) {
        match self {
            Self::Frontmatter(metadata, spans) => {
                out.insert(
                    crate::markdown::code_hash(Some("yaml"), &metadata.source),
                    std::mem::take(spans),
                );
            }
            Self::Code(language, text, spans) => {
                out.insert(
                    crate::markdown::code_hash(Some(language.as_str()), text),
                    std::mem::take(spans),
                );
            }
            Self::List(_, items) => items.iter_mut().flatten().for_each(|b| b.highlights(out)),
            Self::Quote(blocks) => blocks.iter_mut().for_each(|b| b.highlights(out)),
            _ => {}
        }
    }

    pub(super) fn restore(self) -> Block {
        match self {
            Self::Frontmatter(metadata, _) => Block::Frontmatter(metadata),
            Self::Paragraph(text) => Block::Paragraph(text),
            Self::Heading(level, text) => Block::Heading(level, text),
            Self::Code(language, text, _) => Block::Code { language, text },
            Self::List(start, items) => Block::List {
                start,
                items: items
                    .into_iter()
                    .map(|item| item.into_iter().map(Self::restore).collect())
                    .collect(),
            },
            Self::Quote(blocks) => Block::Quote(blocks.into_iter().map(Self::restore).collect()),
            Self::Rule => Block::Rule,
            Self::Image(source, alt) => Block::Image { source, alt },
            Self::Svg(source, hash, size) => Block::Svg { source, hash, size },
            Self::Diagram(source, hash, problem) => {
                // the renderer's diagram cache is thread-local; prime the bounded
                // source on its owning thread before the canvas looks it up.
                let problem = problem.or_else(|| diagram::check(&source, hash).err());
                Block::Diagram {
                    source,
                    hash,
                    problem,
                }
            }
            Self::Table(aligns, head, rows) => Block::Table {
                aligns,
                head,
                rows,
                widths: Widths::default(),
            },
        }
    }
}
