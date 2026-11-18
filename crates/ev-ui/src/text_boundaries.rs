use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

pub(crate) fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

pub(crate) fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

/// The word or other Unicode segment at the hit. Work within its logical
/// line, where a soft wrap and the joins between styles have no effect.
pub(crate) fn word(text: &str, at: usize) -> Range<usize> {
    let base = line_start(text, at);
    let mut range = base..base;
    for (offset, segment) in text[base..line_end(text, at)].split_word_bound_indices() {
        let start = base + offset;
        range = start..start + segment.len();
        if at < range.end {
            break;
        }
    }
    range
}
