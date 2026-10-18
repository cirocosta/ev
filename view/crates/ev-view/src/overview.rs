//! The canvas overview of design c: every machine as a region, its
//! sessions as cards grouped by directory, and lines from each session to
//! the subagent sessions it started, on any machine.
//!
//! It is drawn only from the session lists, so it loads no session on a
//! server.

use std::cell::Cell;
use std::rc::Rc;

use ev_client::SessionInfo;
use gpui::{
    AnyElement, Bounds, Context, Div, ElementId, IntoElement, ParentElement, PathBuilder, Pixels,
    Point, ScrollDelta, ScrollWheelEvent, Styled, canvas, div, point, prelude::*, px,
};

use crate::feed::MachineSessions;
use crate::root::Root;
use crate::theme;

pub const CARD_W: f32 = 260.;
pub const CARD_H: f32 = 64.;
const GAP: f32 = 12.;
const COLUMN_GAP: f32 = 24.;
const REGION_PAD: f32 = 24.;
const REGION_HEAD: f32 = 56.;
const REGION_GAP: f32 = 64.;
const LABEL_H: f32 = 24.;
/// Cards per directory before the rest are summed up.
const MAX_CARDS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    pub machine: String,
    pub detail: String,
    pub rect: Rect,
    /// Directory labels inside the region.
    pub labels: Vec<(String, Rect)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub machine: String,
    pub session: SessionInfo,
    pub rect: Rect,
    /// A subagent session drawn under its parent.
    pub nested: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layout {
    pub regions: Vec<Region>,
    pub cards: Vec<Card>,
    /// Parent card index to child card index.
    pub links: Vec<(usize, usize)>,
    pub width: f32,
    pub height: f32,
}

pub fn layout(machines: &[MachineSessions]) -> Layout {
    let mut out = Layout::default();
    let mut x = 0.;
    for m in machines {
        let Ok(sessions) = &m.sessions else { continue };
        let detail = m
            .server
            .host
            .as_ref()
            .map(|h| format!("{} CPU · {}", h.cpus, h.os))
            .unwrap_or_default();
        let mut region = Region {
            machine: m.server.machine.clone(),
            detail,
            rect: Rect {
                x,
                y: 0.,
                w: 0.,
                h: 0.,
            },
            labels: Vec::new(),
        };
        let mut column_x = x + REGION_PAD;
        let mut bottom: f32 = REGION_HEAD;
        for (cwd, members) in columns(sessions) {
            let mut y = REGION_HEAD;
            region.labels.push((
                cwd,
                Rect {
                    x: column_x,
                    y,
                    w: CARD_W,
                    h: LABEL_H,
                },
            ));
            y += LABEL_H;
            for (session, nested) in members {
                let indent = if nested { 16. } else { 0. };
                out.cards.push(Card {
                    machine: m.server.machine.clone(),
                    session: session.clone(),
                    rect: Rect {
                        x: column_x + indent,
                        y,
                        w: CARD_W - indent,
                        h: CARD_H,
                    },
                    nested,
                });
                y += CARD_H + GAP;
            }
            bottom = bottom.max(y);
            column_x += CARD_W + COLUMN_GAP;
        }
        let width = (column_x - COLUMN_GAP + REGION_PAD - x).max(CARD_W + 2. * REGION_PAD);
        region.rect = Rect {
            x,
            y: 0.,
            w: width,
            h: bottom + REGION_PAD - GAP,
        };
        out.height = out.height.max(region.rect.h);
        x += width + REGION_GAP;
        out.regions.push(region);
    }
    out.width = (x - REGION_GAP).max(0.);
    out.links = links(&out.cards);
    out
}

