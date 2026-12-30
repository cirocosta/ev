//! Crossing reduction by barycenter sweeps. Ported from
//! `reduceCrossings` in Pele's `src/layout/layered.ts` (MIT, see NOTICE).

#![allow(
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    clippy::float_cmp
)] // a numeric port of typed-array code

use std::cmp::Ordering;

use super::layered::{Graph, LNode};

const MAX_SWEEPS: usize = 24;

/// Counts crossings between neighbouring ranks with a binary indexed
/// tree; with offsets, edges that reach one node at different offsets
/// take separate places along it.
fn count(
    g: &Graph,
    place: &mut Option<Vec<usize>>,
    tree: &mut [i64],
    targets: &mut [usize],
) -> i64 {
    let mut total = 0i64;
    for r in 0..g.max_rank {
        let mut south_len = g.layer_start[r + 2] - g.layer_start[r + 1];
        if let Some(place) = place.as_mut() {
            let mut places = 0usize;
            for i in g.layer_start[r + 1]..g.layer_start[r + 2] {
                let v = g.order[i];
                let (from, to) = (g.pred_start[v], g.pred_start[v + 1]);
                let mixed = (from + 1..to).any(|k| g.etd[g.pred_e[k]] != g.etd[g.pred_e[from]]);
                if mixed {
                    let mut ids: Vec<usize> = g.pred_e[from..to].to_vec();
                    ids.sort_by(|&a, &b| g.etd[a].total_cmp(&g.etd[b]));
                    for k in 0..ids.len() {
                        if k > 0 && g.etd[ids[k]] != g.etd[ids[k - 1]] {
                            places += 1;
                        }
                        place[ids[k]] = places;
                    }
                } else {
                    for k in from..to {
                        place[g.pred_e[k]] = places;
                    }
                }
                places += 1;
            }
            south_len = places;
        }
        if south_len < 2 {
            continue;
        }
        let mut t = 0usize;
        for i in g.layer_start[r]..g.layer_start[r + 1] {
            let v = g.order[i];
            let (from, to) = (g.succ_start[v], g.succ_start[v + 1]);
            let t0 = t;
            for k in from..to {
                targets[t] = match place.as_ref() {
                    Some(place) => place[g.succ_e[k]],
                    None => g.pos[g.et[g.succ_e[k]]],
                };
                t += 1;
            }
            let d = t - t0;
            if d < 2 {
                continue;
            }
            let mixed = place.is_some()
                && (from + 1..to).any(|k| g.efd[g.succ_e[k]] != g.efd[g.succ_e[from]]);
            if let (Some(place), true) = (place.as_ref(), mixed) {
                let mut ids: Vec<usize> = g.succ_e[from..to].to_vec();
                ids.sort_by(|&a, &b| g.efd[a].total_cmp(&g.efd[b]).then(place[a].cmp(&place[b])));
                for k in 0..d {
                    targets[t0 + k] = place[ids[k]];
                }
            } else {
                targets[t0..t].sort_unstable();
            }
        }
        if t < 2 {
            continue;
        }
        total += inversions(&targets[..t], south_len, tree);
    }
    total
}

/// Count earlier strictly greater targets with a reversed Fenwick tree.
/// Equal target positions do not cross.
fn inversions(targets: &[usize], south_len: usize, tree: &mut [i64]) -> i64 {
    tree[..=south_len].fill(0);
    let mut total = 0;
    for &target in targets {
        // Targets are zero-based in the south rank. Reverse to a
        // one-based index so a prefix strictly below it counts earlier
        // greater targets, excluding equal positions.
        assert!(target < south_len, "target outside south rank");
        let index = south_len - target;
        let mut i = index - 1;
        while i != 0 {
            total += tree[i];
            i &= i - 1;
        }
        let mut i = index;
        while i <= south_len {
            tree[i] += 1;
            i += i.isolate_lowest_one();
        }
    }
    total
}

/// How many pairs of real nodes in one rank are out of the order they
/// were given.
fn out_of_order(g: &Graph) -> usize {
    let mut total = 0;
    for r in 0..=g.max_rank {
        let end = g.layer_start[r + 1];
        for i in g.layer_start[r]..end {
            if g.order[i] >= g.real {
                continue;
            }
            total += (i + 1..end).filter(|&j| g.order[j] < g.order[i]).count();
        }
    }
    total
}

