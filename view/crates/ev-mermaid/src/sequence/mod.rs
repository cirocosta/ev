//! Sequence diagrams: participants across, events down.
//!
//! The spacing, placement, and drawing are ported from Pele's
//! `src/diagrams/sequence/render.ts` and `actors.ts` (MIT, see NOTICE),
//! for the features the parser supports.

#![allow(clippy::many_single_char_names)] // geometry reads best short

mod parse;

use std::collections::HashMap;

pub use parse::{Arrow, Diagram, Event, Head, Placement};

use crate::flowchart::{NODE_FONT, text_items};
use crate::label::{self, Label};
use crate::route::{ARROW, Marker, circle};
use crate::scene::{Font, Item, Measure, Paint, Point, Role, Scene, Seg, Stroke, Weight, pt};
use crate::shapes::RADIUS;
use crate::source::Line;
use crate::{Error, f32_of};

const SMALL: Font = Font::sans(12., Weight::Regular);
const KIND: Font = Font::sans(11., Weight::Semibold);
const BADGE: Font = Font::sans(10., Weight::Medium);
const TITLE: Font = Font::sans(14., Weight::Semibold);
const MSG_PAD: f64 = 12.;
const SELF_W: f64 = 28.;
const SELF_H: f64 = 22.;
const ACT_W: f64 = 10.;
const ACT_STEP: f64 = 4.;
const ACT_MIN: f64 = 14.;
const NOTE_GAP: f64 = 10.;
const NOTE_OVER: f64 = 16.;
const NOTE_PAD: f64 = 10.;
const FRAME_PAD: f64 = 20.;
const FRAME_NEST: f64 = 10.;
const TAB_H: f64 = 20.;
const FRAME_TEXT: f64 = 240.;
const BADGE_H: f64 = 16.;
const ACTOR_MARGIN: f64 = 40.;
const MIN_W: f64 = 64.;
const MIN_H: f64 = 41.;
const MSG_GAP: f64 = 14.;
const BOX_PAD: f64 = 10.;
const GLYPH: f64 = 34.;
const PAD: f64 = 8.;
const DASH: Option<(f32, f32)> = Some((4., 4.));
/// The handle length of a quarter circle of radius 6.
const K: f64 = 0.552_284_75 * 6.;

pub fn parse(lines: &[Line]) -> Result<Diagram, Error> {
    parse::parse(lines)
}

/// Lays out and draws a parsed sequence diagram.
pub fn draw(diagram: &Diagram, measure: &dyn Measure) -> Scene {
    Layout::new(diagram, measure).draw()
}

struct Column {
    label: Label,
    actor: bool,
    boxed: Option<usize>,
    w: f64,
    h: f64,
    x: f64,
    top: f64,
    activations: Vec<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Line,
    SelfLine,
    Note,
}

struct View {
    kind: Kind,
    a: usize,
    b: usize,
    label: Label,
    x: f64,
    w: f64,
}

struct Frame {
    kind: String,
    x0: f64,
    x1: f64,
    top: f64,
    title: Label,
    tab_w: f64,
    dividers: Vec<usize>,
    divider_y: Vec<f64>,
    divider_labels: Vec<Label>,
}

struct Run {
    first: usize,
    last: usize,
    title: Label,
    grow: f64,
}

/// What is drawn, by layer, from the bottom up.
#[derive(Default)]
struct Layers {
    boxes: Vec<Item>,
    rects: Vec<Vec<Item>>,
    lifelines: Vec<Item>,
    activations: Vec<Item>,
    frames: Vec<Item>,
    edges: Vec<Item>,
    labels: Vec<Item>,
    notes: Vec<Item>,
    actors: Vec<Item>,
    title: Vec<Item>,
}

struct Layout<'a> {
    d: &'a Diagram,
    measure: &'a dyn Measure,
    cols: Vec<Column>,
    views: Vec<Option<View>>,
    runs: Vec<Run>,
    frames: Vec<Frame>,
    /// The frame each start, divider, and end belongs to.
    frame_of: HashMap<usize, usize>,
    min_x: f64,
    max_x: f64,
    out: Layers,
}

fn text(s: &str, font: Font, measure: &dyn Measure, wrap: f64) -> Label {
    label::layout(s, font, measure, wrap)
}

