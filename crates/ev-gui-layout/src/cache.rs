//! Each node remembers the sizes it computed for the inputs it was asked
//! with, so a parent measuring it several ways lays its subtree out once
//! per distinct question.

use crate::geom::{AvailableSpace, Size};
use crate::{LayoutOutput, RunMode};

/// One remembered answer. Known sizes are NaN for unknown, available
/// space keeps its kind in `kinds`, so an entry is 28 bytes, not 48.
#[derive(Copy, Clone, Debug)]
struct Key {
    known: [f32; 2],
    avail: [f32; 2],
    /// bits 0-1: width kind, 2-3: height kind (0 definite, 1 min, 2 max);
    /// bit 4: width known, bit 5: height known.
    kinds: u8,
}

const KNOWN_W: u8 = 1 << 4;
const KNOWN_H: u8 = 1 << 5;

impl Key {
    #[inline]
    fn new(known: Size<Option<f32>>, avail: Size<AvailableSpace>) -> Self {
        let space = |space: AvailableSpace| match space {
            AvailableSpace::Definite(value) => (value, 0),
            AvailableSpace::MinContent => (0., 1),
            AvailableSpace::MaxContent => (0., 2),
        };
        let (aw, kw) = space(avail.width);
        let (ah, kh) = space(avail.height);
        let mut kinds = kw | (kh << 2);
        if known.width.is_some() {
            kinds |= KNOWN_W;
        }
        if known.height.is_some() {
            kinds |= KNOWN_H;
        }
        Key {
            known: [
                known.width.unwrap_or(f32::NAN),
                known.height.unwrap_or(f32::NAN),
            ],
            avail: [aw, ah],
            kinds,
        }
    }

    /// Whether this entry answers `query`: each known size matches the
    /// entry's input or its result, and each unknown one was asked with
    /// roughly the same available space.
    #[inline]
    fn answers(&self, query: &Key, size: Size<f32>) -> bool {
        let axis = |i: usize, known_bit: u8, shift: u8, result: f32| {
            if query.kinds & known_bit != 0 {
                let q = query.known[i];
                (self.kinds & known_bit != 0 && self.known[i] == q) || q == result
            } else {
                self.kinds & known_bit == 0 && {
                    let kq = (query.kinds >> shift) & 3;
                    let ke = (self.kinds >> shift) & 3;
                    kq == ke && (kq != 0 || (self.avail[i] - query.avail[i]).abs() < f32::EPSILON)
                }
            }
        };
        axis(0, KNOWN_W, 0, size.width) && axis(1, KNOWN_H, 2, size.height)
    }

    #[inline]
    fn slot(&self) -> usize {
        let known_w = self.kinds & KNOWN_W != 0;
        let known_h = self.kinds & KNOWN_H != 0;
        let min_w = (self.kinds & 3) == 1;
        let min_h = ((self.kinds >> 2) & 3) == 1;
        match (known_w, known_h) {
            (true, true) => 0,
            (true, false) => 1 + usize::from(min_h),
            (false, true) => 3 + usize::from(min_w),
            (false, false) => 5 + usize::from(min_h) + 2 * usize::from(min_w),
        }
    }
}

const SLOTS: usize = 9;

#[derive(Copy, Clone, Debug)]
pub(crate) struct Cache {
    final_key: Key,
    final_output: LayoutOutput,
    measured: [(Key, Size<f32>); SLOTS],
    /// bit i: measure slot i is filled; bit 15: the final entry is.
    filled: u16,
}

const FINAL: u16 = 1 << 15;

impl Default for Cache {
    fn default() -> Self {
        let key = Key {
            known: [0.; 2],
            avail: [0.; 2],
            kinds: 0,
        };
        Cache {
            final_key: key,
            final_output: LayoutOutput::HIDDEN,
            measured: [(key, Size::ZERO); SLOTS],
            filled: 0,
        }
    }
}

impl Cache {
    #[inline]
    pub(crate) fn get(
        &self,
        known: Size<Option<f32>>,
        avail: Size<AvailableSpace>,
        mode: RunMode,
    ) -> Option<LayoutOutput> {
        if self.filled == 0 {
            return None;
        }
        let query = Key::new(known, avail);
        match mode {
            RunMode::PerformLayout => (self.filled & FINAL != 0
                && self.final_key.answers(&query, self.final_output.size))
            .then_some(self.final_output),
            RunMode::ComputeSize => {
                let mut filled = self.filled & !FINAL;
                while filled != 0 {
                    let i = filled.trailing_zeros() as usize;
                    filled &= filled - 1;
                    let (key, size) = &self.measured[i];
                    if key.answers(&query, *size) {
                        return Some(LayoutOutput::from_outer_size(*size));
                    }
                }
                None
            }
            RunMode::PerformHiddenLayout => None,
        }
    }

    #[inline]
    pub(crate) fn store(
        &mut self,
        known: Size<Option<f32>>,
        avail: Size<AvailableSpace>,
        mode: RunMode,
        output: LayoutOutput,
    ) {
        let key = Key::new(known, avail);
        match mode {
            RunMode::PerformLayout => {
                self.final_key = key;
                self.final_output = output;
                self.filled |= FINAL;
            }
            RunMode::ComputeSize => {
                let slot = key.slot();
                self.measured[slot] = (key, output.size);
                self.filled |= 1 << slot;
            }
            RunMode::PerformHiddenLayout => {}
        }
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.filled = 0;
    }
}
