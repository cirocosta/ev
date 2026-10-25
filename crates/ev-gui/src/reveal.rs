//! Text that fades in as it appears: the GPU works out each glyph's fade
//! from the time it appeared, so a frame that only advances fades draws
//! nothing anew.

use std::sync::OnceLock;
use std::time::Instant;

/// How long a glyph takes to fade in, in milliseconds.
pub const FADE_MS: u32 = 160;

/// Milliseconds since the first call, never 0: the clock glyphs are
/// stamped with and the shaders fade them by.
pub fn animation_clock() -> u32 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = *START.get_or_init(Instant::now);
    u32::try_from(start.elapsed().as_millis())
        .unwrap_or(u32::MAX)
        .max(1)
}

/// When each part of a text appeared: the byte offsets from which on the
/// text appeared at each time of [`animation_clock`], in order. Bytes
/// before the first offset, or that appeared longer than a fade ago, show
/// whole.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reveal(pub Vec<(usize, u32)>);

impl Reveal {
    /// When the byte at `offset` appeared, or 0 if it shows whole at `now`.
    pub fn born(&self, offset: usize, now: u32) -> u32 {
        let at = self.0.partition_point(|(start, _)| *start <= offset);
        match at.checked_sub(1).map(|at| self.0[at].1) {
            Some(born) if now.saturating_sub(born) < FADE_MS => born,
            _ => 0,
        }
    }

    /// Notes that the text grew to `len` bytes at `now`, from `before`, and
    /// forgets what has finished fading.
    pub fn grew(&mut self, before: usize, len: usize, now: u32) {
        self.0
            .retain(|(_, born)| now.saturating_sub(*born) < FADE_MS);
        if len > before {
            self.0.push((before, now));
        }
    }

    /// Whether any part of the text still fades at `now`.
    pub fn fading(&self, now: u32) -> bool {
        self.0
            .last()
            .is_some_and(|(_, born)| now.saturating_sub(*born) < FADE_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_fade_from_when_they_appeared_until_the_fade_ends() {
        let mut reveal = Reveal::default();
        reveal.grew(0, 10, 1000);
        reveal.grew(10, 25, 1050);
        assert_eq!(reveal.born(3, 1100), 1000);
        assert_eq!(reveal.born(10, 1100), 1050);
        assert_eq!(reveal.born(24, 1100), 1050);
        // the first part has finished, the second has not.
        assert_eq!(reveal.born(3, 1000 + FADE_MS), 0);
        assert_eq!(reveal.born(12, 1000 + FADE_MS), 1050);
        assert!(reveal.fading(1050 + FADE_MS - 1));
        assert!(!reveal.fading(1050 + FADE_MS));
        // growing later forgets finished parts.
        reveal.grew(25, 30, 1050 + FADE_MS);
        assert_eq!(reveal.0, vec![(25, 1050 + FADE_MS)]);
        assert_eq!(reveal.born(3, 1050 + FADE_MS), 0);
    }
}