impl<'a> Layout<'a> {
    fn new(d: &'a Diagram, measure: &'a dyn Measure) -> Self {
        let cols = d
            .participants
            .iter()
            .map(|p| {
                let label = text(&p.label, NODE_FONT, measure, f64::INFINITY);
                let (w, h) = if p.actor {
                    (
                        (label.width + 8.).max(40.),
                        GLYPH
                            + if label.height > 0. {
                                4. + label.height
                            } else {
                                0.
                            },
                    )
                } else {
                    (
                        (label.width + 32.).max(MIN_W),
                        (label.height + 20.).max(MIN_H),
                    )
                };
                Column {
                    label,
                    actor: p.actor,
                    boxed: p.boxed,
                    w,
                    h,
                    x: 0.,
                    top: 0.,
                    activations: Vec::new(),
                }
            })
            .collect();
        let mut layout = Self {
            d,
            measure,
            cols,
            views: Vec::new(),
            runs: Vec::new(),
            frames: Vec::new(),
            frame_of: HashMap::new(),
            min_x: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            out: Layers::default(),
        };
        let needs = layout.views_and_needs();
        layout.place(&needs);
        layout.frames_across();
        layout
    }

    fn extend(&mut self, x0: f64, x1: f64) {
        self.min_x = self.min_x.min(x0);
        self.max_x = self.max_x.max(x1);
    }

    fn badge_width(&self, number: Option<u32>) -> f64 {
        number.map_or(0., |n| {
            BADGE_H.max(f64::from(self.measure.width(&n.to_string(), BADGE)) + 8.)
        })
    }

    /// A view of every message and note, and how far apart the lifelines
    /// each touches must be.
    fn views_and_needs(&mut self) -> HashMap<(usize, usize), f64> {
        let last = self.cols.len().saturating_sub(1);
        let mut needs: HashMap<(usize, usize), f64> = HashMap::new();
        let mut need = |lo: Option<usize>, hi: usize, width: f64| {
            let Some(lo) = lo else { return };
            if hi > last {
                return;
            }
            let entry = needs.entry((lo, hi)).or_insert(0.);
            *entry = entry.max(width);
        };
        let mut views = Vec::with_capacity(self.d.events.len());
        for event in &self.d.events {
            let view = match event {
                Event::Note {
                    a,
                    b,
                    placement,
                    text: s,
                } => {
                    let (a, b) = (*a, *b);
                    let label = text(s, SMALL, self.measure, f64::INFINITY);
                    let w = label.width + 2. * NOTE_PAD;
                    match placement {
                        Placement::LeftOf => need(a.checked_sub(1), a, w + 2. * NOTE_GAP + ACT_W),
                        Placement::RightOf => need(Some(a), a + 1, w + 2. * NOTE_GAP + ACT_W),
                        Placement::Over if a == b => {
                            need(a.checked_sub(1), a, w / 2. + NOTE_GAP);
                            need(Some(a), a + 1, w / 2. + NOTE_GAP);
                        }
                        Placement::Over => need(Some(a.min(b)), a.max(b), w - 2. * NOTE_OVER),
                    }
                    Some(View {
                        kind: Kind::Note,
                        a,
                        b,
                        label,
                        x: 0.,
                        w,
                    })
                }
                Event::Message {
                    from,
                    to,
                    text: s,
                    number,
                    ..
                } => {
                    let (a, b) = (*from, *to);
                    let label = text(s, SMALL, self.measure, f64::INFINITY);
                    let badge = self.badge_width(*number);
                    let kind = if a == b {
                        need(
                            Some(a),
                            a + 1,
                            SELF_W + 8. + label.width + 16. + ACT_W + badge,
                        );
                        Kind::SelfLine
                    } else {
                        need(
                            Some(a.min(b)),
                            a.max(b),
                            label.width + 2. * MSG_PAD + ACT_W + badge,
                        );
                        Kind::Line
                    };
                    Some(View {
                        kind,
                        a,
                        b,
                        label,
                        x: 0.,
                        w: 0.,
                    })
                }
                _ => None,
            };
            views.push(view);
        }
        self.views = views;
        needs
    }

