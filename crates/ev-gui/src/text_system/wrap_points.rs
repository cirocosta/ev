use super::{LineLayout, LineWrapper, WrapBoundary};
use crate::Pixels;
use smallvec::SmallVec;

/// A shaped line reduced to what wrapping reads: where each glyph ends,
/// and the last glyph at or before it that a wrapped line may start at.
/// Built once per shaped line, it wraps at any width with one binary
/// search per wrap instead of a walk over every glyph, and finds the
/// boundaries [`LineLayout::compute_wrap_boundaries`] finds.
pub(crate) struct WrapPoints {
    glyphs: Vec<WrapGlyph>,
}

#[derive(Clone, Copy)]
struct WrapGlyph {
    // where the next glyph starts, or the line width after the last one.
    next_x: Pixels,
    last_candidate: u32,
}

const NO_CANDIDATE: u32 = u32::MAX;

impl WrapPoints {
    pub const GLYPH_BYTES: usize = size_of::<WrapGlyph>();

    /// Returns None when wrapping needs the full walk: a line with a
    /// newline glyph, or with glyph ends out of order, which a binary
    /// search cannot find overflows in.
    pub fn new(layout: &LineLayout, text: &str) -> Option<Self> {
        let count = layout
            .runs
            .iter()
            .map(|run| run.glyphs.len())
            .sum::<usize>();
        if count >= NO_CANDIDATE as usize {
            return None;
        }
        let mut glyphs = Vec::<WrapGlyph>::with_capacity(count);
        let mut first_non_whitespace = false;
        let mut last_candidate = NO_CANDIDATE;
        let mut prev_ch = '\0';
        for glyph in layout.runs.iter().flat_map(|run| &run.glyphs) {
            let ch = text.get(glyph.index..)?.chars().next()?;
            if ch == '\n' {
                return None;
            }
            // the same candidates as compute_wrap_boundaries: they do not
            // depend on the width.
            let candidate = if LineWrapper::is_word_char(ch) {
                prev_ch == ' ' && ch != ' ' && first_non_whitespace
            } else {
                ch != ' ' && first_non_whitespace
            };
            if candidate {
                last_candidate = glyphs.len() as u32;
            }
            if ch != ' ' {
                first_non_whitespace = true;
            }
            prev_ch = ch;

            if let Some(prev) = glyphs.last_mut() {
                prev.next_x = glyph.position.x;
            }
            glyphs.push(WrapGlyph {
                next_x: layout.width,
                last_candidate,
            });
        }
        if glyphs
            .windows(2)
            .any(|pair| !(pair[0].next_x <= pair[1].next_x))
        {
            return None;
        }
        Some(Self { glyphs })
    }

    /// Calls `wrap` with the index of each glyph a wrapped line starts at.
    fn wrap(&self, wrap_width: Pixels, max_lines: Option<usize>, mut wrap: impl FnMut(usize)) {
        let glyphs = &self.glyphs;
        let mut wraps = 0;
        // the glyph that overflowed last; the first glyph never wraps.
        let mut overflowed = 0;
        let mut line_x = Pixels::ZERO;
        while overflowed + 1 < glyphs.len() {
            let from = overflowed + 1;
            let ix = from
                + glyphs[from..].partition_point(|glyph| !(glyph.next_x - line_x > wrap_width));
            if ix == glyphs.len() {
                break;
            }
            if let Some(max_lines) = max_lines
                && wraps >= max_lines - 1
            {
                break;
            }
            // wrap at the last candidate since the previous overflow, or
            // else at the glyph that overflowed.
            let candidate = glyphs[ix].last_candidate;
            let start = if candidate != NO_CANDIDATE && candidate as usize > overflowed {
                candidate as usize
            } else {
                ix
            };
            line_x = glyphs[start - 1].next_x;
            wrap(start);
            wraps += 1;
            overflowed = ix;
        }
    }

    pub fn boundaries(
        &self,
        layout: &LineLayout,
        wrap_width: Pixels,
        max_lines: Option<usize>,
    ) -> SmallVec<[WrapBoundary; 1]> {
        let mut boundaries = SmallVec::new();
        let mut runs = layout.runs.iter().map(|run| run.glyphs.len()).enumerate();
        let (mut run_ix, mut run_len) = runs.next().unwrap_or_default();
        let mut run_start = 0;
        self.wrap(wrap_width, max_lines, |glyph| {
            // boundaries come in order, so the run only moves forward.
            while glyph >= run_start + run_len {
                run_start += run_len;
                (run_ix, run_len) = runs.next().expect("glyph past the last run");
            }
            boundaries.push(WrapBoundary {
                run_ix,
                glyph_ix: glyph - run_start,
            });
        });
        boundaries
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FontId, GlyphId, ShapedGlyph, ShapedRun, point, px};

