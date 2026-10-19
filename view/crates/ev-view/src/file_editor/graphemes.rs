//! Grapheme clusters with a fast path for what most source lines are: a
//! character followed by an ASCII byte is a cluster of its own, apart
//! from "\r\n" and prepended marks, so only characters before other
//! text need the full rules.

use unicode_segmentation::UnicodeSegmentation as _;

/// The clusters of `text` and their offsets, as `grapheme_indices(true)`
/// yields them.
pub fn graphemes(text: &str) -> Graphemes<'_> {
    Graphemes { text, at: 0 }
}

pub struct Graphemes<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Iterator for Graphemes<'a> {
    type Item = (usize, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        let at = self.at;
        let rest = &self.text[at..];
        let first = rest.chars().next()?;
        let next = rest.as_bytes().get(first.len_utf8());
        let alone = match next {
            None => true,
            Some(&b'\n') => first != '\r',
            // an ASCII byte never joins the one before it, unless that one
            // is a prepended mark.
            Some(next) => next.is_ascii() && !maybe_prepend(first),
        };
        let len = if alone {
            first.len_utf8()
        } else {
            // `at` is a boundary, so the rules may start over from it.
            rest.graphemes(true).next().map_or(1, str::len)
        };
        self.at = at + len;
        Some((at, &rest[..len]))
    }
}

/// Whether `c` may be a mark that joins the character after it: the
/// blocks that hold the Prepend characters, so that new ones stay
/// covered.
fn maybe_prepend(c: char) -> bool {
    matches!(u32::from(c), 0x600..=0x8FF | 0xD00..=0xD7F | 0x11000..=0x11FFF | 0x13430..=0x1345F)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clusters_match_the_full_rules() {
        let texts = [
            "",
            "a",
            "plain ascii, with\ttabs\r\nand crlf\n",
            "\r\n\r\r\n\n\r",
            "e\u{301}a\u{301}\u{302}b",
            "abcd\t😀e\u{301}x",
            "👩\u{200d}👩\u{200d}👧 family",
            "🇺🇸🇫🇷🇩 flags",
            "a\u{200d}b\u{200d}",
            "\u{600}1 prepend \u{110bd}2 \u{11a84}3",
            "😀a\u{301}é\u{301}",
            "\r",
            "\u{301}\u{301}a",
            "\u{1100}\u{1161}\u{11a8} hangul",
            "क्षि devanagari",
            "x\u{301}\t\u{301}\r\u{301}\n\u{301}",
        ];
        for text in texts {
            let fast: Vec<_> = graphemes(text).collect();
            let full: Vec<_> = text.grapheme_indices(true).collect();
            assert_eq!(fast, full, "{text:?}");
        }
    }

    #[test]
    fn mixed_text_matches_the_full_rules() {
        let pieces = [
            "a", "1", " ", "\t", "\r", "\n", "\u{301}", "\u{200d}", "😀", "🇺", "\u{600}",
            "\u{1100}", "\u{1161}", "क", "\u{94d}", "\u{93f}", "é", "\u{fe0f}",
        ];
        let mut seed: u64 = 7;
        for _ in 0..2000 {
            let mut text = String::new();
            for _ in 0..12 {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                text.push_str(pieces[(seed >> 33) as usize % pieces.len()]);
            }
            let fast: Vec<_> = graphemes(&text).collect();
            let full: Vec<_> = text.grapheme_indices(true).collect();
            assert_eq!(fast, full, "{text:?}");
        }
    }
}