    /// Places the lifelines: each gap holds its participants and what
    /// passes between them, and a message across several widens each gap
    /// it crosses by an equal share of what is missing.
    fn place(&mut self, needs: &HashMap<(usize, usize), f64>) {
        let n = self.cols.len();
        for i in 0..n {
            let boxed = self.cols[i].boxed;
            match self.runs.last_mut() {
                Some(run)
                    if boxed.is_some()
                        && self.cols[run.last].boxed == boxed
                        && run.last + 1 == i =>
                {
                    run.last = i;
                }
                _ => {
                    if let Some(b) = boxed {
                        let title =
                            text(&self.d.boxes[b].title, SMALL, self.measure, f64::INFINITY);
                        self.runs.push(Run {
                            first: i,
                            last: i,
                            title,
                            grow: 0.,
                        });
                    }
                }
            }
        }
        let mut gaps: Vec<f64> = (0..n.saturating_sub(1))
            .map(|i| {
                let (left, right) = (&self.cols[i], &self.cols[i + 1]);
                let boxed = if left.boxed == right.boxed {
                    0.
                } else {
                    f64::from(u8::from(left.boxed.is_some()) + u8::from(right.boxed.is_some()))
                        * BOX_PAD
                };
                (left.w / 2. + right.w / 2. + ACTOR_MARGIN + boxed)
                    .max(needs.get(&(i, i + 1)).copied().unwrap_or(0.))
            })
            .collect();
        let mut spans: Vec<(usize, usize, f64)> = needs
            .iter()
            .filter(|((lo, hi), _)| hi - lo > 1)
            .map(|(&(lo, hi), &w)| (lo, hi, w))
            .collect();
        spans.sort_by(|p, q| (p.1 - p.0).cmp(&(q.1 - q.0)).then(p.0.cmp(&q.0)));
        for (lo, hi, width) in spans {
            let total: f64 = gaps[lo..hi].iter().sum();
            if total < width {
                #[allow(clippy::cast_precision_loss)] // few participants
                let share = (width - total) / (hi - lo) as f64;
                for gap in &mut gaps[lo..hi] {
                    *gap += share;
                }
            }
        }
        self.set_x(&gaps);
        for k in 0..self.runs.len() {
            let (first, last) = (self.runs[k].first, self.runs[k].last);
            let inner = self.cols[last].x + self.cols[last].w / 2.
                - (self.cols[first].x - self.cols[first].w / 2.);
            let grow = ((self.runs[k].title.width - inner) / 2.).max(0.);
            self.runs[k].grow = grow;
            if grow > 0. {
                if first > 0 {
                    gaps[first - 1] += grow;
                }
                if last + 1 < n {
                    gaps[last] += grow;
                }
            }
        }
        self.set_x(&gaps);
        for i in 0..n {
            let (x, w) = (self.cols[i].x, self.cols[i].w);
            self.extend(x - w / 2., x + w / 2.);
        }
        for k in 0..self.runs.len() {
            let (x0, x1) = self.run_span(k);
            self.extend(x0, x1);
        }
    }

    fn set_x(&mut self, gaps: &[f64]) {
        for i in 1..self.cols.len() {
            self.cols[i].x = self.cols[i - 1].x + gaps[i - 1];
        }
    }

    fn run_span(&self, k: usize) -> (f64, f64) {
        let run = &self.runs[k];
        let (first, last) = (&self.cols[run.first], &self.cols[run.last]);
        (
            first.x - first.w / 2. - BOX_PAD - run.grow,
            last.x + last.w / 2. + BOX_PAD + run.grow,
        )
    }

    fn span_all(&self) -> (f64, f64) {
        match (self.cols.first(), self.cols.last()) {
            (Some(first), Some(last)) => (first.x - FRAME_PAD, last.x + FRAME_PAD),
            _ => (0., 120.),
        }
    }

    /// The horizontal extent of every fragment, from what it holds.
    fn frames_across(&mut self) {
        let mut open: Vec<usize> = Vec::new();
        for i in 0..self.d.events.len() {
            match &self.d.events[i] {
                Event::Start { kind, .. } => {
                    self.frame_of.insert(i, self.frames.len());
                    open.push(self.frames.len());
                    self.frames.push(Frame {
                        kind: kind.clone(),
                        x0: f64::INFINITY,
                        x1: f64::NEG_INFINITY,
                        top: 0.,
                        title: Label::default(),
                        tab_w: 0.,
                        dividers: vec![i],
                        divider_y: Vec::new(),
                        divider_labels: Vec::new(),
                    });
                }
                Event::Divider { .. } => {
                    if let Some(&f) = open.last() {
                        self.frames[f].dividers.push(i);
                        self.frame_of.insert(i, f);
                    }
                }
                Event::End => {
                    let Some(f) = open.pop() else { continue };
                    self.frame_of.insert(i, f);
                    self.close_frame(f);
                    let (x0, x1) = (self.frames[f].x0, self.frames[f].x1);
                    self.extend(x0, x1);
                    if let Some(&parent) = open.last() {
                        let p = &mut self.frames[parent];
                        p.x0 = p.x0.min(x0 - FRAME_NEST);
                        p.x1 = p.x1.max(x1 + FRAME_NEST);
                    }
                }
                _ => {
                    let Some((x0, x1)) = self.view_span(i) else {
                        continue;
                    };
                    self.extend(x0, x1);
                    if let Some(&f) = open.last() {
                        let frame = &mut self.frames[f];
                        frame.x0 = frame.x0.min(x0 - FRAME_PAD);
                        frame.x1 = frame.x1.max(x1 + FRAME_PAD);
                    }
                }
            }
        }
    }

