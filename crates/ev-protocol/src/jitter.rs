//! Jitter for periods and backoffs. Clients and sessions that start or
//! lose their connections in the same instant, as when a server restarts,
//! would otherwise act together at every fixed step from then on.

use std::hash::{BuildHasher as _, Hasher as _};
use std::time::Duration;

/// A source of jittered delays: one splitmix64 step per delay, with no
/// allocation or system call. It is not for secrets.
#[derive(Debug)]
pub struct Jitter(u64);

impl Jitter {
    /// A source that differs from every other one, in this process and in
    /// others: its seed comes from the random keys the standard library
    /// gives each hash map. A thread asks the system for its keys once, so
    /// only the first source a thread makes costs a system call.
    pub fn new() -> Self {
        Self(
            std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish(),
        )
    }

    /// A source whose delays depend on `seed` alone, for tests.
    pub const fn seeded(seed: u64) -> Self {
        Self(seed)
    }

    /// A delay in `[d / 2, d)`, for a period that must not run past `d`,
    /// such as a keep-alive its reader times out on. The lower bound is
    /// rounded down to a nanosecond; a `d` of zero gives zero.
    pub fn at_most(&mut self, d: Duration) -> Duration {
        let half = d / 2;
        half + self.below(d.saturating_sub(half))
    }

    /// A delay in `[d, 2 * d)`, for a backoff that must not go under `d`.
    /// A `d` of zero gives zero.
    pub fn at_least(&mut self, d: Duration) -> Duration {
        d.saturating_add(self.below(d))
    }

    /// A delay in `[0, span)`, or zero for an empty span.
    fn below(&mut self, span: Duration) -> Duration {
        // a span past 584 years is jittered by at most that much.
        let nanos = u64::try_from(span.as_nanos()).unwrap_or(u64::MAX);
        // the high half of the product is uniform below `nanos`, without
        // a division.
        let scaled = (u128::from(self.next()) * u128::from(nanos)) >> 64;
        Duration::from_nanos(u64::try_from(scaled).unwrap_or(u64::MAX))
    }

    /// The next value of splitmix64, which gives unrelated values from
    /// seeds as close as one apart.
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

impl Default for Jitter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::Jitter;
    use std::time::Duration;

    const SECOND: Duration = Duration::from_secs(1);

    /// How many of `delays` fall in each tenth of `[from, from + width)`.
    fn tenths(delays: &[Duration], from: Duration, width: Duration) -> [usize; 10] {
        let mut counts = [0; 10];
        for delay in delays {
            let at = delay.saturating_sub(from).as_nanos() * 10 / width.as_nanos();
            counts[usize::try_from(at).unwrap()] += 1;
        }
        counts
    }

    #[test]
    fn a_period_stays_in_its_upper_half() {
        let mut jitter = Jitter::seeded(7);
        let delays: Vec<_> = (0..10_000).map(|_| jitter.at_most(SECOND)).collect();
        assert!(delays.iter().all(|d| (SECOND / 2..SECOND).contains(d)));
        // the draws reach both ends of the range and fill it evenly.
        assert!(*delays.iter().min().unwrap() < Duration::from_millis(501));
        assert!(*delays.iter().max().unwrap() > Duration::from_millis(999));
        let counts = tenths(&delays, SECOND / 2, SECOND / 2);
        assert!(counts.iter().all(|n| (900..1100).contains(n)), "{counts:?}");
    }

    #[test]
    fn a_backoff_stays_between_its_floor_and_twice_it() {
        let mut jitter = Jitter::seeded(7);
        let delays: Vec<_> = (0..10_000).map(|_| jitter.at_least(SECOND)).collect();
        assert!(delays.iter().all(|d| (SECOND..2 * SECOND).contains(d)));
        assert!(*delays.iter().min().unwrap() < Duration::from_millis(1001));
        assert!(*delays.iter().max().unwrap() > Duration::from_millis(1999));
        let counts = tenths(&delays, SECOND, SECOND);
        assert!(counts.iter().all(|n| (900..1100).contains(n)), "{counts:?}");
    }

    /// Sources whose seeds are one apart, as followers numbered in a
    /// test are, still draw apart from their first delay on.
    #[test]
    fn neighboring_seeds_draw_apart() {
        let delays: Vec<_> = (0..1000)
            .map(|seed| Jitter::seeded(seed).at_least(SECOND))
            .collect();
        let counts = tenths(&delays, SECOND, SECOND);
        assert!(counts.iter().all(|n| (70..130).contains(n)), "{counts:?}");
    }

    #[test]
    fn zero_and_one_unit_intervals_keep_their_bounds() {
        let mut jitter = Jitter::seeded(7);
        let unit = Duration::from_nanos(1);
        for _ in 0..100 {
            assert_eq!(jitter.at_most(Duration::ZERO), Duration::ZERO);
            assert_eq!(jitter.at_least(Duration::ZERO), Duration::ZERO);
            // [0, 1) and [1, 2) nanoseconds hold one value each.
            assert_eq!(jitter.at_most(unit), Duration::ZERO);
            assert_eq!(jitter.at_least(unit), unit);
            // an odd interval rounds its lower bound down.
            assert!((unit..3 * unit).contains(&jitter.at_most(3 * unit)));
            assert!((2 * unit..4 * unit).contains(&jitter.at_least(2 * unit)));
        }
    }

    #[test]
    fn the_longest_intervals_do_not_overflow() {
        let mut jitter = Jitter::seeded(7);
        for _ in 0..100 {
            assert!(jitter.at_most(Duration::MAX) >= Duration::MAX / 2);
            assert!(jitter.at_least(Duration::MAX) >= Duration::MAX / 2);
        }
    }

    #[test]
    fn a_seed_fixes_the_delays_and_new_sources_differ() {
        let draw =
            |mut jitter: Jitter| -> Vec<_> { (0..8).map(|_| jitter.at_least(SECOND)).collect() };
        assert_eq!(draw(Jitter::seeded(42)), draw(Jitter::seeded(42)));
        assert_ne!(draw(Jitter::seeded(42)), draw(Jitter::seeded(43)));
        assert_ne!(draw(Jitter::new()), draw(Jitter::new()));
    }
}
