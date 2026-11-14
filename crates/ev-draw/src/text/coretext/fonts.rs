//! The font table: requests resolved through CoreText, fonts that
//! CoreText chose for fallback, and sized copies of both.

use std::ptr::{self, NonNull};

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CGFloat, Type};
use objc2_core_text::{
    CTFont, CTFontDescriptor, CTFontSymbolicTraits, CTFontUIFontType, kCTFontAttributeName,
    kCTFontFamilyNameAttribute, kCTFontSymbolicTrait, kCTFontTraitsAttribute, kCTFontWeightTrait,
};
use parking_lot::RwLock;
use rustc_hash::FxHashMap;

use crate::text::{FontId, FontMetrics, LineMetrics};

/// The size fonts are kept at; copies for other sizes derive from it.
const REF_SIZE: CGFloat = 16.0;
/// Sized copies kept; the cache starts over when it is full, which is
/// cheap because a copy takes microseconds and a UI uses a few sizes.
const MAX_SIZED: usize = 1024;
/// Run fonts remembered by address; same policy.
const MAX_SEEN: usize = 2048;
/// The key CoreText's private design trait uses (what `AppKit` sets for the
/// monospaced system font), with its value for SF Mono.
const DESIGN_KEY: &str = "NSCTFontUIFontDesignTrait";
const DESIGN_MONO: &str = "NSCTFontUIFontDesignMonospaced";

/// A font at one size with what shaping and drawing need from it.
#[derive(Clone)]
pub(super) struct Sized {
    pub font: CFRetained<CTFont>,
    /// `{kCTFontAttributeName: font}`, made once so shaping does not.
    pub attrs: CFRetained<CFDictionary>,
    /// Glyphs carry their own colors (emoji).
    pub color: bool,
}

struct Entry {
    /// At `REF_SIZE`.
    font: CFRetained<CTFont>,
    metrics: FontMetrics,
    lines: LineMetrics,
    color: bool,
}

#[derive(Default)]
struct Table {
    entries: Vec<Entry>,
    /// family -> (weight, italic, id) for the requests made so far.
    requests: FxHashMap<Box<str>, Vec<(u16, bool, FontId)>>,
    /// Fonts at `REF_SIZE` by CoreText's own equality, so two requests for
    /// one font, or a fallback seen twice, share an id.
    by_font: FxHashMap<CFRetained<CTFont>, FontId>,
    /// Run fonts by address, to skip the comparison above. Each is
    /// retained so its address stays unique.
    seen: FxHashMap<usize, (FontId, CFRetained<CTFont>)>,
}

/// Every font a shaper knows. Not `Sync` by itself: see the impl on
/// `CoreTextShaper`.
pub(super) struct Fonts {
    table: RwLock<Table>,
    sized: RwLock<FxHashMap<(u16, u32), Sized>>,
}

impl Fonts {
    /// A table whose font 0 is the regular system UI font, the fallback
    /// for every unknown id.
    pub fn new() -> Self {
        let fonts = Self {
            table: RwLock::new(Table::default()),
            sized: RwLock::new(FxHashMap::default()),
        };
        let system = resolve("system-ui", 400, false);
        register(&mut fonts.table.write(), system);
        fonts
    }

    pub fn font(&self, family: &str, weight: u16, italic: bool) -> FontId {
        if let Some(id) = self.lookup(family, weight, italic) {
            return id;
        }
        // CoreText runs outside the lock; a racing thread may do the same
        // work, and the first to insert wins.
        let font = resolve(family, weight, italic);
        let mut table = self.table.write();
        if let Some(&(_, _, id)) = table
            .requests
            .get(family)
            .and_then(|v| v.iter().find(|r| r.0 == weight && r.1 == italic))
        {
            return id;
        }
        let id = register(&mut table, font);
        table
            .requests
            .entry(family.into())
            .or_default()
            .push((weight, italic, id));
        id
    }

    fn lookup(&self, family: &str, weight: u16, italic: bool) -> Option<FontId> {
        let table = self.table.read();
        let found = table.requests.get(family)?;
        found
            .iter()
            .find(|r| r.0 == weight && r.1 == italic)
            .map(|r| r.2)
    }

    pub fn line_metrics(&self, id: FontId) -> LineMetrics {
        let table = self.table.read();
        let entry = table
            .entries
            .get(usize::from(id.0))
            .or(table.entries.first());
        entry.map_or_else(|| LineMetrics::derived(self.metrics(id)), |e| e.lines)
    }

    pub fn metrics(&self, id: FontId) -> FontMetrics {
        let table = self.table.read();
        let entry = table
            .entries
            .get(usize::from(id.0))
            .or(table.entries.first());
        entry.map_or(
            FontMetrics {
                ascent: 0.0,
                descent: 0.0,
                line_gap: 0.0,
            },
            |e| e.metrics,
        )
    }

