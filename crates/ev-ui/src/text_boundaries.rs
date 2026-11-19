use std::ops::Range;
use std::sync::{Arc, Weak};

use ev_draw::text::Shaped;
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
    word_in(text, line_start(text, at)..line_end(text, at), at)
}

fn word_in(text: &str, line: Range<usize>, at: usize) -> Range<usize> {
    let base = line.start;
    let mut range = base..base;
    for (offset, segment) in text[line].split_word_bound_indices() {
        let start = base + offset;
        range = start..start + segment.len();
        if at < range.end {
            break;
        }
    }
    range
}

/// Index only the touched long line during a word drag. The weak key
/// distinguishes shaped sources without keeping their glyphs or text alive.
#[derive(Default)]
pub(crate) struct WordLine {
    shape: Weak<Shaped>,
    line: Range<usize>,
    ends: Vec<u32>,
}

impl WordLine {
    const MIN_BYTES: usize = 4096;
    const MAX_BYTES: usize = 1 << 20;

    pub(crate) fn at(&mut self, shaped: &Arc<Shaped>, at: usize) -> Option<Range<usize>> {
        let text = shaped.source()?;
        if self.shape.as_ptr() != Arc::as_ptr(shaped)
            || !(self.line.start..=self.line.end).contains(&at)
        {
            let line = line_start(text, at)..line_end(text, at);
            // small moves near the start need only a short forward walk.
            if at - line.start < Self::MIN_BYTES || line.len() > Self::MAX_BYTES {
                return Some(word_in(text, line, at));
            }
            self.ends.clear();
            self.ends
                .extend(
                    text[line.clone()]
                        .split_word_bound_indices()
                        .map(|(offset, segment)| {
                            u32::try_from(offset + segment.len()).expect("bounded line index")
                        }),
                );
            self.shape = Arc::downgrade(shaped);
            self.line = line;
        }
        let at = at - self.line.start;
        let index = self
            .ends
            .partition_point(|&end| end as usize <= at)
            .min(self.ends.len() - 1);
        let start = index.checked_sub(1).map_or(0, |prior| self.ends[prior]) as usize;
        Some(self.line.start + start..self.line.start + self.ends[index] as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_draw::color::Paint;
    use ev_draw::text::{FixedShaper, FontId, ShapeCache, StyleRun, TextStyle};

    #[test]
    fn a_cached_word_drag_preserves_unicode_boundaries_across_lines_and_sources() {
        let suffixes = ["foo_bar  e\u{301} foo.txt 👨‍👩‍👧 🇨🇭🇺🇸🇫🇷 can't", "a.b  中文"];
        let prefix = "word ".repeat(900);
        let mut words = WordLine::default();
        for suffix in suffixes.into_iter().chain(suffixes.into_iter().rev()) {
            let text = format!("{prefix}{suffix}\n{prefix}{suffix}");
            let cache = ShapeCache::new(0);
            let shaped = cache.shape(
                &FixedShaper,
                &text,
                &[StyleRun {
                    len: u32::try_from(text.len()).unwrap(),
                    style: TextStyle {
                        font: FontId(0),
                        size: 10.0,
                        line_height: 12.0,
                        paint: Paint::indexed(1),
                        underline: false,
                        strike: false,
                        background: None,
                    },
                }],
            );
            let mut nearby = WordLine::default();
            assert_eq!(nearby.at(&shaped, 1), Some(0..4));
            assert!(nearby.ends.is_empty());
            for start in [prefix.len(), text.len() - suffix.len(), prefix.len()] {
                for at in suffix
                    .char_indices()
                    .map(|(offset, _)| start + offset)
                    .chain(std::iter::once(start + suffix.len()))
                {
                    assert_eq!(words.at(&shaped, at), Some(word(&text, at)), "byte {at}");
                }
            }
        }
    }
}