    // a small deterministic generator, so failures reproduce.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    const PIECES: &[&str] = &[
        "a",
        "word",
        "longwordthatneedsahardbreak",
        " ",
        "  ",
        "-",
        "_",
        ".",
        ",",
        "'",
        "(",
        ")",
        "/",
        "é",
        "Привет",
        "你好",
        "世界",
        "。",
        "こんにちは",
        "안녕",
        "😀",
        "\t",
        "1.5",
        "%",
    ];

    // shapes `text` with uneven advances: some glyphs are zero width,
    // some cover two characters, as marks and ligatures do.
    fn shape(text: &str, rng: &mut Rng) -> LineLayout {
        const ADVANCES: [f32; 6] = [0., 3.5, 7.25, 8., 12., 21.];
        let mut runs = vec![ShapedRun {
            font_id: FontId(0),
            glyphs: Vec::new(),
        }];
        let mut x = px(0.);
        let mut chars = text.char_indices().peekable();
        while let Some((index, _)) = chars.next() {
            if rng.below(8) == 0 && chars.peek().is_some() {
                chars.next();
            }
            if rng.below(6) == 0 && !runs.last().unwrap().glyphs.is_empty() {
                runs.push(ShapedRun {
                    font_id: FontId(runs.len()),
                    glyphs: Vec::new(),
                });
            }
            runs.last_mut().unwrap().glyphs.push(ShapedGlyph {
                id: GlyphId(1),
                position: point(x, px(0.)),
                index,
                is_emoji: false,
            });
            x += px(ADVANCES[rng.below(ADVANCES.len())]);
        }
        LineLayout {
            font_size: px(16.),
            width: x,
            ascent: px(12.),
            descent: px(4.),
            runs,
            len: text.len(),
        }
    }

    #[test]
    fn wraps_like_the_glyph_walk() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut wrapped = 0;
        for _ in 0..400 {
            let mut text = String::new();
            for _ in 0..rng.below(24) {
                text.push_str(PIECES[rng.below(PIECES.len())]);
            }
            let layout = shape(&text, &mut rng);
            let points = WrapPoints::new(&layout, &text).expect("ordered glyphs");
            let mut width = px(0.);
            while width <= layout.width + px(10.) {
                for max_lines in [None, Some(1), Some(2), Some(3)] {
                    let walk = layout.compute_wrap_boundaries(&text, width, max_lines);
                    let fast = points.boundaries(&layout, width, max_lines);
                    assert_eq!(walk, fast, "{text:?} at {width:?}, {max_lines:?}");
                    wrapped += walk.len();
                }
                width += px(rng.below(9) as f32 + 0.5);
            }
        }
        assert!(wrapped > 10_000, "only {wrapped} wraps");
    }

    #[test]
    fn needs_the_walk_for_newlines_and_unordered_glyphs() {
        let mut rng = Rng(1);
        let text = "ab\ncd";
        assert!(WrapPoints::new(&shape(text, &mut rng), text).is_none());

        // a glyph placed left of the one before it, as a mark can be.
        let text = "abc";
        let glyph = |index, x| ShapedGlyph {
            id: GlyphId(1),
            position: point(px(x), px(0.)),
            index,
            is_emoji: false,
        };
        let layout = LineLayout {
            width: px(20.),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs: vec![glyph(0, 0.), glyph(1, 8.), glyph(2, 6.)],
            }],
            len: text.len(),
            ..LineLayout::default()
        };
        assert!(WrapPoints::new(&layout, text).is_none());
    }

    // the same comparison with CoreText's glyphs: kerning, ligatures,
    // marks, font fallback, and right-to-left runs.
    #[cfg(target_os = "macos")]
    #[test]
    fn wraps_like_the_glyph_walk_with_core_text() {
        use crate::{FontRun, MacTextSystem, PlatformTextSystem, font};

        let fonts = MacTextSystem::new();
        let font_ids = [
            fonts.font_id(&font("Helvetica")).unwrap(),
            fonts.font_id(&font("Menlo")).unwrap(),
        ];
        let texts = [
            "The quick brown fox jumps over the lazy dog, office affine fluffy.",
            "averyveryverylongwordthatneedsahardbreak   trailing   ",
            "你好世界，这是一个测试。日本語のテキストも折り返します。",
            "café naïve résumé e\u{301}e\u{301} Привет мир",
            "emoji 😀👩‍👩‍👧 flags 🇯🇵🇧🇷 mixed",
            "שלום עולם and مرحبا بالعالم mixed with English",
        ];
        let mut wrapped = 0;
        for text in texts {
            for font_id in font_ids {
                let runs = [FontRun {
                    len: text.len(),
                    font_id,
                }];
                let layout = fonts.layout_line(text, px(16.), &runs);
                let Some(points) = WrapPoints::new(&layout, text) else {
                    continue;
                };
                let mut width = px(0.);
                while width <= layout.width + px(10.) {
                    for max_lines in [None, Some(2)] {
                        let walk = layout.compute_wrap_boundaries(text, width, max_lines);
                        let fast = points.boundaries(&layout, width, max_lines);
                        assert_eq!(walk, fast, "{text:?} at {width:?}, {max_lines:?}");
                        wrapped += walk.len();
                    }
                    width += px(3.25);
                }
            }
        }
        assert!(wrapped > 1000, "only {wrapped} wraps");
    }
}
