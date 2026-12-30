//! Tracks and levels for the pieces of edges that cross one gap between
//! ranks. Ported from `assignTracks` in Pele's `src/layout/layered.ts`
//! (MIT, see NOTICE).

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::items_after_statements,
    clippy::too_many_lines
)] // a numeric port of typed-array code

use std::collections::BTreeMap;

use super::layered::{IN_LINE, ease};

const LEVEL_LEAD: f64 = 12.;
const LEVEL_CLEAR: f64 = 8.;
const LEVEL_TOUCH: f64 = 4.;
const CROSSED_SLOPE: f64 = 0.5;
const MAX_WEIGHED: usize = 400;
const SAMPLES: usize = 16;

/// The pieces of edges that each cross one gap: where they leave the
/// rank above and reach the one below, the rank above, the bend they end
/// at (none at the edge's last node), and the track they run on (-1 for
/// none). `levels` is how many tracks a piece's group takes; `wide`
/// marks pieces that run far across.
#[derive(Debug, Default)]
pub struct Pieces {
    pub from: Vec<f64>,
    pub to: Vec<f64>,
    pub rank: Vec<usize>,
    pub lower: Vec<Option<usize>>,
    pub track: Vec<i32>,
    pub levels: Vec<i32>,
    pub wide: Vec<bool>,
}

impl Pieces {
    pub fn push(&mut self, from: f64, to: f64, rank: usize, lower: Option<usize>) {
        self.from.push(from);
        self.to.push(to);
        self.rank.push(rank);
        self.lower.push(lower);
    }
}

struct Spans<'a> {
    from: &'a [f64],
    to: &'a [f64],
    lo: Vec<f64>,
    hi: Vec<f64>,
}

impl Spans<'_> {
    fn within(&self, x: f64, k: usize) -> u32 {
        u32::from(x >= self.lo[k] - IN_LINE && x <= self.hi[k] + IN_LINE)
    }

    fn mates(&self, a: usize, b: usize) -> bool {
        (self.from[a] - self.from[b]).abs() < IN_LINE || (self.to[a] - self.to[b]).abs() < IN_LINE
    }

    fn overlap(&self, a: usize, b: usize) -> bool {
        self.lo[a] < self.hi[b] - IN_LINE && self.lo[b] < self.hi[a] - IN_LINE
    }

    fn clash(&self, a: usize, b: usize) -> bool {
        self.overlap(a, b) && !self.mates(a, b)
    }

    fn meet(&self, a: usize, b: usize) -> bool {
        // Overlapping spans contain an endpoint; disjoint spans can only
        // meet at their nearest endpoints. Preserve both directions of
        // the padding comparison (rounding can differ at the boundary).
        let (alo, ahi) = (self.lo[a], self.hi[a]);
        let (blo, bhi) = (self.lo[b], self.hi[b]);
        (ahi >= blo - IN_LINE || blo <= ahi + IN_LINE)
            && (bhi >= alo - IN_LINE || alo <= bhi + IN_LINE)
    }

    fn crossings(&self, a: usize, b: usize) -> u32 {
        self.within(self.to[a], b) + self.within(self.from[b], a)
    }

    fn reach(&self, k: usize) -> f64 {
        self.hi[k] - self.lo[k]
    }
}

