//! File previews read like documents without changing conversation typography.
use gpui::{FontWeight, ParentElement, Styled, div, px};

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

pub fn measure(block: &Block) -> f32 {
    match block {
        Block::Table { .. } | Block::Diagram { .. } | Block::Svg { .. } | Block::Image { .. } => {
            TECHNICAL_MEASURE
        }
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

pub(super) fn heading(level: u8, inline: &super::Inline, diagrams: &Diagrams) -> gpui::Div {
    div()
        .font_family(SERIF)
        .font_weight(if level < 5 {
            FontWeight::NORMAL
        } else {
            FontWeight::SEMIBOLD
        })
        .text_color(theme::text())
        .text_size(px(heading_size(level)))
        .line_height(gpui::relative(1.25))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_type_stays_close_to_application_scale() {
        const {
            assert!(TEXT <= theme::TEXT + 1.);
            assert!(LINE_HEIGHT <= 1.5);
            assert!(TOP <= 24.);
        }
        assert!(heading_size(1) < TEXT * 2.);
    }

    #[test]
    fn headings_have_six_distinct_levels() {
        let sizes: Vec<_> = (1..=6).map(heading_size).collect();
        assert!(sizes.windows(2).all(|pair| pair[0] > pair[1]));
        assert!(sizes[0] > TEXT * 1.5);
    }

    #[test]
    fn headings_belong_to_the_prose_below() {
        let prose = Block::Paragraph(super::super::inline("text"));
        let heading = Block::Heading(2, super::super::inline("section"));
        assert_eq!(space_before(&heading, None), TOP);
        assert!(space_before(&heading, Some(&prose)) > space_before(&prose, Some(&heading)));
    }
}
