//! sidebar provenance, separate from the ownership used by archive and delete.

use std::collections::{HashMap, HashSet};

use super::Key;
use super::listing::{Entry, archived};
use crate::attention::{self, Mark, Seen};

pub(super) const LANES: usize = 4;
const BASE_WIDTH: f32 = 20.;
// match the file explorer tree's depth step.
pub(super) const STEP: f32 = 14.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Agent,
    Fork,
    Aside,
}

impl Kind {
    pub(super) fn of(entry: Entry) -> Self {
        if entry.1.aside.is_some() {
            Self::Aside
        } else if entry.1.parent.is_none() && entry.1.fork.is_some() {
            Self::Fork
        } else {
            Self::Agent
        }
    }
}

pub(super) fn origin(entry: Entry<'_>) -> Option<&str> {
    entry
        .1
        .parent
        .as_ref()
        .map(|p| p.session.as_str())
        .or_else(|| entry.1.fork.as_ref().map(|f| f.session.as_str()))
}

/// four bounded lanes: deeper chains stop consuming more title space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Gutter {
    pub depth: usize,
    pub before: u8,
    pub after: u8,
    pub selected: bool,
    pub kind: Kind,
    pub mark: Mark,
}

impl Gutter {
    pub fn lane(&self) -> usize {
        self.depth.min(LANES - 1)
    }

    pub fn width(&self) -> f32 {
        BASE_WIDTH + f32::from(u8::try_from(self.lane()).unwrap_or(0)) * STEP
    }

    fn node_bounds(&self, bounds: gpui::Bounds<gpui::Pixels>) -> gpui::Bounds<gpui::Pixels> {
        use gpui::{point, px, size};
        let diameter = 7.;
        let x = 4.5 + f32::from(u8::try_from(self.lane()).unwrap_or(0)) * STEP;
        gpui::Bounds::new(
            bounds.origin
                + point(
                    px(x - diameter / 2.),
                    (bounds.size.height - px(diameter)) / 2.,
                ),
            size(px(diameter), px(diameter)),
        )
    }
}

pub(super) struct Forest<'a> {
    pub entries: Vec<Entry<'a>>,
    index: HashMap<(&'a str, &'a str), usize>,
    pub parents: Vec<Option<usize>>,
    children: Vec<Vec<usize>>,
    pub roots: Vec<usize>,
    descendants: Vec<usize>,
    marks: Vec<Mark>,
    waiting: Vec<usize>,
    running: Vec<bool>,
    pub gone: Vec<bool>,
    selected: Option<usize>,
}

impl<'a> Forest<'a> {
    pub fn new(entries: &[Entry<'a>], seen: &Seen, selected: Option<&Key>) -> Self {
        let mut by_id: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, (_, s)) in entries.iter().enumerate() {
            by_id.entry(&s.id).or_default().push(i);
        }
        let mut parents = entries
            .iter()
            .map(|&entry| {
                let candidates = by_id.get(origin(entry)?)?;
                candidates
                    .iter()
                    .copied()
                    .find(|&i| entries[i].0 == entry.0)
                    .or_else(|| (candidates.len() == 1).then_some(candidates[0]))
            })
            .collect::<Vec<_>>();
        break_cycles(entries, &mut parents);
        let order = parent_first(&parents);
        let mut gone = vec![false; entries.len()];
        for &i in &order {
            let delegated = entries[i].1.parent.is_some();
            let source_gone = parents[i].is_some_and(|p| gone[p]);
            // independent work must not disappear behind its archived source.
            if !delegated && source_gone {
                parents[i] = None;
            }
            gone[i] = archived(entries[i].1) || (delegated && source_gone);
        }
        let mut children = vec![Vec::new(); entries.len()];
        let mut roots = Vec::new();
        for (i, parent) in parents.iter().enumerate() {
            match parent {
                Some(p) => children[*p].push(i),
                None => roots.push(i),
            }
        }
        let mut descendants = vec![0; entries.len()];
        let mut marks = entries
            .iter()
            .map(|&(m, s)| attention::mark(m, s, Some(seen)))
            .collect::<Vec<_>>();
        let mut waiting = marks
            .iter()
            .map(|m| usize::from(m.needs_you()))
            .collect::<Vec<_>>();
        let mut running = marks
            .iter()
            .map(|m| *m == Mark::Running)
            .collect::<Vec<_>>();
        for &i in order.iter().rev() {
            if let Some(p) = parents[i] {
                descendants[p] += descendants[i] + 1;
                marks[p] = pressing(marks[p], marks[i]);
                waiting[p] += waiting[i];
                running[p] |= running[i];
            }
        }
        let selected = selected.and_then(|(m, id)| {
            entries
                .iter()
                .position(|&(machine, s)| machine == m && s.id == *id)
        });
        Self {
            entries: entries.to_vec(),
            index: entries
                .iter()
                .enumerate()
                .map(|(i, &(m, s))| ((m, s.id.as_str()), i))
                .collect(),
            parents,
            children,
            roots,
            descendants,
            marks,
            waiting,
            running,
            gone,
            selected,
        }
    }