    /// The font `id` at `size` (pixels). An unknown id gives font 0.
    pub fn sized(&self, id: FontId, size: f32) -> Sized {
        // CoreText reads a size of 0 as "keep the font's own size", which
        // would draw text the caller meant to hide at 16 px
        let size = if size.is_finite() && size > 0.0 {
            size
        } else {
            0.01
        };
        let key = (id.0, size.to_bits());
        if let Some(found) = self.sized.read().get(&key) {
            return found.clone();
        }
        let base = {
            let table = self.table.read();
            let entry = table
                .entries
                .get(usize::from(id.0))
                .or(table.entries.first());
            // an empty table cannot happen after `new`
            entry.map(|e| (e.font.clone(), e.color))
        };
        let (font, color) = base.unwrap_or_else(|| (resolve("system-ui", 400, false), false));
        // SAFETY: a null matrix and no descriptor ask for no change besides
        // the size.
        let copy = unsafe { font.copy_with_attributes(CGFloat::from(size), ptr::null(), None) };
        let made = Sized {
            attrs: attributes(&copy),
            font: copy,
            color,
        };
        {
            let mut sized = self.sized.write();
            if sized.len() >= MAX_SIZED {
                sized.clear();
            }
            sized.insert(key, made.clone());
        }
        // let shaping recognize this font by address
        let mut table = self.table.write();
        remember(&mut table, id, &made.font);
        made
    }

    /// The id for the font CoreText used for a run. Fallback fonts
    /// register on first sight.
    pub fn identify(&self, font: &CTFont) -> FontId {
        let address = ptr::from_ref(font) as usize;
        if let Some(&(id, _)) = self.table.read().seen.get(&address) {
            return id;
        }
        // SAFETY: `font` is a live CTFont, and a null matrix and no
        // descriptor keep everything but the size.
        let normal = unsafe { font.copy_with_attributes(REF_SIZE, ptr::null(), None) };
        let mut table = self.table.write();
        let id = match table.by_font.get(&normal) {
            Some(&id) => id,
            None => register(&mut table, normal),
        };
        remember(&mut table, id, font);
        id
    }
}

/// Keeps `font` retained and findable by address.
fn remember(table: &mut Table, id: FontId, font: &CTFont) {
    if table.seen.len() >= MAX_SEEN {
        table.seen.clear();
    }
    let address = ptr::from_ref(font) as usize;
    // SAFETY: `font` is a live CTFont borrowed from a retained reference.
    let kept = unsafe { CFRetained::retain(NonNull::from(font)) };
    table.seen.insert(address, (id, kept));
}

/// Adds a font at `REF_SIZE`, or finds it. A full table (65536 fonts)
/// answers font 0.
fn register(table: &mut Table, font: CFRetained<CTFont>) -> FontId {
    if let Some(&id) = table.by_font.get(&font) {
        return id;
    }
    let Ok(index) = u16::try_from(table.entries.len()) else {
        return FontId(0);
    };
    let id = FontId(index);
    // SAFETY: these read-only metric queries take a live font.
    let (ascent, descent, leading, traits, underline, thickness, x_height) = unsafe {
        (
            font.ascent(),
            font.descent(),
            font.leading(),
            font.symbolic_traits(),
            font.underline_position(),
            font.underline_thickness(),
            font.x_height(),
        )
    };
    #[allow(clippy::cast_possible_truncation)] // metrics are small
    let per_unit = |v: CGFloat| (v / REF_SIZE) as f32;
    let metrics = FontMetrics {
        ascent: per_unit(ascent),
        descent: per_unit(descent),
        line_gap: per_unit(leading),
    };
    // CoreText's underline position is the stroke's center, negative below
    // the baseline; a font without the numbers gets the derived ones
    let thick = per_unit(thickness);
    let lines = if thick > 0.0 {
        LineMetrics {
            underline_position: -per_unit(underline) - thick / 2.0,
            underline_thickness: thick,
            strike_position: if x_height > 0.0 {
                per_unit(x_height) / 2.0
            } else {
                metrics.ascent * 0.3
            },
            strike_thickness: thick,
        }
    } else {
        LineMetrics::derived(metrics)
    };
    table.entries.push(Entry {
        metrics,
        lines,
        color: traits.contains(CTFontSymbolicTraits::ColorGlyphsTrait),
        font: font.clone(),
    });
    table.by_font.insert(font, id);
    id
}

fn attributes(font: &CTFont) -> CFRetained<CFDictionary> {
    // SAFETY: the key is CoreText's own constant and the value a CTFont,
    // which is what the attribute documents.
    let key = unsafe { kCTFontAttributeName };
    CFDictionary::<CFString, CFType>::from_slices(&[key], &[font.as_ref()])
        .as_opaque()
        .retain()
}