    /// Sizes a fragment's tab and texts, widening it to give its texts up
    /// to `FRAME_TEXT` before they wrap.
    fn close_frame(&mut self, f: usize) {
        if self.frames[f].x0 > self.frames[f].x1 {
            let (x0, x1) = self.span_all();
            self.frames[f].x0 = x0;
            self.frames[f].x1 = x1;
        }
        if self.frames[f].kind == "rect" {
            return;
        }
        let tab_w = f64::from(self.measure.width(&self.frames[f].kind, KIND)) + 14.;
        self.frames[f].tab_w = tab_w;
        for k in 0..self.frames[f].dividers.len() {
            let raw = match &self.d.events[self.frames[f].dividers[k]] {
                Event::Start { text, .. } | Event::Divider { text } => text.as_str(),
                _ => "",
            };
            let frame = &self.frames[f];
            let tab = if k == 0 { tab_w + 8. } else { 0. };
            let room = frame.x1 - frame.x0 - 16. - tab;
            let label = if raw.is_empty() {
                Label::default()
            } else {
                text(
                    &format!("[{raw}]"),
                    SMALL,
                    self.measure,
                    room.max(FRAME_TEXT),
                )
            };
            let frame = &mut self.frames[f];
            if label.width > room {
                frame.x1 += label.width - room;
            }
            if k == 0 {
                frame.title = label;
            } else {
                frame.divider_labels.push(label);
            }
        }
    }

    /// Where a message or note reaches across, placing notes.
    fn view_span(&mut self, i: usize) -> Option<(f64, f64)> {
        let placement = match &self.d.events[i] {
            Event::Note { placement, .. } => Some(*placement),
            _ => None,
        };
        let view = self.views[i].as_mut()?;
        let (a, b) = (&self.cols[view.a], &self.cols[view.b]);
        Some(match view.kind {
            Kind::Note => {
                view.x = match placement {
                    Some(Placement::LeftOf) => a.x - NOTE_GAP - view.w,
                    Some(Placement::RightOf) => a.x + NOTE_GAP,
                    _ if view.a == view.b => a.x - view.w / 2.,
                    _ => {
                        let lo = a.x.min(b.x) - NOTE_OVER;
                        let hi = a.x.max(b.x) + NOTE_OVER;
                        view.w = (hi - lo).max(view.label.width + 2. * NOTE_PAD);
                        (lo + hi - view.w) / 2.
                    }
                };
                (view.x, view.x + view.w)
            }
            Kind::SelfLine => {
                let number = match &self.d.events[i] {
                    Event::Message { number, .. } => *number,
                    _ => None,
                };
                let badge = number.map_or(0., |n| {
                    BADGE_H.max(f64::from(self.measure.width(&n.to_string(), BADGE)) + 8.)
                });
                (a.x, a.x + ACT_W + SELF_W + 8. + view.label.width + badge)
            }
            Kind::Line => (a.x.min(b.x), a.x.max(b.x)),
        })
    }
}

/// Draws a head whose tip is at `(x, y)`, pointing along `dir`.
fn head(kind: Head, x: f64, y: f64, dir: f64) -> Option<Item> {
    match kind {
        Head::Arrow => Marker::Arrow.draw(x, y, dir, 0., Role::Line),
        Head::Cross => Marker::Cross.draw(x, y, dir, 0., Role::Line),
        Head::Open => Some(Item::Path {
            segs: vec![
                Seg::Move(pt(x - dir * ARROW, y - 4.5)),
                Seg::Line(pt(x, y)),
                Seg::Line(pt(x - dir * ARROW, y + 4.5)),
            ],
            fill: None,
            stroke: Some(Stroke::solid(Role::Line, 1.)),
        }),
        Head::None => None,
    }
}

fn trim(kind: Head) -> f64 {
    match kind {
        Head::Arrow => ARROW - 1.,
        Head::Cross => 4.,
        _ => 0.,
    }
}

fn rect(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
    fill: Option<Paint>,
    stroke: Option<Stroke>,
) -> Item {
    Item::Rect {
        x: f32_of(x),
        y: f32_of(y),
        w: f32_of(w),
        h: f32_of(h),
        radius: f32_of(radius),
        fill,
        stroke,
    }
}

/// The outline of participants, notes, and frames.
const HAIRLINE: Option<Stroke> = Some(Stroke {
    role: Role::Border,
    width: 1.,
    dash: None,
});

