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

    #[test]
    fn cached_widths_match_original_glyph_lookup_bit_for_bit() {
        let raw: Vec<_> = FILES
            .iter()
            .filter_map(|file| ttf_parser::Face::parse(file, 0).ok())
            .collect();
        assert_eq!(raw.len(), FILES.len());
        let ascii: String = (0u8..=127).map(char::from).collect();
        let long = "Wi ".repeat(10_000);
        let samples = [
            "",
            ascii.as_str(),
            "aé a\u{301} 東京 🦊 \u{10ffff}",
            "العربية Ελληνικά русский",
            "line\nend\r\t\0",
            long.as_str(),
        ];
        for weight in [Weight::Regular, Weight::Medium, Weight::Semibold] {
            for mono in [false, true] {
                for italic in [false, true] {
                    for size in [0., 9.25, 15., 64.] {
                        let font = Font {
                            size,
                            weight,
                            mono,
                            italic,
                        };
                        let face = &raw[face_of(font)];
                        let reference = |text: &str| {
                            let units = f32::from(face.units_per_em().max(1));
                            let advance: u32 = text
                                .chars()
                                .map(|c| {
                                    let glyph =
                                        face.glyph_index(c).unwrap_or(ttf_parser::GlyphId(0));
                                    u32::from(face.glyph_hor_advance(glyph).unwrap_or(0))
                                })
                                .sum();
                            advance as f32 * font.size / units
                        };
                        for c in 0u8..=127 {
                            let mut utf8 = [0; 4];
                            let text = char::from(c).encode_utf8(&mut utf8);
                            assert_eq!(
                                PlexMeasure.width(text, font).to_bits(),
                                reference(text).to_bits(),
                                "ASCII {c}, {font:?}"
                            );
                        }
                        for text in samples {
                            assert_eq!(
                                PlexMeasure.width(text, font).to_bits(),
                                reference(text).to_bits(),
                                "{text:?}, {font:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cold_ascii_table_is_shared_by_concurrent_measurements() {
        let cold = MeasuredFace {
            face: ttf_parser::Face::parse(FILES[0], 0).unwrap(),
            ascii: OnceLock::new(),
        };
        let barrier = std::sync::Barrier::new(8);
        let tables: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    s.spawn(|| {
                        barrier.wait();
                        cold.ascii()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(tables.iter().all(|t| std::ptr::eq(*t, tables[0])));
        for b in 0u8..128 {
            let c = char::from(b);
            let glyph = cold.face.glyph_index(c).unwrap_or(ttf_parser::GlyphId(0));
            assert_eq!(
                tables[0][usize::from(b)],
                cold.face.glyph_hor_advance(glyph).unwrap_or(0)
            );
        }
    }

    #[test]
    fn bundled_face_order_matches_measurement_slots() {
        let expect = [
            (false, false, 400),
            (false, false, 500),
            (false, false, 600),
            (false, true, 400),
            (true, false, 400),
            (true, false, 500),
        ];
        assert_eq!(faces().len(), expect.len());
        for (face, (mono, italic, weight)) in faces().iter().zip(expect) {
            assert_eq!(face.face.is_monospaced(), mono);
            assert_eq!(face.face.is_italic(), italic);
            assert_eq!(face.face.weight().to_number(), weight);
        }
    }
}
