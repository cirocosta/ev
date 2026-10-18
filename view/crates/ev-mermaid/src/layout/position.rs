//! Brandes-Köpf horizontal coordinate assignment: four aligned layouts,
//! balanced. Ported from `position` in Pele's `src/layout/layered.ts`
//! (MIT, see NOTICE).

#![allow(
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::needless_range_loop
)] // a port of typed-array code

use super::layered::{Graph, Kind, Options, half_room};

fn is_dummy(kind: Kind) -> bool {
    matches!(kind, Kind::Dummy | Kind::Label)
}

/// Marks the edges between real nodes that would cross a dummy-to-dummy
/// segment.
fn conflicts(g: &Graph) -> Vec<bool> {
    let mut conflict = vec![false; g.ef.len()];
    for r in 1..=g.max_rank {
        let prev_len = g.layer_start[r] - g.layer_start[r - 1];
        let (s, end) = (g.layer_start[r], g.layer_start[r + 1]);
        let mut k0 = 0usize;
        let mut scan = s;
        for i in s..end {
            let v = g.order[i];
            let mut inner = None;
            if is_dummy(g.kind[v]) {
                let u = g.ef[g.pred_e[g.pred_start[v]]];
                if is_dummy(g.kind[u]) {
                    inner = Some(u);
                }
            }
            let k1 = inner.map_or(prev_len, |u| g.pos[u]);
            if inner.is_some() || i == end - 1 {
                for j in scan..=i {
                    let w = g.order[j];
                    let w_dummy = is_dummy(g.kind[w]);
                    for k in g.pred_start[w]..g.pred_start[w + 1] {
                        let e = g.pred_e[k];
                        let up = g.pos[g.ef[e]];
                        if (up < k0 || k1 < up) && !(w_dummy && is_dummy(g.kind[g.ef[e]])) {
                            conflict[e] = true;
                        }
                    }
                }
                scan = i + 1;
                k0 = k1;
            }
        }
    }
    conflict
}

/// One of the four aligned layouts: `up` aligns with the rank above,
/// `right` scans from the right.
fn variant(g: &Graph, gap: &[f64], conflict: &[bool], up: bool, right: bool) -> Vec<f64> {
    let n = g.n;
    let (start, list, other, own_dx, other_dx) = if up {
        (&g.pred_start, &g.pred_e, &g.ef, &g.etd, &g.efd)
    } else {
        (&g.succ_start, &g.succ_e, &g.et, &g.efd, &g.etd)
    };
    let mut root: Vec<usize> = (0..n).collect();
    let mut align: Vec<usize> = (0..n).collect();
    // offset of each node from its block's root, so that aligned edges
    // meet at their attachment points.
    let mut shift = vec![0.; n];

    for step in 0..=g.max_rank {
        let r = if up { step } else { g.max_rank - step };
        let (s, end) = (g.layer_start[r], g.layer_start[r + 1]);
        let adjacent = if up {
            r.checked_sub(1)
        } else {
            Some(r + 1).filter(|&a| a <= g.max_rank)
        };
        let adjacent_last = adjacent.map_or(0, |a| {
            (g.layer_start[a + 1] - g.layer_start[a]).saturating_sub(1)
        });
        let mut prev_idx: i64 = -1;
        let indices: Box<dyn Iterator<Item = usize>> = if right {
            Box::new((s..end).rev())
        } else {
            Box::new(s..end)
        };
        for i in indices {
            let v = g.order[i];
            let from = start[v];
            let d = start[v + 1] - from;
            if d == 0 {
                continue;
            }
            let lo = from + ((d - 1) >> 1);
            let hi = from + (d >> 1);
            for pass in 0..2 {
                if pass == 1 && lo == hi {
                    break;
                }
                let e = list[if (pass == 0) == right { hi } else { lo }];
                let w = other[e];
                let idx = if right {
                    adjacent_last as i64 - g.pos[w] as i64
                } else {
                    g.pos[w] as i64
                };
                if align[v] == v && prev_idx < idx && !conflict[e] {
                    align[w] = v;
                    root[v] = root[w];
                    align[v] = root[v];
                    shift[v] = shift[w] + other_dx[e] - own_dx[e];
                    prev_idx = idx;
                }
            }
        }
    }

    // place the blocks: longest path over the separation graph, then pull
    // each block toward its successors where that leaves room.
    let mut e_from = Vec::new();
    let mut e_to = Vec::new();
    let mut e_w = Vec::new();
    let mut indeg = vec![0usize; n];
    let mut out_start = vec![0usize; n + 1];
    for r in 0..=g.max_rank {
        let (s, end) = (g.layer_start[r], g.layer_start[r + 1]);
        for i in s + 1..end {
            let (a, b) = if right {
                (g.order[i], g.order[i - 1])
            } else {
                (g.order[i - 1], g.order[i])
            };
            let sep = gap[a] + gap[b];
            e_from.push(root[a]);
            e_to.push(root[b]);
            e_w.push(if right {
                sep - shift[a] + shift[b]
            } else {
                sep + shift[a] - shift[b]
            });
            indeg[root[b]] += 1;
            out_start[root[a] + 1] += 1;
        }
    }
    for i in 0..n {
        out_start[i + 1] += out_start[i];
    }
    let mut fill = out_start[..n].to_vec();
    let mut out_e = vec![0usize; e_from.len()];
    for e in 0..e_from.len() {
        out_e[fill[e_from[e]]] = e;
        fill[e_from[e]] += 1;
    }
    let mut x = vec![0.; n];
    let mut topo = Vec::with_capacity(n);
    for i in 0..n {
        if root[i] == i && indeg[i] == 0 {
            topo.push(i);
        }
    }
    let mut q = 0;
    while q < topo.len() {
        let v = topo[q];
        q += 1;
        for k in out_start[v]..out_start[v + 1] {
            let e = out_e[k];
            let w = e_to[e];
            if x[v] + e_w[e] > x[w] {
                x[w] = x[v] + e_w[e];
            }
            indeg[w] -= 1;
            if indeg[w] == 0 {
                topo.push(w);
            }
        }
    }
    for &v in topo.iter().rev() {
        let mut min = f64::INFINITY;
        for k in out_start[v]..out_start[v + 1] {
            let e = out_e[k];
            min = min.min(x[e_to[e]] - e_w[e]);
        }
        if min != f64::INFINITY && min > x[v] {
            x[v] = min;
        }
    }
    (0..n)
        .map(|i| {
            let at = x[root[i]];
            (if right { -at } else { at }) + shift[i]
        })
        .collect()
}

