//! The viewer's bundled faces (IBM Plex Sans and Mono), for measuring the
//! text of a diagram and for drawing it: the layout must fit the fonts the
//! rasterizer draws with.
//!
//! The files live in `ev-fonts`, shared with `ev-visuals`, which
//! draws SVG text with them.

use std::sync::{Arc, OnceLock};

use ev_mermaid::{Font, Measure, Weight};
use resvg::usvg::fontdb;

/// Sans regular, medium, semibold, italic; mono regular, medium.
const FILES: [&[u8]; 6] = [
    ev_fonts::SANS_REGULAR,
    ev_fonts::SANS_MEDIUM,
    ev_fonts::SANS_SEMIBOLD,
    ev_fonts::SANS_ITALIC,
    ev_fonts::MONO_REGULAR,
    ev_fonts::MONO_MEDIUM,
];

pub(crate) const SANS: &str = "IBM Plex Sans";
pub(crate) const MONO: &str = "IBM Plex Mono";

/// The font database the rasterizer draws text with.
pub(crate) fn database() -> Arc<fontdb::Database> {
    static DATABASE: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
    DATABASE
        .get_or_init(|| {
            let mut db = fontdb::Database::new();
            for file in FILES {
                // the bundled bytes are borrowed, not copied
                db.load_font_source(fontdb::Source::Binary(Arc::new(file)));
            }
            db.set_sans_serif_family(SANS);
            db.set_serif_family(SANS);
            db.set_monospace_family(MONO);
            Arc::new(db)
        })
        .clone()
}

struct MeasuredFace {
    face: ttf_parser::Face<'static>,
    // Fixed bundled font: a bounded, immutable table of exact glyph advances.
    ascii: OnceLock<[u16; 128]>,
}

fn faces() -> &'static [MeasuredFace] {
    static FACES: OnceLock<Vec<MeasuredFace>> = OnceLock::new();
    FACES.get_or_init(|| {
        FILES
            .iter()
            .filter_map(|file| ttf_parser::Face::parse(file, 0).ok())
            .map(|face| MeasuredFace {
                face,
                ascii: OnceLock::new(),
            })
            .collect()
    })
}

/// Measures text in the bundled faces: the sum of the glyphs' advances.
/// Kerning is not applied, which differs from drawn text by a fraction of
/// a point over a label.
#[derive(Copy, Clone, Debug, Default)]
pub struct PlexMeasure;

fn face_of(font: Font) -> usize {
    match (font.mono, font.italic, font.weight) {
        (true, _, Weight::Regular) => 4,
        (true, _, _) => 5,
        (false, true, _) => 3,
        (false, false, Weight::Regular) => 0,
        (false, false, Weight::Medium) => 1,
        (false, false, Weight::Semibold) => 2,
    }
}

fn glyph_advance(face: &ttf_parser::Face<'_>, c: char) -> u16 {
    let glyph = face.glyph_index(c).unwrap_or(ttf_parser::GlyphId(0));
    face.glyph_hor_advance(glyph).unwrap_or(0)
}

impl MeasuredFace {
    fn ascii(&self) -> &[u16; 128] {
        self.ascii.get_or_init(|| {
            std::array::from_fn(|i| glyph_advance(&self.face, char::from(u8::try_from(i).unwrap())))
        })
    }
}

impl Measure for PlexMeasure {
    fn width(&self, text: &str, font: Font) -> f32 {
        let Some(face) = faces().get(face_of(font)) else {
            // the faces failed to parse: a plain estimate keeps layout going
            return text.chars().count() as f32 * font.size * 0.56;
        };
        let units = f32::from(face.face.units_per_em().max(1));
        let ascii = face.ascii();
        let advance: u32 = if text.is_ascii() {
            text.bytes().map(|b| u32::from(ascii[usize::from(b)])).sum()
        } else {
            text.chars()
                .map(|c| {
                    u32::from(if c.is_ascii() {
                        ascii[c as usize]
                    } else {
                        glyph_advance(&face.face, c)
                    })
                })
                .sum()
        };
        advance as f32 * font.size / units
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_scale_with_size_and_mono_is_fixed_pitch() {
        let sans = Font::sans(10.0, Weight::Regular);
        let w10 = PlexMeasure.width("Hello, world", sans);
        let w20 = PlexMeasure.width("Hello, world", Font { size: 20.0, ..sans });
        assert!(w10 > 40.0 && w10 < 90.0, "{w10}");
        assert!((w20 - 2.0 * w10).abs() < 0.01);
        let mono = Font { mono: true, ..sans };
        let (a, b) = (
            PlexMeasure.width("iiii", mono),
            PlexMeasure.width("WWWW", mono),
        );
        assert!((a - b).abs() < 0.01, "monospace: {a} {b}");
        assert!(PlexMeasure.width("iiii", sans) < PlexMeasure.width("WWWW", sans));
        assert!(PlexMeasure.width("", sans).abs() < f32::EPSILON);
    }
}