/// One column per directory, each session followed by its children on the
/// same machine, capped at `MAX_CARDS`.
fn columns(sessions: &[SessionInfo]) -> Vec<(String, Vec<(&SessionInfo, bool)>)> {
    let listed = |id: &str| sessions.iter().any(|s| s.id == id);
    let mut columns: Vec<(String, Vec<(&SessionInfo, bool)>)> = Vec::new();
    for s in sessions {
        if s.parent.as_ref().is_some_and(|p| listed(&p.session)) {
            continue;
        }
        let index = columns
            .iter()
            .position(|(cwd, _)| *cwd == s.cwd)
            .unwrap_or_else(|| {
                columns.push((s.cwd.clone(), Vec::new()));
                columns.len() - 1
            });
        let column = &mut columns[index].1;
        column.push((s, false));
        for child in sessions
            .iter()
            .filter(|c| c.parent.as_ref().is_some_and(|p| p.session == s.id))
        {
            column.push((child, true));
        }
    }
    for (_, members) in &mut columns {
        members.truncate(MAX_CARDS);
    }
    columns
}

fn links(cards: &[Card]) -> Vec<(usize, usize)> {
    let mut links = Vec::new();
    for (child, card) in cards.iter().enumerate() {
        let Some(parent) = &card.session.parent else {
            continue;
        };
        if let Some(from) = cards.iter().position(|c| c.session.id == parent.session) {
            links.push((from, child));
        }
    }
    links
}

/// Where the canvas looks: a pan in world units and a zoom factor.
pub struct Viewport {
    pub pan: (f32, f32),
    pub zoom: f32,
    /// The last pointer position of a drag in progress.
    drag: Option<Point<Pixels>>,
    /// The canvas bounds from the last paint, for zooming at the pointer
    /// and fitting the layout.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    fitted: bool,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            pan: (24., 24.),
            zoom: 1.,
            drag: None,
            bounds: Rc::default(),
            fitted: false,
        }
    }
}

const MIN_ZOOM: f32 = 0.2;
const MAX_ZOOM: f32 = 2.;

impl Viewport {
    /// Scrolls pan the canvas; with Cmd held, they zoom at the pointer.
    pub fn scroll(&mut self, e: &ScrollWheelEvent) {
        let (dx, dy) = match e.delta {
            ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
            ScrollDelta::Lines(p) => (p.x * 20., p.y * 20.),
        };
        if e.modifiers.platform {
            let origin = self.bounds.get().origin;
            let at = (
                f32::from(e.position.x - origin.x),
                f32::from(e.position.y - origin.y),
            );
            self.zoom_at(at, (1. + dy * 0.01).clamp(0.5, 2.));
        } else {
            self.pan.0 += dx / self.zoom;
            self.pan.1 += dy / self.zoom;
        }
    }

    /// Multiplies the zoom, keeping the world point under `at` in place.
    pub fn zoom_at(&mut self, at: (f32, f32), factor: f32) {
        let world = (at.0 / self.zoom - self.pan.0, at.1 / self.zoom - self.pan.1);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = (at.0 / self.zoom - world.0, at.1 / self.zoom - world.1);
    }

    pub fn zoom_center(&mut self, factor: f32) {
        let size = self.bounds.get().size;
        self.zoom_at(
            (f32::from(size.width) / 2., f32::from(size.height) / 2.),
            factor,
        );
    }

    pub fn press(&mut self, at: Point<Pixels>) {
        self.drag = Some(at);
    }

    pub fn release(&mut self) {
        self.drag = None;
    }

    /// Pans by the pointer's movement while a drag lasts.
    pub fn moved(&mut self, at: Point<Pixels>, pressed: bool) -> bool {
        let Some(last) = self.drag.filter(|_| pressed) else {
            self.drag = None;
            return false;
        };
        self.pan.0 += f32::from(at.x - last.x) / self.zoom;
        self.pan.1 += f32::from(at.y - last.y) / self.zoom;
        self.drag = Some(at);
        true
    }

    /// Shows the whole layout, at most at full size.
    pub fn fit(&mut self, layout: &Layout) {
        let size = self.bounds.get().size;
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        if w <= 0. || layout.width <= 0. {
            return;
        }
        let margin = 48.;
        let zoom =
            ((w - 2. * margin) / layout.width).min((h - 2. * margin) / layout.height.max(1.));
        self.zoom = zoom.clamp(MIN_ZOOM, 1.);
        self.pan = (margin / self.zoom, margin / self.zoom);
        self.fitted = true;
    }

    /// Fits the layout once, on the first paint that knows the bounds.
    pub fn fit_once(&mut self, layout: &Layout) {
        if !self.fitted {
            self.fit(layout);
        }
    }