    pub fn find(&self, entry: Entry) -> Option<usize> {
        self.index.get(&(entry.0, entry.1.id.as_str())).copied()
    }

    pub fn related(&self, entry: Entry) -> bool {
        origin(entry).is_some() || self.find(entry).is_some_and(|i| self.descendants[i] > 0)
    }

    pub fn tally(&self, roots: &[Entry]) -> (usize, bool) {
        roots
            .iter()
            .filter_map(|&entry| self.find(entry))
            .fold((0, false), |(n, runs), i| {
                (n + self.waiting[i], runs || self.running[i])
            })
    }

    pub fn root(&self, mut i: usize) -> usize {
        while let Some(p) = self.parents[i] {
            i = p;
        }
        i
    }

    pub fn rows(&self, root: usize, unfolded: &HashSet<Key>, seen: &Seen) -> Vec<Branch> {
        let mut rows: Vec<Branch> = Vec::new();
        let mut stack = vec![(root, None, 0)];
        while let Some((i, parent, depth)) = stack.pop() {
            let entry = self.entries[i];
            let open = !self.children[i].is_empty()
                && unfolded.contains(&(entry.0.to_string(), entry.1.id.clone()));
            let at = rows.len();
            rows.push(Branch {
                index: i,
                parent,
                descendants: self.descendants[i],
                open,
                gutter: Gutter {
                    depth,
                    before: 0,
                    after: 0,
                    selected: self.selected == Some(i),
                    kind: Kind::of(entry),
                    mark: if open {
                        attention::mark(entry.0, entry.1, Some(seen))
                    } else {
                        self.marks[i]
                    },
                },
            });
            if open {
                stack.extend(
                    self.children[i]
                        .iter()
                        .rev()
                        .map(|&child| (child, Some(at), depth + 1)),
                );
            }
        }
        connect(&mut rows);
        rows
    }
}

pub(super) struct Branch {
    pub index: usize,
    parent: Option<usize>,
    pub descendants: usize,
    pub open: bool,
    pub gutter: Gutter,
}

/// sweep edge intervals instead of revisiting every intervening subtree row.
fn connect(rows: &mut [Branch]) {
    let mut changes = vec![[0i32; LANES]; rows.len()];
    for (i, row) in rows.iter().enumerate() {
        if let Some(p) = row.parent {
            let lane = rows[p].gutter.lane();
            changes[p][lane] += 1;
            changes[i][lane] -= 1;
        }
    }
    let mut active = [0; LANES];
    let bits = |counts: &[i32; LANES]| {
        counts
            .iter()
            .enumerate()
            .fold(0, |mask, (i, n)| mask | (u8::from(*n > 0) << i))
    };
    for (i, row) in rows.iter_mut().enumerate() {
        row.gutter.before = bits(&active);
        for lane in 0..LANES {
            active[lane] += changes[i][lane];
        }
        row.gutter.after = bits(&active);
    }
}

fn pressing(a: Mark, b: Mark) -> Mark {
    let rank = |m| match m {
        Mark::Approval => 0,
        Mark::Question => 1,
        Mark::Failed => 2,
        Mark::Unread => 3,
        Mark::Running => 4,
        Mark::Quiet => 5,
    };
    if rank(a) <= rank(b) { a } else { b }
}