impl Layout<'_> {
    fn left_edge(&self, c: usize, extra: usize) -> f64 {
        let col = &self.cols[c];
        if col.activations.len() + extra > 0 {
            col.x - ACT_W / 2.
        } else {
            col.x
        }
    }

    fn right_edge(&self, c: usize, extra: usize) -> f64 {
        let col = &self.cols[c];
        let depth = col.activations.len() + extra;
        if depth > 0 {
            #[allow(clippy::cast_precision_loss)] // depth is bounded
            let step = (depth - 1) as f64 * ACT_STEP;
            col.x + ACT_W / 2. + step
        } else {
            col.x
        }
    }

    /// Whether a lifeline runs between two x positions, where text would
    /// be struck through.
    fn crosses(&self, x0: f64, x1: f64) -> bool {
        let at = self.cols.partition_point(|c| c.x <= x0);
        at < self.cols.len() && self.cols[at].x < x1
    }

    /// A label, on a patch of the background where a lifeline runs
    /// behind it.
    fn backed(&self, label: &Label, cx: f64, cy: f64, role: Role) -> Vec<Item> {
        if label.width == 0. {
            return Vec::new();
        }
        let l = cx - label.width / 2.;
        let mut items = Vec::new();
        if self.crosses(l, l + label.width) {
            items.push(rect(
                l - 3.,
                cy - label.height / 2. + 2.,
                label.width + 6.,
                label.height - 4.,
                3.,
                Some(Paint::solid(Role::Canvas)),
                None,
            ));
        }
        items.extend(text_items(label, cx, cy, role));
        items
    }

    fn end_activation(&mut self, c: usize, end: f64) -> f64 {
        let col = &mut self.cols[c];
        let start = col.activations.pop().unwrap_or(end);
        let bottom = end.max(start + ACT_MIN);
        #[allow(clippy::cast_precision_loss)] // depth is bounded
        let x = col.x - ACT_W / 2. + col.activations.len() as f64 * ACT_STEP;
        self.extend(x, x + ACT_W);
        self.out.activations.push(rect(
            x,
            start,
            ACT_W,
            bottom - start,
            2.,
            Some(Paint::solid(Role::Surface)),
            HAIRLINE,
        ));
        bottom
    }

    fn badge(number: u32, cx: f64, cy: f64, w: f64) -> Vec<Item> {
        let mut items = vec![rect(
            cx - w / 2.,
            cy - BADGE_H / 2.,
            w,
            BADGE_H,
            BADGE_H / 2.,
            Some(Paint::solid(Role::Line)),
            None,
        )];
        let label = Label {
            lines: vec![number.to_string()],
            width: 0.,
            height: f64::from(BADGE.line_height()),
            font: Some(BADGE),
        };
        items.extend(text_items(&label, cx, cy, Role::Canvas));
        items
    }

    fn actor(&self, c: usize, top: f64) -> Vec<Item> {
        let col = &self.cols[c];
        let x = col.x;
        if !col.actor {
            let mut items = vec![rect(
                x - col.w / 2.,
                top,
                col.w,
                col.h,
                RADIUS,
                Some(Paint::solid(Role::Surface)),
                HAIRLINE,
            )];
            items.extend(text_items(&col.label, x, top + col.h / 2., Role::Text));
            return items;
        }
        let y = |dy: f64| top + dy;
        let mut items = vec![
            Item::Path {
                segs: circle(x, y(7.), 6.),
                fill: Some(Paint::solid(Role::Surface)),
                stroke: HAIRLINE,
            },
            Item::Path {
                segs: vec![
                    Seg::Move(pt(x, y(13.))),
                    Seg::Line(pt(x, y(24.))),
                    Seg::Move(pt(x - 10., y(17.))),
                    Seg::Line(pt(x + 10., y(17.))),
                    Seg::Move(pt(x - 8., y(34.))),
                    Seg::Line(pt(x, y(24.))),
                    Seg::Line(pt(x + 8., y(34.))),
                ],
                fill: None,
                stroke: Some(Stroke::solid(Role::Line, 1.)),
            },
        ];
        items.extend(text_items(
            &col.label,
            x,
            top + GLYPH + 4. + col.label.height / 2.,
            Role::Text,
        ));
        items
    }

    fn draw(mut self) -> Scene {
        let box_title_h = self.runs.iter().map(|r| r.title.height).fold(0., f64::max);
        let box_top = if self.runs.is_empty() {
            0.
        } else {
            BOX_PAD
                + if box_title_h > 0. {
                    box_title_h + 4.
                } else {
                    0.
                }
        };
        let row_h = self.cols.iter().map(|c| c.h).fold(0., f64::max);
        let head_bottom = box_top + row_h;
        for col in &mut self.cols {
            col.top = head_bottom - col.h;
        }
        let mut y = head_bottom + 6.;
        let mut stack: Vec<usize> = Vec::new();
        for i in 0..self.d.events.len() {
            y = self.event(i, y, &mut stack);
        }
        y += 20.;
        for c in 0..self.cols.len() {
            while !self.cols[c].activations.is_empty() {
                self.end_activation(c, y);
            }
        }
        let foot = self.cols.iter().map(|c| c.h).fold(0., f64::max);
        for c in 0..self.cols.len() {
            let items = self.actor(c, y);
            self.out.actors.extend(items);
            let items = self.actor(c, self.cols[c].top);
            self.out.actors.extend(items);
            let col = &self.cols[c];
            self.out.lifelines.push(Item::Path {
                segs: vec![Seg::Move(pt(col.x, head_bottom)), Seg::Line(pt(col.x, y))],
                fill: None,
                stroke: HAIRLINE,
            });
        }
        let mut bottom = y + foot;
        for k in 0..self.runs.len() {
            let (x0, x1) = self.run_span(k);
            self.out.boxes.push(rect(
                x0,
                0.,
                x1 - x0,
                bottom + BOX_PAD,
                RADIUS,
                Some(Paint {
                    role: Role::SurfaceAlt,
                    alpha: 0.5,
                }),
                HAIRLINE,
            ));
            let title = &self.runs[k].title;
            let items = text_items(
                title,
                f64::midpoint(x0, x1),
                BOX_PAD / 2. + 2. + title.height / 2.,
                Role::Muted,
            );
            self.out.boxes.extend(items);
        }
        if !self.runs.is_empty() {
            bottom += BOX_PAD;
        }
        let mut min_y = 0.;
        let title = text(&self.d.title, TITLE, self.measure, f64::INFINITY);
        if self.min_x > self.max_x {
            self.extend(0., title.width.max(40.));
        }
        if title.width > 0. {
            let cx = f64::midpoint(self.min_x, self.max_x);
            self.extend(cx - title.width / 2., cx + title.width / 2.);
            min_y = -title.height - 12.;
            self.out.title = text_items(&title, cx, min_y + title.height / 2., Role::Text);
        }
        let (dx, dy) = (PAD - self.min_x, PAD - min_y);
        let out = self.out;
        let items = out
            .title
            .into_iter()
            .chain(out.boxes)
            .chain(out.rects.into_iter().rev().flatten())
            .chain(out.lifelines)
            .chain(out.activations.into_iter().rev())
            .chain(out.frames)
            .chain(out.edges)
            .chain(out.labels)
            .chain(out.notes)
            .chain(out.actors)
            .map(|item| translate(item, f32_of(dx), f32_of(dy)))
            .collect();
        Scene {
            width: f32_of((self.max_x - self.min_x + 2. * PAD).ceil()),
            height: f32_of((bottom - min_y + 2. * PAD).ceil()),
            items,
        }
    }

    /// Lays out event `i` at `y`, and returns where the next one starts.
    fn event(&mut self, i: usize, y: f64, stack: &mut Vec<usize>) -> f64 {
        match &self.d.events[i] {
            Event::Activate(c) => {
                self.cols[*c].activations.push(y);
                y
            }
            Event::Deactivate(c) => {
                if self.cols[*c].activations.is_empty() {
                    y
                } else {
                    y.max(self.end_activation(*c, y))
                }
            }
            Event::Start { .. } => {
                let f = self.frame_of[&i];
                stack.push(f);
                let frame = &mut self.frames[f];
                if frame.kind == "rect" {
                    frame.top = y + 8.;
                    frame.top
                } else {
                    frame.top = y + 12.;
                    frame.top + TAB_H.max(frame.title.height + 2.)
                }
            }
            Event::End => {
                let Some(f) = stack.pop() else { return y };
                self.draw_frame(f, y + 12.);
                y + 12.
            }
            Event::Divider { .. } => {
                let Some(&f) = stack.last() else { return y };
                let frame = &mut self.frames[f];
                let height = frame
                    .divider_labels
                    .get(frame.divider_y.len())
                    .map_or(0., |l| l.height);
                frame.divider_y.push(y + 12.);
                y + 12. + height
            }
            Event::Note { placement, .. } => self.note(i, *placement, y),
            Event::Message {
                to, arrow, number, ..
            } => {
                let starting = self.d.events[i + 1..]
                    .iter()
                    .take_while(|e| matches!(e, Event::Activate(_) | Event::Deactivate(_)))
                    .filter(|e| matches!(e, Event::Activate(c) if c == to))
                    .count();
                let line_y = match self.views[i].as_ref().map(|v| v.kind) {
                    Some(Kind::SelfLine) => self.self_message(i, *arrow, *number, starting, y),
                    _ => self.message(i, *arrow, *number, starting, y),
                };
                y.max(line_y)
            }
        }
    }

    fn draw_frame(&mut self, f: usize, bottom: f64) {
        let frame = &self.frames[f];
        let (x0, x1, top) = (frame.x0, frame.x1, frame.top);
        if frame.kind == "rect" {
            self.out.rects.push(vec![rect(
                x0,
                top,
                x1 - x0,
                bottom - top,
                RADIUS,
                Some(Paint {
                    role: Role::SurfaceAlt,
                    alpha: 0.5,
                }),
                None,
            )]);
            return;
        }
        let mut items = vec![rect(x0, top, x1 - x0, bottom - top, RADIUS, None, HAIRLINE)];
        for (dy, label) in frame.divider_y.iter().zip(&frame.divider_labels) {
            items.push(Item::Path {
                segs: vec![Seg::Move(pt(x0, *dy)), Seg::Line(pt(x1, *dy))],
                fill: None,
                stroke: Some(Stroke {
                    role: Role::Border,
                    width: 1.,
                    dash: DASH,
                }),
            });
            items.extend(self.backed(
                label,
                x0 + 8. + label.width / 2.,
                dy + 2. + label.height / 2.,
                Role::Muted,
            ));
        }
        items.push(rect(
            x0,
            top,
            frame.tab_w,
            TAB_H,
            RADIUS,
            Some(Paint::solid(Role::Surface)),
            HAIRLINE,
        ));
        let kind = Label {
            lines: vec![frame.kind.clone()],
            width: 0.,
            height: f64::from(KIND.line_height()),
            font: Some(KIND),
        };
        items.extend(text_items(
            &kind,
            x0 + frame.tab_w / 2.,
            top + TAB_H / 2.,
            Role::Muted,
        ));
        let title = &frame.title;
        items.extend(self.backed(
            title,
            x0 + frame.tab_w + 8. + title.width / 2.,
            top + TAB_H.max(title.height) / 2.,
            Role::Muted,
        ));
        self.out.frames.extend(items);
    }

    fn note(&mut self, i: usize, placement: Placement, y: f64) -> f64 {
        let Some(view) = self.views[i].as_ref() else {
            return y;
        };
        let h = view.label.height + 2. * (NOTE_PAD - 4.).max(4.);
        let top = y + 10.;
        let a = view.a;
        let mut x = view.x;
        match placement {
            Placement::RightOf => x += self.right_edge(a, 0) - self.cols[a].x,
            Placement::LeftOf => x += self.left_edge(a, 0) - self.cols[a].x,
            Placement::Over => {}
        }
        let w = view.w;
        let mut items = vec![rect(
            x,
            top,
            w,
            h,
            RADIUS,
            Some(Paint::solid(Role::SurfaceAlt)),
            HAIRLINE,
        )];
        items.extend(text_items(
            &view.label,
            x + w / 2.,
            top + h / 2.,
            Role::Text,
        ));
        self.extend(x, x + w);
        self.out.notes.extend(items);
        top + h
    }

    fn message(
        &mut self,
        i: usize,
        arrow: Arrow,
        number: Option<u32>,
        starting: usize,
        y: f64,
    ) -> f64 {
        let Some(view) = self.views[i].as_ref() else {
            return y;
        };
        let (a, b) = (view.a, view.b);
        let label = view.label.clone();
        let bw = self.badge_width(number);
        let dir = if self.cols[b].x > self.cols[a].x {
            1.
        } else {
            -1.
        };
        let line_y = y
            + MSG_GAP
            + if label.height > 0. {
                label.height + 2.
            } else {
                6.
            };
        let mut x0 = if dir > 0. {
            self.right_edge(a, 0)
        } else {
            self.left_edge(a, 0)
        };
        let x1 = if dir > 0. {
            self.left_edge(b, starting)
        } else {
            self.right_edge(b, starting)
        };
        let mut items = Vec::new();
        if let Some(n) = number {
            items.extend(Self::badge(n, x0, line_y, bw));
            x0 += dir * bw / 2.;
        }
        let t = trim(arrow.head);
        let from = x0 + if arrow.both { dir * t } else { 0. };
        let to = x1 - dir * t;
        let mut edge = vec![Item::Path {
            segs: vec![Seg::Move(pt(from, line_y)), Seg::Line(pt(to, line_y))],
            fill: None,
            stroke: Some(Stroke {
                role: Role::Line,
                width: 1.,
                dash: if arrow.dotted { DASH } else { None },
            }),
        }];
        if arrow.both {
            edge.extend(head(arrow.head, x0, line_y, -dir));
        }
        edge.extend(head(arrow.head, x1, line_y, dir));
        edge.extend(items);
        self.out.edges.extend(edge);
        if label.width > 0. {
            let cx = f64::midpoint(x0.min(x1), x0.max(x1));
            self.extend(cx - label.width / 2., cx + label.width / 2.);
            let items = self.backed(&label, cx, line_y - 4. - label.height / 2., Role::Text);
            self.out.labels.extend(items);
        }
        line_y
    }

    fn self_message(
        &mut self,
        i: usize,
        arrow: Arrow,
        number: Option<u32>,
        starting: usize,
        y: f64,
    ) -> f64 {
        let Some(view) = self.views[i].as_ref() else {
            return y;
        };
        let a = view.a;
        let label = view.label.clone();
        let bw = self.badge_width(number);
        let top = y + MSG_GAP + ((label.height - SELF_H) / 2.).max(0.);
        let bottom = top + SELF_H;
        let mut x0 = self.right_edge(a, 0);
        let x1 = self.right_edge(a, starting);
        let out = x0.max(x1) + SELF_W + bw / 2.;
        let mut extra = Vec::new();
        if let Some(n) = number {
            extra.extend(Self::badge(n, x0, top, bw));
            x0 += bw / 2.;
        }
        let t = trim(arrow.head);
        let from = x0 + if arrow.both { t } else { 0. };
        let to = x1 + t;
        // the loop leaves to the right and comes back heading left, with
        // rounded corners.
        let segs = vec![
            Seg::Move(pt(from, top)),
            Seg::Line(pt(out - 6., top)),
            Seg::Cubic(
                pt(out - 6. + K, top),
                pt(out, top + 6. - K),
                pt(out, top + 6.),
            ),
            Seg::Line(pt(out, bottom - 6.)),
            Seg::Cubic(
                pt(out, bottom - 6. + K),
                pt(out - 6. + K, bottom),
                pt(out - 6., bottom),
            ),
            Seg::Line(pt(to, bottom)),
        ];
        let mut edge = vec![Item::Path {
            segs,
            fill: None,
            stroke: Some(Stroke {
                role: Role::Line,
                width: 1.,
                dash: if arrow.dotted { DASH } else { None },
            }),
        }];
        if arrow.both {
            edge.extend(head(arrow.head, x0, top, -1.));
        }
        edge.extend(head(arrow.head, x1, bottom, -1.));
        edge.extend(extra);
        self.out.edges.extend(edge);
        let col_x = self.cols[a].x;
        self.extend(col_x, out + 8. + label.width);
        if label.width > 0. {
            let items = text_items(
                &label,
                out + 8. + label.width / 2.,
                f64::midpoint(top, bottom),
                Role::Text,
            );
            self.out.labels.extend(items);
        }
        bottom
    }
}

