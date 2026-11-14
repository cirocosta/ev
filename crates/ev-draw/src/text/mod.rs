//! Text: shaping and line breaking.

/// A font a [`Shaper`] knows, by an id it chose.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontId(pub u16);