    fn screen(&self, r: Rect) -> Rect {
        Rect {
            x: (r.x + self.pan.0) * self.zoom,
            y: (r.y + self.pan.1) * self.zoom,
            w: r.w * self.zoom,
            h: r.h * self.zoom,
        }
    }
}

fn place(element: Div, r: Rect) -> Div {
    element
        .absolute()
        .left(px(r.x))
        .top(px(r.y))
        .w(px(r.w))
        .h(px(r.h))
}

/// Draws the layout: regions, then the links, then the cards on top.
pub fn render(
    layout: &Layout,
    viewport: &Viewport,
    selected: Option<&(String, String)>,
    cx: &mut Context<Root>,
) -> AnyElement {
    let cards: Vec<_> = layout
        .cards
        .iter()
        .enumerate()
        .map(|(index, card)| render_card(index, card, viewport, selected, cx))
        .collect();
    div()
        .size_full()
        .relative()
        .overflow_hidden()
        .children(
            layout
                .regions
                .iter()
                .map(|region| render_region(region, viewport)),
        )
        .child(render_links(layout, viewport))
        .children(cards)
        .into_any_element()
}

/// Paints the links, and records the canvas bounds for the viewport.
fn render_links(layout: &Layout, viewport: &Viewport) -> impl IntoElement {
    let paths: Vec<Vec<Point<Pixels>>> = layout
        .links
        .iter()
        .map(|&(from, to)| {
            let (parent, child) = (&layout.cards[from], &layout.cards[to]);
            link_path(
                viewport.screen(parent.rect),
                viewport.screen(child.rect),
                child.nested,
            )
        })
        .collect();
    let bounds = viewport.bounds.clone();
    canvas(
        move |b, window, _| {
            // the first bounds let the viewport fit the layout; draw again
            // now instead of on the next update.
            if bounds.get().size.width <= px(0.) {
                window.refresh();
            }
            bounds.set(b);
        },
        move |b, (), window, _| {
            for points in paths {
                let mut path = PathBuilder::stroke(px(1.5));
                path.move_to(b.origin + points[0]);
                for p in &points[1..] {
                    path.line_to(b.origin + *p);
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, theme::accent());
                }
            }
        },
    )
    .absolute()
    .size_full()
}

fn render_region(region: &Region, viewport: &Viewport) -> Div {
    let z = viewport.zoom;
    let r = viewport.screen(region.rect);
    let labels = region.labels.iter().map(|(cwd, rect)| {
        let l = viewport.screen(*rect);
        let label = place(
            div(),
            Rect {
                x: l.x - r.x,
                y: l.y - r.y,
                ..l
            },
        )
        .font_family(theme::MONO)
        .text_size(px(12. * z))
        .text_color(theme::muted())
        .truncate();
        // too small to read when zoomed far out.
        if z >= 0.4 {
            label.child(project_label(cwd))
        } else {
            label
        }
    });
    let title = div()
        .absolute()
        .left(px(24. * z))
        .top(px(16. * z))
        .flex()
        .items_baseline()
        .child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_size(px(16. * z))
                .child(region.machine.clone()),
        )
        .child(
            div()
                .ml(px(8. * z))
                .text_size(px(12. * z))
                .text_color(theme::muted())
                .child(region.detail.clone()),
        );
    place(div(), r)
        .rounded(px(16. * z))
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel())
        .child(title)
        .children(labels)
}