/// Gives the pieces of one gap in `list` their levels, counted from
/// the first of their group, and each the number of levels its group
/// takes.
fn lay(s: &Spans<'_>, list: &mut [usize], track: &mut [i32], levels: &mut [i32]) {
    // the pieces that reach furthest go first, so that those of one fan
    // nest.
    list.sort_by(|&a, &b| {
        s.reach(b)
            .total_cmp(&s.reach(a))
            .then(s.lo[a].total_cmp(&s.lo[b]))
            .then(a.cmp(&b))
    });
    let count = list.len();
    let mut above: Vec<Vec<usize>> = vec![Vec::new(); count];
    let mut group: Vec<usize> = (0..count).collect();
    fn find(group: &mut [usize], mut i: usize) -> usize {
        while group[i] != i {
            group[i] = group[group[i]];
            i = group[i];
        }
        i
    }
    // Keep positions in the sorted list rather than reverse-mapping piece IDs.
    let mut sequence: Vec<usize> = (0..count).collect();
    if count <= MAX_WEIGHED {
        let mut waiting = vec![0i32; count];
        let mut after: Vec<Vec<usize>> = vec![Vec::new(); count];
        for i in 0..count {
            for j in i + 1..count {
                let (a, b) = (list[i], list[j]);
                if !s.meet(a, b) {
                    continue;
                }
                let root = find(&mut group, j);
                let own = find(&mut group, i);
                group[own] = root;
                let ab = s.crossings(a, b);
                let ba = s.crossings(b, a);
                if ab == ba {
                    continue;
                }
                let (first, second) = if ab < ba { (i, j) } else { (j, i) };
                above[second].push(first);
                after[first].push(second);
                waiting[second] += 1;
            }
        }
        let mut placed = vec![false; count];
        let mut result = Vec::with_capacity(count);
        for _ in 0..count {
            let mut pick: Option<usize> = None;
            for i in 0..count {
                if placed[i] {
                    continue;
                }
                if pick.is_none_or(|p| waiting[i] < waiting[p]) {
                    pick = Some(i);
                }
                if waiting[i] == 0 {
                    break;
                }
            }
            let pick = pick.unwrap_or_default();
            placed[pick] = true;
            result.push(pick);
            for &j in &after[pick] {
                waiting[j] -= 1;
            }
        }
        sequence = result;
    }
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for &position in &sequence {
        let k = list[position];
        let mut t = 0i32;
        for &i in &above[position] {
            if track[list[i]] >= t {
                t = track[list[i]] + 1;
            }
        }
        loop {
            let tu = t as usize;
            if rows.len() <= tu {
                rows.resize(tu + 1, Vec::new());
            }
            if rows[tu].iter().all(|&other| !s.clash(k, other)) {
                rows[tu].push(k);
                break;
            }
            t += 1;
        }
        track[k] = t;
    }
    // Union-find roots are dense list positions too.
    let mut bounds = vec![(i32::MAX, i32::MIN); count];
    for (i, &k) in list.iter().enumerate() {
        let root = find(&mut group, i);
        let (first, last) = &mut bounds[root];
        *first = (*first).min(track[k]);
        *last = (*last).max(track[k]);
    }
    for (i, &k) in list.iter().enumerate() {
        let root = find(&mut group, i);
        let (first, last) = bounds[root];
        levels[k] = last - first + 1;
        track[k] -= first;
    }
}

/// Samples piece `k` as a plain S across a gap `h` high.
fn sample(s: &Spans<'_>, k: usize, h: f64, out: &mut [f64]) {
    let c = ease(s.to[k] - s.from[k], h);
    for i in 0..=SAMPLES {
        let t = i as f64 / SAMPLES as f64;
        let u = 1. - t;
        out[2 * i] = s.from[k] + (s.to[k] - s.from[k]) * t * t * (3. - 2. * t);
        out[2 * i + 1] = h * (3. * c * t * u * u + 3. * (1. - c) * t * t * u + t * t * t);
    }
}

fn reach(points: &[f64], line: &[f64]) -> f64 {
    let mut least = f64::INFINITY;
    for i in 0..=SAMPLES {
        let px = points[2 * i];
        let py = points[2 * i + 1];
        for j in 0..SAMPLES {
            let dx = line[2 * j + 2] - line[2 * j];
            let dy = line[2 * j + 3] - line[2 * j + 1];
            let len = dx * dx + dy * dy;
            let len = if len == 0. { 1. } else { len };
            let t = (((px - line[2 * j]) * dx + (py - line[2 * j + 1]) * dy) / len).clamp(0., 1.);
            let d = (px - line[2 * j] - t * dx).hypot(py - line[2 * j + 1] - t * dy);
            least = least.min(d);
        }
    }
    least
}

