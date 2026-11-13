//! File previews read like documents without changing conversation typography.
use ev_gui::{FontWeight, ParentElement, Styled, div, px};

use super::{Block, Diagrams};
use crate::theme;

pub const TEXT: f32 = 14.;
pub const LINE_HEIGHT: f32 = 1.5;
pub const MEASURE: f32 = 680.;
pub const TECHNICAL_MEASURE: f32 = 960.;
pub const GUTTER: f32 = 24.;
pub const TOP: f32 = 24.;
pub const BOTTOM: f32 = 40.;
const SERIF: &str = "IBM Plex Serif";

/// Source views stay cheap even when the reader allows larger diagrams.
pub fn diagram_source(source: &str) -> &str {
    let source = &source[..source.floor_char_boundary(8 * 1024)];
    let end = source
        .match_indices('\n')
        .nth(127)
        .map_or(source.len(), |(at, _)| at);
    source[..end].trim_end()
}

pub const SOURCE_NOTICE: &str = "Source excerpt. Use Edit for the complete diagram.";

pub fn measure(block: &Block) -> f32 {
    match block {
        Block::Table { .. } | Block::Diagram { .. } | Block::Svg { .. } => TECHNICAL_MEASURE,
        _ => MEASURE,
    }
}

pub fn width(pane: f32, block: &Block) -> f32 {
    (pane - GUTTER * 2.).max(1.).min(measure(block))
}

/// Keep spacing in the existing rows so virtual indices and scroll anchors stay stable.
pub fn space_before(block: &Block, previous: Option<&Block>) -> f32 {
    let Some(previous) = previous else {
        return TOP;
    };
    match (previous, block) {
        (Block::Heading(..), _) => 10.,
        (_, Block::Heading(1 | 2, _)) => 24.,
        (_, Block::Heading(..)) => 20.,
        (_, Block::Rule) | (Block::Rule, _) => 18.,
        _ => 12.,
    }
}

pub(super) fn heading(level: u8, inline: &super::Inline, diagrams: &Diagrams) -> ev_gui::Div {
    div()
        .font_family(SERIF)
        .font_weight(if level < 5 {
            FontWeight::NORMAL
        } else {
            FontWeight::SEMIBOLD
        })
        .text_color(theme::text())
        .text_size(px(heading_size(level)))
        .line_height(ev_gui::relative(1.25))
        .child(super::render_inline(inline, diagrams))
}

fn heading_size(level: u8) -> f32 {
    match level {
        1 => 24.,
        2 => 20.,
        3 => 17.,
        4 => 15.,
        5 => 14.,
        _ => 13.,
    }
}