fn sweep(g: &mut Graph, nodes: &[LNode], bary: &mut [f64], down: bool, bias_right: bool) {
    let mut moving = Vec::new();
    for step in 1..=g.max_rank {
        let r = if down { step } else { g.max_rank - step };
        let (s, e) = (g.layer_start[r], g.layer_start[r + 1]);
        moving.clear();
        for i in s..e {
            let v = g.order[i];
            let pin = if v < g.real { nodes[v].pin } else { 0 };
            if pin != 0 {
                bary[v] = f64::from(pin) * 1e9;
                moving.push(v);
                continue;
            }
            let (start, list, other, other_dx) = if down {
                (&g.pred_start, &g.pred_e, &g.ef, &g.efd)
            } else {
                (&g.succ_start, &g.succ_e, &g.et, &g.etd)
            };
            let (from, to) = (start[v], start[v + 1]);
            if from == to {
                bary[v] = -1.;
                continue;
            }
            let mut sum = 0.;
            for k in from..to {
                let u = other[list[k]];
                sum += g.pos[u] as f64;
                if g.offsets && g.w[u] > 0. {
                    sum += other_dx[list[k]] / g.w[u];
                }
            }
            bary[v] = sum / (to - from) as f64;
            moving.push(v);
        }
        if moving.len() < 2 {
            continue;
        }
        let pos = &g.pos;
        moving.sort_by(|&a, &b| {
            let by = bary[a].partial_cmp(&bary[b]).unwrap_or(Ordering::Equal);
            if by != Ordering::Equal {
                return by;
            }
            if bias_right {
                pos[b].cmp(&pos[a])
            } else {
                pos[a].cmp(&pos[b])
            }
        });
        let mut k = 0;
        for i in s..e {
            if bary[g.order[i]] != -1. {
                g.order[i] = moving[k];
                k += 1;
            }
        }
        for i in s..e {
            g.pos[g.order[i]] = i - s;
        }
    }
}

pub(super) fn reduce_crossings(g: &mut Graph, nodes: &[LNode]) {
    let widest = (0..=g.max_rank)
        .map(|r| g.layer_start[r + 1] - g.layer_start[r])
        .max()
        .unwrap_or(0);
    let segments = g.ef.len();
    let mut place = g.offsets.then(|| vec![0usize; segments]);
    let want = if place.is_some() {
        widest + segments
    } else {
        widest
    };
    let mut tree = vec![0i64; want + 1];
    let mut targets = vec![0usize; segments];

    let mut best = count(g, &mut place, &mut tree, &mut targets);
    if best == 0 {
        return;
    }
    let mut bary = vec![0.; g.n];

    // the sweeps run twice from the same start, down first and up first;
    // of equal results, the one that keeps more nodes in the order they
    // were given wins. only for graphs small enough to read node by node.
    let initial = g.order.clone();
    let start = best;
    let small = g.n <= 600;
    let mut chosen = g.order.clone();
    let mut chosen_out = usize::MAX;
    for attempt in 0..(if small { 2 } else { 1 }) {
        if attempt > 0 {
            g.order.copy_from_slice(&initial);
            g.set_positions();
        }
        let mut found = start;
        let mut found_order = initial.clone();
        let mut stale = 0;
        let mut i = 0;
        while stale < 4 && i < MAX_SWEEPS {
            sweep(g, nodes, &mut bary, (i + attempt) % 2 == 0, i % 4 >= 2);
            let c = count(g, &mut place, &mut tree, &mut targets);
            if c < found {
                found = c;
                found_order.copy_from_slice(&g.order);
                stale = 0;
                if c == 0 {
                    break;
                }
            }
            i += 1;
            stale += 1;
        }
        g.order.copy_from_slice(&found_order);
        let out = if small { out_of_order(g) } else { 0 };
        if attempt == 0 || found < best || (found == best && out < chosen_out) {
            best = found;
            chosen.copy_from_slice(&found_order);
            chosen_out = out;
        }
    }
    g.order.copy_from_slice(&chosen);
    g.set_positions();
    let best_order = chosen.clone();

    // a drawing and its mirror image cross as often; of those two, the
    // one in the given order.
    if !small || nodes.iter().any(|v| v.pin != 0) || chosen_out == 0 {
        return;
    }
    for r in 0..=g.max_rank {
        g.order[g.layer_start[r]..g.layer_start[r + 1]].reverse();
    }
    g.set_positions();
    if count(g, &mut place, &mut tree, &mut targets) > best || out_of_order(g) >= chosen_out {
        g.order.copy_from_slice(&best_order);
    }
    g.set_positions();
}

#[cfg(test)]
mod tests {
    use super::super::layered::{Graph, Kind};
    use super::{count, inversions};