fn nearest(s: &Spans<'_>, a: usize, b: usize, height: f64) -> f64 {
    let h = (height / 2.).max(height - 2. * LEVEL_LEAD);
    let mut line_a = [0.; 2 * SAMPLES + 2];
    let mut line_b = [0.; 2 * SAMPLES + 2];
    sample(s, a, h, &mut line_a);
    sample(s, b, h, &mut line_b);
    reach(&line_a, &line_b).min(reach(&line_b, &line_a))
}

/// Gives the pieces that would run along or too near another a level
/// across their gap for their curves to turn onto, and counts the levels
/// of each gap. `tall` receives the height that a gap whose curves
/// mostly cross should have instead of levels.
pub fn assign_tracks(pieces: &mut Pieces, track_count: &mut [i32], room: &[f64], tall: &mut [f64]) {
    let total = pieces.from.len();
    pieces.track = vec![-1; total];
    pieces.levels = vec![0; total];
    let mut by_rank: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    // a map in first-seen order, as Pele's Map iterates.
    let mut rank_order: Vec<usize> = Vec::new();
    for k in 0..total {
        if (pieces.from[k] - pieces.to[k]).abs() < IN_LINE {
            continue;
        }
        let list = by_rank.entry(pieces.rank[k]).or_default();
        if list.is_empty() {
            rank_order.push(pieces.rank[k]);
        }
        list.push(k);
    }
    let s = Spans {
        from: &pieces.from,
        to: &pieces.to,
        lo: (0..total)
            .map(|k| pieces.from[k].min(pieces.to[k]))
            .collect(),
        hi: (0..total)
            .map(|k| pieces.from[k].max(pieces.to[k]))
            .collect(),
    };
    let track = &mut pieces.track;
    let levels = &mut pieces.levels;
    let wide = &pieces.wide;
    // Each piece belongs to one rank and each rank is visited once, so
    // membership bits set for a gap are never read for another one.
    // Dense piece indices avoid hashing in the pairwise clearance loop.
    let mut in_level = vec![false; total];
    for r in rank_order {
        let all = by_rank.remove(&r).unwrap_or_default();
        if all.len() > MAX_WEIGHED {
            continue;
        }
        let mut far: Vec<usize> = all.iter().copied().filter(|&k| wide[k]).collect();
        lay(&s, &mut far, track, levels);
        let mut level: Vec<usize> = Vec::new();
        for &k in &far {
            if levels[k] > 1 && !in_level[k] {
                in_level[k] = true;
                level.push(k);
            }
        }
        for i in 0..all.len() {
            for j in i + 1..all.len() {
                let (a, b) = (all[i], all[j]);
                if (in_level[a] && in_level[b])
                    || !s.clash(a, b)
                    || (s.from[a] < s.to[a]) != (s.from[b] < s.to[b])
                {
                    continue;
                }
                let limit = if wide[a] || wide[b] {
                    LEVEL_CLEAR
                } else {
                    LEVEL_TOUCH
                };
                if nearest(&s, a, b, room[r]) < limit {
                    if !in_level[a] {
                        in_level[a] = true;
                        level.push(a);
                    }
                    if !in_level[b] {
                        in_level[b] = true;
                        level.push(b);
                    }
                }
            }
        }
        for &k in &far {
            track[k] = -1;
            levels[k] = 0;
        }
        if level.is_empty() {
            continue;
        }
        let mut crossing = 0;
        let mut alongside = 0;
        for i in 0..level.len() {
            for j in i + 1..level.len() {
                let (a, b) = (level[i], level[j]);
                if !s.overlap(a, b) {
                    continue;
                }
                if (s.from[a] < s.to[a]) != (s.from[b] < s.to[b]) {
                    crossing += 1;
                } else if !s.mates(a, b) {
                    alongside += 1;
                }
            }
        }
        if crossing > alongside {
            for &k in &all {
                let want = s.reach(k) * CROSSED_SLOPE;
                if want > tall[r] {
                    tall[r] = want;
                }
            }
            continue;
        }
        let beside = |k: usize| level.iter().any(|&j| s.meet(k, j));
        let mut members: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&k| in_level[k] || (!wide[k] && beside(k)))
            .collect();
        lay(&s, &mut members, track, levels);
        track_count[r] = members.iter().map(|&k| levels[k]).max().unwrap_or(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership_is_independent_for_interleaved_ranks() {
        let mut pieces = Pieces::default();
        // Interleave rank IDs and include pieces skipped by the clearance
        // pass. Membership in the first gap must not affect the second.
        for (from, to, rank, wide) in [
            (0., 100., 1, true),
            (0., 100., 0, false),
            (12., 112., 1, true),
            (2., 102., 0, false),
            (30., 30., 1, false),
            (100., 0., 0, false),
            (110., 10., 1, true),
            (30., 130., 0, false),
        ] {
            pieces.push(from, to, rank, None);
            pieces.wide.push(wide);
        }
        let mut counts = [0; 2];
        let mut tall = [0.; 2];
        assign_tracks(&mut pieces, &mut counts, &[80.; 2], &mut tall);
        assert_eq!(pieces.track, [-1, 3, -1, 2, -1, 0, -1, 1]);
        assert_eq!(pieces.levels, [0, 4, 0, 4, 0, 4, 0, 4]);
        assert_eq!(counts, [4, 0]);
        assert_eq!(tall.map(f64::to_bits), [0., 50.].map(f64::to_bits));
    }

    #[test]
    fn skipped_gap_does_not_affect_later_membership() {
        let mut pieces = Pieces::default();
        for i in 0..=MAX_WEIGHED {
            pieces.push(i as f64, i as f64 + 100., 0, None);
            pieces.wide.push(true);
        }
        let skipped = pieces.from.len();
        let mut isolated = Pieces::default();
        for (from, to) in [(0., 100.), (10., 110.), (20., 120.)] {
            pieces.push(from, to, 1, None);
            pieces.wide.push(true);
            isolated.push(from, to, 0, None);
            isolated.wide.push(true);
        }
        let mut counts = [123, 0];
        let mut tall = [7., 0.];
        assign_tracks(&mut pieces, &mut counts, &[80.; 2], &mut tall);
        let mut isolated_count = [0];
        let mut isolated_tall = [0.];
        assign_tracks(
            &mut isolated,
            &mut isolated_count,
            &[80.],
            &mut isolated_tall,
        );

        assert!(pieces.track[..skipped].iter().all(|&t| t == -1));
        assert!(pieces.levels[..skipped].iter().all(|&n| n == 0));
        assert_eq!(pieces.track[skipped..], isolated.track);
        assert_eq!(pieces.levels[skipped..], isolated.levels);
        assert_eq!(counts, [123, isolated_count[0]]);
        assert_eq!(
            tall.map(f64::to_bits),
            [7., isolated_tall[0]].map(f64::to_bits)
        );
        assert!(isolated_count[0] > 1);
    }

    #[test]
    fn clearance_uses_global_piece_ids_not_offsets_in_gap() {
        let mut pieces = Pieces::default();
        // First gap has two wide, overlapping pieces. The next gap's
        // narrow pieces must still run the clearance test, even though
        // they have the same local offsets in their own gap.
        for (from, to, rank, wide) in [
            (0., 100., 0, true),
            (10., 110., 0, true),
            (0., 100., 1, false),
            (2., 102., 1, false),
        ] {
            pieces.push(from, to, rank, None);
            pieces.wide.push(wide);
        }
        let mut counts = [0; 2];
        let mut tall = [0.; 2];
        assign_tracks(&mut pieces, &mut counts, &[80.; 2], &mut tall);
        assert_eq!(counts, [2, 2]);
        assert_eq!(pieces.levels, [2, 2, 2, 2]);
    }

    #[test]
    fn meet_matches_original_endpoint_checks() {
        let large = 4_503_599_627_370_496.;
        let values = [
            f64::NEG_INFINITY,
            -f64::MAX,
            -large - 2.,
            -large - 1.,
            -large,
            -1.,
            -0.5_f64.next_up(),
            -0.5,
            -0.5_f64.next_down(),
            -f64::from_bits(1),
            -0.,
            0.,
            f64::from_bits(1),
            0.5_f64.next_down(),
            0.5,
            0.5_f64.next_up(),
            1.,
            2.,
            large,
            large + 1.,
            large + 2.,
            10.,
            10.5_f64.next_down(),
            10.5,
            10.5_f64.next_up(),
            large * 2.,
            f64::MAX,
            f64::INFINITY,
            f64::NAN,
            f64::from_bits(0xfff8_0000_0000_0001),
        ];
        let mut from = Vec::new();
        let mut to = Vec::new();
        for a in values {
            for b in values {
                from.push(a);
                to.push(b);
            }
        }
        let s = Spans {
            from: &from,
            to: &to,
            lo: from.iter().zip(&to).map(|(&a, &b)| a.min(b)).collect(),
            hi: from.iter().zip(&to).map(|(&a, &b)| a.max(b)).collect(),
        };
        for a in 0..from.len() {
            for b in 0..from.len() {
                let old = s.overlap(a, b)
                    || s.within(s.to[a], b)
                        + s.within(s.from[b], a)
                        + s.within(s.to[b], a)
                        + s.within(s.from[a], b)
                        > 0;
                assert_eq!(
                    s.meet(a, b),
                    old,
                    "({:?}, {:?}) vs ({:?}, {:?})",
                    from[a],
                    to[a],
                    from[b],
                    to[b]
                );
            }
        }
    }

    #[test]
    fn groups_keep_sorted_positions_distinct_from_piece_ids() {
        let from = [0., 210., 10., 20., 0., 200., 0., 0.];
        let to = [0., 300., 110., 120., 0., 310., 0., 130.];
        let s = Spans {
            from: &from,
            to: &to,
            lo: from
                .iter()
                .zip(&to)
                .map(|(&a, &b)| f64::min(a, b))
                .collect(),
            hi: from
                .iter()
                .zip(&to)
                .map(|(&a, &b)| f64::max(a, b))
                .collect(),
        };
        let mut list = [1, 2, 3, 5, 7];
        let mut track = [-1; 8];
        let mut levels = [0; 8];
        lay(&s, &mut list, &mut track, &mut levels);
        assert_eq!(list, [7, 5, 2, 3, 1]);
        assert_eq!(track, [-1, 1, 2, 1, -1, 0, -1, 0]);
        assert_eq!(levels, [0, 2, 3, 3, 0, 2, 0, 3]);
    }

    #[test]
    fn cycle_breaking_preserves_sorted_pick_order() {
        let from = [0., 10., 20.];
        let to = [10., 20., 0.];
        let s = Spans {
            from: &from,
            to: &to,
            lo: from
                .iter()
                .zip(&to)
                .map(|(&a, &b)| f64::min(a, b))
                .collect(),
            hi: from
                .iter()
                .zip(&to)
                .map(|(&a, &b)| f64::max(a, b))
                .collect(),
        };
        let mut list = [0, 1, 2];
        let mut track = [-1; 3];
        let mut levels = [0; 3];
        lay(&s, &mut list, &mut track, &mut levels);
        assert_eq!(list, [2, 0, 1]);
        assert_eq!(track, [2, 1, 0]);
        assert_eq!(levels, [3, 3, 3]);
    }

    #[test]
    fn unweighted_lay_keeps_singleton_group_bounds() {
        let count = MAX_WEIGHED + 1;
        let from: Vec<_> = (0..count).map(|i| i as f64).collect();
        let to: Vec<_> = from.iter().map(|x| x + 1000.).collect();
        let s = Spans {
            from: &from,
            to: &to,
            lo: from.clone(),
            hi: to.clone(),
        };
        let mut list: Vec<_> = (0..count).rev().collect();
        let mut track = vec![-1; count];
        let mut levels = vec![0; count];
        lay(&s, &mut list, &mut track, &mut levels);
        // The unweighted path leaves every piece in its own group, even
        // though row placement needed multiple distinct absolute tracks.
        assert!(track.iter().all(|&n| n == 0));
        assert!(levels.iter().all(|&n| n == 1));
    }
}