fn translate(item: Item, dx: f32, dy: f32) -> Item {
    let p = |p: Point| Point {
        x: p.x + dx,
        y: p.y + dy,
    };
    match item {
        Item::Rect {
            x,
            y,
            w,
            h,
            radius,
            fill,
            stroke,
        } => Item::Rect {
            x: x + dx,
            y: y + dy,
            w,
            h,
            radius,
            fill,
            stroke,
        },
        Item::Path { segs, fill, stroke } => Item::Path {
            segs: segs
                .into_iter()
                .map(|s| match s {
                    Seg::Move(a) => Seg::Move(p(a)),
                    Seg::Line(a) => Seg::Line(p(a)),
                    Seg::Cubic(a, b, c) => Seg::Cubic(p(a), p(b), p(c)),
                    Seg::Close => Seg::Close,
                })
                .collect(),
            fill,
            stroke,
        },
        Item::Text {
            x,
            y,
            text,
            font,
            role,
            anchor,
        } => Item::Text {
            x: x + dx,
            y: y + dy,
            text,
            font,
            role,
            anchor,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::FixedWidth;
    use crate::source::prepare;

    fn scene(source: &str) -> Scene {
        draw(
            &parse(&prepare(source).expect("prepares")).expect("parses"),
            &FixedWidth(0.6),
        )
    }

    #[test]
    fn draws_participants_twice_and_messages_between() {
        let s = scene("sequenceDiagram\n  Alice->>Bob: Hello\n  Bob-->>Alice: Hi\n");
        let texts: Vec<_> = s.texts().collect();
        assert_eq!(texts, ["Hello", "Hi", "Alice", "Alice", "Bob", "Bob"]);
        assert!(s.width > 100. && s.height > 100.);
    }

    #[test]
    fn numbers_messages_in_badges() {
        let s = scene("sequenceDiagram\n  autonumber 10 5\n  A->>B: one\n  B->>A: two\n");
        assert!(s.texts().any(|t| t == "10"));
        assert!(s.texts().any(|t| t == "15"));
    }
}
