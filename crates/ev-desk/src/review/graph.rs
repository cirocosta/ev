//! Topological lanes for the commit list. The newest visible tips start
//! lanes, and commits connect to the slots reserved for their parents.

use ev_draw::{
    color::Paint,
    frame::Slot,
    geom::{Point, Rect},
    instance::Instance,
};
use ev_protocol::git_review::Commit;
use ev_ui::{Id, PaintCx};

use crate::theme::role;

const LANE: f32 = 14.0;
const COLORS: [u8; 5] = [
    role::BLUE,
    role::CHART_1,
    role::CHART_2,
    role::SUCCESS,
    role::DANGER,
];

#[derive(Default)]
pub(super) struct Graph {
    rows: Vec<Lanes>,
    width: usize,
    pub(super) marks: Vec<(Id, usize)>,
    pub(super) clip: Option<Id>,
}

struct Lanes {
    at: usize,
    color: u8,
    above: Vec<(usize, u8)>,
    below: Vec<(usize, u8)>,
    links: Vec<(usize, u8)>,
}

impl Graph {
    pub(super) fn rebuild(&mut self, commits: &[Commit]) {
        self.rows.clear();
        self.width = 1;
        let mut lanes: Vec<Option<(&str, u8)>> = Vec::new();
        let mut next_color = 0;
        for commit in commits {
            let above = occupied(&lanes);
            let at = lanes
                .iter()
                .position(|lane| lane.is_some_and(|(id, _)| id == commit.id));
            let (at, color) = if let Some(at) = at {
                (at, lanes[at].map_or(role::BLUE, |(_, color)| color))
            } else {
                let at = vacant(&mut lanes);
                let color = COLORS[next_color % COLORS.len()];
                next_color += 1;
                (at, color)
            };
            lanes[at] = None;
            let mut links = Vec::new();
            for (index, parent) in commit.parents.iter().enumerate() {
                let target = lanes
                    .iter()
                    .position(|lane| lane.is_some_and(|(id, _)| id == parent));
                let (target, edge) = if let Some(target) = target {
                    (target, lanes[target].map_or(color, |(_, ink)| ink))
                } else {
                    let target = if index == 0 { at } else { vacant(&mut lanes) };
                    let edge = if index == 0 {
                        color
                    } else {
                        let edge = COLORS[next_color % COLORS.len()];
                        next_color += 1;
                        edge
                    };
                    lanes[target] = Some((parent, edge));
                    (target, edge)
                };
                if target != at {
                    links.push((target, edge));
                }
            }
            self.width = self.width.max(lanes.len());
            while lanes.last().is_some_and(Option::is_none) {
                lanes.pop();
            }
            self.rows.push(Lanes {
                at,
                color,
                above,
                below: occupied(&lanes),
                links,
            });
        }
    }

    pub(super) fn width(&self, limit: usize) -> f32 {
        lane_x(self.width.min(limit))
    }

    pub(super) fn paint(&self, cx: &mut PaintCx) {
        let Some(clip) = self
            .clip
            .and_then(|id| cx.geometry().get(id))
            .map(|node| node.rect())
        else {
            return;
        };
        let slot = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
        for &(id, index) in &self.marks {
            let Some(rect) = cx.geometry().get(id).map(|node| node.rect()) else {
                continue;
            };
            let Some(row) = self.rows.get(index) else {
                continue;
            };
            let inside = clip.intersect(rect);
            if inside.h <= 0.0 || inside.w <= 0.0 {
                continue;
            }
            let middle = rect.y + rect.h * 0.5;
            let lanes = self.width.min(8);
            let visible = (0..lanes)
                .take_while(|index| lane_x(*index + 1) <= rect.w + 0.25)
                .count()
                .max(1);
            let at = |index: usize| rect.x + lane_x(index.min(visible - 1)) + LANE * 0.5;
            let point = |index| Point::new(at(index), middle);
            let mut draw = |from, to, color| {
                cx.frame().mid(
                    Instance::segment(from, to, 1.25, Paint::indexed(color)),
                    slot,
                );
            };
            for &(index, color) in &row.above {
                draw(Point::new(at(index), rect.y), point(index), color);
            }
            for &(index, color) in &row.below {
                draw(point(index), Point::new(at(index), rect.y + rect.h), color);
            }
            for &(index, color) in &row.links {
                draw(point(row.at), point(index), color);
            }
            let dot = Rect::new(at(row.at) - 3.0, middle - 3.0, 6.0, 6.0);
            cx.frame().mid(
                Instance::quad(dot, Paint::indexed(row.color)).radius(3.0),
                slot,
            );
        }
    }
}

fn vacant(lanes: &mut Vec<Option<(&str, u8)>>) -> usize {
    if let Some(index) = lanes.iter().position(Option::is_none) {
        return index;
    }
    let index = lanes.len();
    lanes.push(None);
    index
}

fn occupied(lanes: &[Option<(&str, u8)>]) -> Vec<(usize, u8)> {
    lanes
        .iter()
        .enumerate()
        .filter_map(|(index, lane)| lane.map(|(_, color)| (index, color)))
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn lane_x(index: usize) -> f32 {
    index as f32 * LANE
}