    fn reference(targets: &[usize]) -> i64 {
        targets
            .iter()
            .enumerate()
            .map(|(i, &a)| {
                i64::try_from(targets[i + 1..].iter().filter(|&&b| a > b).count()).unwrap()
            })
            .sum()
    }

    // The production algorithm before this change.
    fn segment_tree(targets: &[usize], south_len: usize) -> i64 {
        let leaves = south_len.next_power_of_two();
        let mut tree = vec![0i64; leaves * 2];
        let mut total = 0;
        for &target in targets {
            let mut i = target + leaves;
            tree[i] += 1;
            while i > 1 {
                if i & 1 == 0 {
                    total += tree[i + 1];
                }
                i >>= 1;
                tree[i] += 1;
            }
        }
        total
    }

    #[test]
    fn reversed_fenwick_matches_all_small_sequences() {
        let mut tree = [i64::MAX; 32];
        // Reuse the same scratch across sizes; old counts must never leak in.
        for south_len in [4usize, 1, 3, 2, 4] {
            for length in 0..=7 {
                for encoded in 0..south_len.pow(length) {
                    let mut n = encoded;
                    let targets: Vec<_> = (0..length)
                        .map(|_| {
                            let target = n % south_len;
                            n /= south_len;
                            target
                        })
                        .collect();
                    let got = inversions(&targets, south_len, &mut tree);
                    assert_eq!(
                        got,
                        reference(&targets),
                        "{targets:?}, south_len={south_len}"
                    );
                    assert_eq!(got, segment_tree(&targets, south_len));
                }
            }
        }
    }

    #[test]
    fn non_power_of_two_rank_and_equal_offsets_are_exact() {
        let mut tree = vec![42; 1026];
        assert_eq!(inversions(&[], 0, &mut tree), 0);
        let mut rng = 29u64;
        for south_len in [599usize, 257, 3, 600, 1, 65, 512, 11, 1025] {
            let sorted: Vec<_> = (0..south_len).collect();
            let reversed: Vec<_> = sorted.iter().rev().copied().collect();
            assert_eq!(inversions(&sorted, south_len, &mut tree), 0);
            assert_eq!(
                inversions(&reversed, south_len, &mut tree),
                reference(&reversed)
            );
            assert_eq!(
                inversions(&vec![south_len - 1; 1500], south_len, &mut tree),
                0
            );
            let targets: Vec<_> = (0..1000)
                .map(|_| {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    usize::try_from(rng % u64::try_from(south_len).unwrap()).unwrap()
                })
                .collect();
            assert_eq!(
                inversions(&targets, south_len, &mut tree),
                reference(&targets)
            );
        }
    }

    #[test]
    fn mixed_port_offsets_and_equal_targets_count_exactly() {
        // Two nodes per adjacent rank, with several edges sharing each
        // target position and mixed offsets at both ends.
        let mut g = Graph {
            n: 4,
            real: 4,
            max_rank: 1,
            w: vec![10.; 4],
            kind: vec![Kind::Node; 4],
            rank: vec![0, 0, 1, 1],
            ef: vec![0, 0, 0, 1, 1, 1],
            et: vec![2, 3, 2, 2, 3, 3],
            efd: vec![2., 0., 1., 0., 2., 1.],
            etd: vec![1., 0., 1., 0., 0., 2.],
            succ_start: vec![0, 3, 6, 6, 6],
            succ_e: (0..6).collect(),
            pred_start: vec![0, 0, 0, 3, 6],
            pred_e: vec![0, 2, 3, 1, 4, 5],
            layer_start: vec![0, 2, 4],
            order: vec![0, 1, 2, 3],
            pos: vec![0, 1, 0, 1],
            offsets: true,
        };
        let mut place = Some(vec![0; 6]);
        let mut tree = [99; 2 + 6 + 1];
        let mut targets = [0; 6];
        assert_eq!(count(&g, &mut place, &mut tree, &mut targets), 6);
        assert_eq!(place.as_deref(), Some([1, 2, 1, 0, 2, 3].as_slice()));
        assert_eq!(targets, [2, 1, 1, 0, 3, 2]);
        g.offsets = false;
        let mut place = None;
        assert_eq!(count(&g, &mut place, &mut tree, &mut targets), 1);
        assert_eq!(targets, [0, 0, 1, 0, 1, 1]);
    }

    #[test]
    #[should_panic(expected = "target outside south rank")]
    fn out_of_range_target_cannot_enter_zero_index_update() {
        inversions(&[3], 3, &mut [0; 4]);
    }
}