/// The CoreText weight trait for a CSS weight: the values `AppKit`'s
/// `NSFontWeight` constants have for the hundreds, in between linearly.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0.0..=8.0 after the clamp
fn weight_trait(weight: u16) -> CGFloat {
    const TABLE: [CGFloat; 9] = [-0.8, -0.6, -0.4, 0.0, 0.23, 0.3, 0.4, 0.56, 0.62];
    let w = CGFloat::from(weight.clamp(100, 900) - 100) / 100.0;
    let low = w.floor();
    let index = low as usize;
    let next = TABLE[(index + 1).min(8)];
    TABLE[index] + (next - TABLE[index]) * (w - low)
}

/// A font for a request, at `REF_SIZE`. Never fails: whatever cannot be
/// resolved becomes the system UI font, and then Helvetica.
fn resolve(family: &str, weight: u16, italic: bool) -> CFRetained<CTFont> {
    match family {
        "system-ui" => system(weight, italic, false),
        "ui-monospace" => system(weight, italic, true),
        _ => named(family, weight, italic).unwrap_or_else(|| system(weight, italic, false)),
    }
}

fn traits_attributes(
    weight: u16,
    italic: bool,
    extra: Option<(&CFString, &CFString)>,
) -> CFRetained<CFDictionary<CFString, CFType>> {
    // SAFETY: CoreText's own constants.
    let (weight_key, symbolic_key) = unsafe { (kCTFontWeightTrait, kCTFontSymbolicTrait) };
    let weight = CFNumber::new_f64(weight_trait(weight));
    let symbolic = CFNumber::new_i32(i32::from(italic));
    let mut keys = vec![weight_key];
    let mut values: Vec<&CFType> = vec![weight.as_ref()];
    if italic {
        keys.push(symbolic_key);
        values.push(symbolic.as_ref());
    }
    if let Some((key, value)) = extra {
        keys.push(key);
        values.push(value.as_ref());
    }
    CFDictionary::<CFString, CFType>::from_slices(&keys, &values)
}

/// The system UI font (or its monospaced design) at a weight and slant.
fn system(weight: u16, italic: bool, mono: bool) -> CFRetained<CTFont> {
    // SAFETY: plain CoreText constructors; a null matrix means identity.
    unsafe {
        let Some(base) = CTFont::new_ui_font_for_language(CTFontUIFontType::System, REF_SIZE, None)
        else {
            return CTFont::with_name(&CFString::from_str("Helvetica"), REF_SIZE, ptr::null());
        };
        let key = CFString::from_str(DESIGN_KEY);
        let design = CFString::from_str(DESIGN_MONO);
        let extra = mono.then_some((&*key, &*design));
        let traits = traits_attributes(weight, italic, extra);
        let attrs = CFDictionary::<CFString, CFType>::from_slices(
            &[kCTFontTraitsAttribute],
            &[traits.as_ref()],
        );
        let descriptor = base
            .font_descriptor()
            .copy_with_attributes(attrs.as_opaque());
        CTFont::with_font_descriptor(&descriptor, REF_SIZE, ptr::null())
    }
}

/// A font from a family name, when CoreText knows the family: it answers
/// an unknown name with a default font, which this detects by name.
fn named(family: &str, weight: u16, italic: bool) -> Option<CFRetained<CTFont>> {
    let name = CFString::from_str(family);
    // SAFETY: CoreText's own constants and plain constructors.
    let font = unsafe {
        let mut keys = vec![kCTFontFamilyNameAttribute];
        let traits = traits_attributes(weight, italic, None);
        let mut values: Vec<&CFType> = vec![name.as_ref()];
        if weight != 400 || italic {
            keys.push(kCTFontTraitsAttribute);
            values.push(traits.as_ref());
        }
        let attrs = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
        let descriptor = CTFontDescriptor::with_attributes(attrs.as_opaque());
        CTFont::with_font_descriptor(&descriptor, REF_SIZE, ptr::null())
    };
    // SAFETY: read-only name queries on a live font.
    let (found_family, found_name) = unsafe { (font.family_name(), font.post_script_name()) };
    let wanted = family.to_lowercase();
    let known = found_family.to_string().to_lowercase() == wanted
        || found_name.to_string().to_lowercase() == wanted;
    known.then_some(font)
}

#[cfg(test)]
mod tests {
    use super::weight_trait;

    #[test]
    fn weights_map_like_appkit() {
        assert!((weight_trait(400) - 0.0).abs() < 1e-9);
        assert!((weight_trait(700) - 0.4).abs() < 1e-9);
        assert!((weight_trait(450) - 0.115).abs() < 1e-9);
        assert!((weight_trait(0) - -0.8).abs() < 1e-9);
        assert!((weight_trait(2000) - 0.62).abs() < 1e-9);
    }
}