fn render_card(
    index: usize,
    card: &Card,
    viewport: &Viewport,
    selected: Option<&(String, String)>,
    cx: &mut Context<Root>,
) -> impl IntoElement + use<> {
    let z = viewport.zoom;
    let is_selected = selected == Some(&(card.machine.clone(), card.session.id.clone()));
    let (machine, id) = (card.machine.clone(), card.session.id.clone());
    let title = if card.session.title.is_empty() {
        "(no input yet)".to_string()
    } else {
        card.session.title.clone()
    };
    let element = place(div(), viewport.screen(card.rect))
        .id(ElementId::NamedInteger("card".into(), index as u64))
        .flex()
        .flex_col()
        .justify_center()
        .px(px(12. * z))
        .rounded(px(8. * z))
        .border_1()
        .border_color(if is_selected {
            theme::accent()
        } else {
            theme::border()
        })
        .bg(if is_selected {
            theme::selected()
        } else {
            theme::raised()
        })
        .cursor_pointer()
        .hover(|card| card.border_color(theme::accent()))
        .on_click(
            cx.listener(move |root, _, _, cx| root.open_card(machine.clone(), id.clone(), cx)),
        )
        .child(div().text_size(px(13. * z)).truncate().child(title));
    // zoomed out, a card keeps only its title.
    if z < 0.6 {
        return element;
    }
    element.child(
        div()
            .font_family(theme::MONO)
            .text_size(px(11. * z))
            .text_color(theme::muted())
            .truncate()
            .child(format!(
                "{} · {} · {}",
                crate::session::short(&card.session.id),
                theme::local(card.session.updated, "%H:%M"),
                card.session.status
            )),
    )
}

fn project_label(cwd: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match cwd.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => cwd.to_string(),
    }
}

/// An elbow from a parent card to a child: down the left side to a nested
/// child, else out of the right side and into the child's left side.
fn link_path(from: Rect, to: Rect, nested: bool) -> Vec<Point<Pixels>> {
    let middle = |r: Rect| r.y + r.h / 2.;
    if nested {
        let x = from.x + 8.;
        return vec![
            point(px(x), px(from.y + from.h)),
            point(px(x), px(middle(to))),
            point(px(to.x), px(middle(to))),
        ];
    }
    let start = (from.x + from.w, middle(from));
    // turn just before the child, in its region's margin, so the vertical
    // part stays out of the columns in between.
    let bend = (to.x - 12.).max(start.0 + 12.);
    vec![
        point(px(start.0), px(start.1)),
        point(px(bend), px(start.1)),
        point(px(bend), px(middle(to))),
        point(px(to.x), px(middle(to))),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_client::{Client, Endpoint, Server};
    use ev_protocol::Parent;

    fn session(id: &str, cwd: &str, parent: Option<&str>) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            cwd: cwd.into(),
            title: id.into(),
            status: "idle".into(),
            updated: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap(),
            controller: String::new(),
            shells: 0,
            parent: parent.map(|p| Parent {
                session: p.into(),
                machine: String::new(),
                call: "c".into(),
            }),
        }
    }

    fn machine(name: &str, sessions: Vec<SessionInfo>) -> MachineSessions {
        MachineSessions {
            server: Server {
                machine: name.into(),
                client: Client::new(Endpoint::Tcp("x:1".into()), "t"),
                local: false,
                host: None,
            },
            sessions: Ok(sessions),
        }
    }

    #[test]
    fn regions_sit_side_by_side_and_links_cross_them() {
        let air = machine(
            "air",
            vec![
                session("p", "/a", None),
                session("c1", "/w", Some("p")),
                session("q", "/b", None),
            ],
        );
        let xps = machine("xps", vec![session("c2", "/home", Some("p"))]);
        let l = layout(&[air, xps]);
        assert_eq!(l.regions.len(), 2);
        assert!(l.regions[1].rect.x >= l.regions[0].rect.x + l.regions[0].rect.w);
        // the local child sits under its parent; the remote one in its region.
        let at = |id: &str| l.cards.iter().position(|c| c.session.id == id).unwrap();
        assert!(l.cards[at("c1")].nested);
        assert!(l.cards[at("c1")].rect.y > l.cards[at("p")].rect.y);
        assert_eq!(l.cards[at("c1")].rect.x, l.cards[at("p")].rect.x + 16.);
        assert_eq!(l.links, [(at("p"), at("c1")), (at("p"), at("c2"))]);
        assert_eq!(
            l.regions[0].labels.len(),
            2,
            "a column per directory of top sessions"
        );
    }

    #[test]
    fn unreachable_machines_are_left_out() {
        let mut down = machine("down", Vec::new());
        down.sessions = Err("unreachable".into());
        let l = layout(&[down, machine("up", vec![session("s", "/", None)])]);
        assert_eq!(l.regions.len(), 1);
        assert_eq!(l.regions[0].rect.x, 0.);
    }
}