pub(super) fn position(g: &mut Graph, opt: &Options) -> Vec<f64> {
    let n = g.n;
    let gap: Vec<f64> = (0..n).map(|i| half_room(g, opt, i)).collect();

    // neighbours in left-to-right order, so the medians read off directly.
    for v in 0..n {
        let (s, e) = (g.succ_start[v], g.succ_start[v + 1]);
        if e - s > 1 {
            let (pos, et) = (&g.pos, &g.et);
            g.succ_e[s..e].sort_by(|&a, &b| pos[et[a]].cmp(&pos[et[b]]).then(a.cmp(&b)));
        }
        let (s, e) = (g.pred_start[v], g.pred_start[v + 1]);
        if e - s > 1 {
            let (pos, ef) = (&g.pos, &g.ef);
            g.pred_e[s..e].sort_by(|&a, &b| pos[ef[a]].cmp(&pos[ef[b]]).then(a.cmp(&b)));
        }
    }

    let conflict = conflicts(g);
    let mut results: Vec<Vec<f64>> = (0..4)
        .map(|k| variant(g, &gap, &conflict, k < 2, k & 1 == 1))
        .collect();

    let mut narrowest = 0;
    let mut best_width = f64::INFINITY;
    let mut mins = [0.; 4];
    let mut maxs = [0.; 4];
    for (k, xs) in results.iter().enumerate() {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for i in 0..n {
            let half = g.w[i] / 2.;
            lo = lo.min(xs[i] - half);
            hi = hi.max(xs[i] + half);
        }
        mins[k] = lo;
        maxs[k] = hi;
        if hi - lo < best_width {
            best_width = hi - lo;
            narrowest = k;
        }
    }
    for (k, xs) in results.iter_mut().enumerate() {
        let delta = if k & 1 == 0 {
            mins[narrowest] - mins[k]
        } else {
            maxs[narrowest] - maxs[k]
        };
        if delta != 0. {
            for x in xs.iter_mut() {
                *x += delta;
            }
        }
    }
    (0..n)
        .map(|i| {
            let mut v = [results[0][i], results[1][i], results[2][i], results[3][i]];
            v.sort_by(f64::total_cmp);
            f64::midpoint(v[1], v[2])
        })
        .collect()
}