fn break_cycles(entries: &[Entry], parents: &mut [Option<usize>]) {
    let mut state = vec![0u8; entries.len()];
    for start in 0..entries.len() {
        let mut path: Vec<usize> = Vec::new();
        let mut at = Some(start);
        while let Some(i) = at {
            if state[i] != 0 {
                if state[i] == 1 {
                    let cycle = path.iter().position(|&p| p == i).unwrap();
                    let cut = *path[cycle..]
                        .iter()
                        .min_by_key(|&&p| (entries[p].0, entries[p].1.id.as_str()))
                        .unwrap();
                    parents[cut] = None;
                }
                break;
            }
            state[i] = 1;
            path.push(i);
            at = parents[i];
        }
        for i in path {
            state[i] = 2;
        }
    }
}

fn parent_first(parents: &[Option<usize>]) -> Vec<usize> {
    let mut done = vec![false; parents.len()];
    let mut order = Vec::with_capacity(parents.len());
    for start in 0..parents.len() {
        let mut path: Vec<usize> = Vec::new();
        let mut at = Some(start);
        while let Some(i) = at {
            if done[i] {
                break;
            }
            done[i] = true;
            path.push(i);
            at = parents[i];
        }
        order.extend(path.into_iter().rev());
    }
    order
}

/// running state stays in the hover card; only attention gets a marker.
pub(super) fn visible_mark(mark: Mark) -> Mark {
    match mark {
        Mark::Running | Mark::Quiet => Mark::Quiet,
        other => other,
    }
}

pub(super) fn gutter(
    model: &Gutter,
    fold: (usize, bool),
    spots: &attention::Spots,
) -> impl gpui::IntoElement {
    use gpui::{Styled as _, px};
    let width = model.width();
    let model = model.clone();
    let prepaint = model.clone();
    let spots = model.mark.moves().then(|| spots.clone());
    gpui::canvas(
        move |bounds, window, _| {
            let glyph = prepaint.node_bounds(bounds);
            if let Some(spots) = &spots {
                spots.borrow_mut().push(attention::Spot {
                    bounds: glyph,
                    clip: window.content_mask().bounds,
                });
            }
            glyph
        },
        move |bounds, glyph, window, _| {
            use crate::theme;
            let mid = bounds.size.height / 2.;
            let faint = theme::fade(theme::faint(), 0.35);
            for lane in 0..LANES {
                let left =
                    bounds.left() + px(4. + f32::from(u8::try_from(lane).unwrap_or(0)) * STEP);
                if model.before & (1 << lane) != 0 {
                    window.paint_quad(gpui::fill(
                        gpui::Bounds::new(gpui::point(left, bounds.top()), gpui::size(px(1.), mid)),
                        faint,
                    ));
                }
                if model.after & (1 << lane) != 0 {
                    let top = if lane == model.lane() && fold.0 > 0 {
                        mid + px(8.)
                    } else {
                        mid
                    };
                    window.paint_quad(gpui::fill(
                        gpui::Bounds::new(
                            gpui::point(left, bounds.top() + top),
                            gpui::size(px(1.), bounds.size.height - top),
                        ),
                        faint,
                    ));
                }
            }
            let color = visible_mark(model.mark).color();
            if fold.0 > 0 {
                disclosure(
                    glyph,
                    fold.1,
                    color.unwrap_or_else(|| theme::faint().into()),
                    window,
                );
            } else if let Some(color) = color {
                window.paint_quad(attention::node_quad(glyph, color));
            }
        },
    )
    .w(px(width))
    .h(px(super::sidebar::ROW_HEIGHT))
    .flex_none()
}

fn disclosure(
    bounds: gpui::Bounds<gpui::Pixels>,
    open: bool,
    color: gpui::Hsla,
    window: &mut gpui::Window,
) {
    use gpui::{PathBuilder, point, px};
    let points = if open {
        [[-3., -1.5], [0., 1.5], [3., -1.5]]
    } else {
        [[-1.5, -3.], [1.5, 0.], [-1.5, 3.]]
    };
    let mut path = PathBuilder::stroke(px(1.25));
    for (i, [x, y]) in points.into_iter().enumerate() {
        let at = bounds.center() + point(px(x), px(y));
        if i == 0 {
            path.move_to(at);
        } else {
            path.line_to(at);
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests;
